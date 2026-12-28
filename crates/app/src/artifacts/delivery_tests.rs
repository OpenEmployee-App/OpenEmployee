use super::*;
use axum::body::{HttpBody, to_bytes};
use openemployee_store::{ConfigureDelivery, CreateLink, Human};
use serde_json::json;
use std::{future::poll_fn, pin::Pin};

// The provider fixtures only need the approved revision metadata. The
// browser fixture covers physical upload, verification and download.
pub(crate) async fn approved_notice(
    store: &Store,
    admin: &Human,
    task: Uuid,
    connection: Uuid,
) -> Uuid {
    use openemployee_store::{CardSettings, result_files::Selection};
    store
        .configure_cards(
            admin,
            connection,
            Some(CardSettings {
                desk_url: "https://desk.example.org".into(),
                approvals: false,
            }),
        )
        .await
        .unwrap();
    let file = store
        .save_artifact(
            admin,
            Draft {
                task,
                label: "Private delivery notes.csv".into(),
                prior: None,
                days: 5,
            },
            &"b".repeat(64),
            41,
        )
        .await
        .unwrap();
    store
        .publish_artifact(admin, file.id, PublishAudience::Requester)
        .await
        .unwrap();
    let view = store
        .preview_result_file(admin, task, file.id)
        .await
        .unwrap();
    store
        .verify_selected_outcome(
            admin,
            task,
            1,
            None,
            Some(&Selection {
                revision_id: file.id,
                sha256: file.sha256,
                approval_digest: view["approval_digest"].as_str().unwrap().into(),
            }),
        )
        .await
        .unwrap();
    file.id
}

struct Desk {
    store: Store,
    files: Artifacts,
    admin: Human,
    owner: HeaderMap,
    task: Uuid,
    employee: Uuid,
    headers: HeaderMap,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.files.0.as_ref().unwrap().root);
    }
}

impl Desk {
    async fn open(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let mut owner = HeaderMap::new();
        owner.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", fixture.admin_token).parse().unwrap(),
        );
        let seat = fixture.seats[0];
        let task = store
            .submit(&admin, seat, "Delivery note", json!({}), "files")
            .await
            .unwrap()
            .id;
        let employee = store.add_employee(&admin, "Colleague").await.unwrap().id;
        let token = store.employee_session(&admin, employee).await.unwrap();
        let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(store.postgres())
            .await
            .unwrap();
        store
            .add_membership(&admin, employee, team, "member")
            .await
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        let path = std::env::temp_dir().join(format!("oe-reader-{}", Uuid::new_v4()));
        let files = Artifacts(Some(Arc::new(BlobStore::open(&path).unwrap())));
        Self {
            store,
            files,
            admin,
            owner,
            task,
            employee,
            headers,
        }
    }

    async fn add(&self, label: &str, bytes: &[u8], prior: Option<Uuid>) -> ArtifactRevision {
        let hash = self.files.0.as_ref().unwrap().write(bytes).await.unwrap();
        self.store
            .save_artifact(
                &self.admin,
                Draft {
                    task: self.task,
                    label: label.into(),
                    prior,
                    days: 30,
                },
                &hash,
                bytes.len() as i64,
            )
            .await
            .unwrap()
    }

    async fn publish(&self, id: Uuid) {
        self.store
            .publish_artifact(&self.admin, id, PublishAudience::Team)
            .await
            .unwrap();
    }

    async fn download(&self, id: Uuid) -> Result<Response, ApiError> {
        download(
            State(self.store.clone()),
            Extension(self.files.clone()),
            RoutePath(id),
            self.headers.clone(),
        )
        .await
    }

    async fn preview(&self, id: Uuid) -> Result<Response, ApiError> {
        preview(
            State(self.store.clone()),
            Extension(self.files.clone()),
            RoutePath(id),
            self.headers.clone(),
        )
        .await
    }
}

async fn first(body: &mut Body) -> Bytes {
    poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx))
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap()
}

async fn wait_for_reader(blocker: &mut sqlx::PgConnection) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            sqlx::query("SELECT pg_stat_clear_snapshot()")
                .execute(&mut *blocker)
                .await
                .unwrap();
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                 AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *blocker)
            .await
            .unwrap()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the file request must reach the database lock");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_lost_review_grant_cannot_publish_a_replacement_after_a_lock_wait(pool: sqlx::PgPool) {
    let desk = Desk::open(pool.clone()).await;
    let old = desk.add("Report.txt", b"Published original", None).await;
    desk.publish(old.id).await;
    let next = desk
        .add("Report.txt", b"Confidential correction", Some(old.id))
        .await;
    sqlx::query("UPDATE memberships SET role='reviewer' WHERE principal_id=$1")
        .bind(desk.employee)
        .execute(&pool)
        .await
        .unwrap();
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM artifact_revisions WHERE id=$1 FOR UPDATE")
        .bind(next.id)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let demote = async {
        wait_for_reader(&mut blocker).await;
        sqlx::query("UPDATE memberships SET role='member' WHERE principal_id=$1")
            .bind(desk.employee)
            .execute(&mut *blocker)
            .await
            .unwrap();
        blocker.commit().await.unwrap();
    };
    let publication = publish(
        State(desk.store.clone()),
        Extension(desk.files.clone()),
        RoutePath(next.id),
        desk.headers.clone(),
        Json(Publish {
            audience: PublishAudience::Team,
            expected_sha256: Some(next.sha256.clone()),
        }),
    );
    let (result, ()) = tokio::join!(publication, demote);
    assert!(
        result.is_err(),
        "a former reviewer published a private correction"
    );
    assert!(desk.preview(next.id).await.is_err());
    assert!(desk.download(next.id).await.is_err());
    let original = desk.download(old.id).await.ok().unwrap();
    assert_eq!(
        to_bytes(original.into_body(), LIMIT)
            .await
            .unwrap()
            .as_ref(),
        b"Published original"
    );
    let picked = desk
        .store
        .artifact_for_download(&desk.admin, next.id)
        .await
        .unwrap();
    assert_eq!(picked.prior_revision, Some(old.id));
    assert_eq!(picked.audience, "draft");
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM history WHERE task_id=$1 AND event='artifact.published'",
    )
    .bind(desk.task)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rows, 1, "only the original was published");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_session_expiring_at_the_delivery_lock_cannot_release_projected_text(pool: sqlx::PgPool) {
    let desk = Desk::open(pool.clone()).await;
    let original = desk
        .add("Dispatch.txt", b"Internal routing details", None)
        .await;
    desk.publish(original.id).await;
    let preview = desk.preview(original.id).await.ok().unwrap().into_body();
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM tasks WHERE id=$1 FOR UPDATE")
        .bind(desk.task)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET expires_at=clock_timestamp()+interval '2 seconds' WHERE principal_id=$1")
        .bind(desk.employee).execute(&pool).await.unwrap();
    let expire = async {
        wait_for_reader(&mut blocker).await;
        // Session rows are locked while a read is authorized. Let the DB
        // clock reach the exact cutoff before releasing the task lock.
        sqlx::query("SELECT pg_sleep(GREATEST(0,extract(epoch FROM expires_at-clock_timestamp()))::double precision)
            FROM sessions WHERE principal_id=$1")
            .bind(desk.employee).execute(&mut *blocker).await.unwrap();
        blocker.commit().await.unwrap();
    };
    let (received, ()) = tokio::join!(to_bytes(preview, LIMIT), expire);
    assert!(
        received.is_err(),
        "a preview survived the end of the session"
    );
    assert!(desk.download(original.id).await.is_err());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_session_expiring_during_review_cannot_grant_external_access(pool: sqlx::PgPool) {
    let desk = Desk::open(pool.clone()).await;
    let original = desk.add("Statement.txt", b"Reviewed copy", None).await;
    desk.publish(original.id).await;
    desk.store
        .configure_external_delivery(
            &desk.admin,
            ConfigureDelivery {
                endpoint: "https://mail.example.org/deliver".into(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE memberships SET role='reviewer' WHERE principal_id=$1")
        .bind(desk.employee)
        .execute(&pool)
        .await
        .unwrap();
    let reviewer = actor(&desk.store, &desk.headers).await.ok().unwrap();
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM tasks WHERE id=$1 FOR UPDATE")
        .bind(desk.task)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let cutoff: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "UPDATE sessions SET expires_at=clock_timestamp()+interval '2 seconds'
         WHERE principal_id=$1 RETURNING expires_at",
    )
    .bind(desk.employee)
    .fetch_one(&pool)
    .await
    .unwrap();
    let expire = async {
        wait_for_reader(&mut blocker).await;
        sqlx::query("SELECT pg_sleep_until($1)")
            .bind(cutoff)
            .execute(&mut *blocker)
            .await
            .unwrap();
        blocker.commit().await.unwrap();
    };
    let create = desk.store.external_link(
        &reviewer,
        original.id,
        CreateLink {
            recipient: "reader@example.org".into(),
            days: 1,
        },
    );
    let (result, ()) = tokio::join!(create, expire);
    assert!(
        result.is_err(),
        "expired reviewer created an external invitation"
    );
    let untouched: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM artifact_links WHERE revision_id=$1)
         AND NOT EXISTS(SELECT FROM history WHERE task_id=$2 AND event='artifact.external_link_created')",
    ).bind(original.id).bind(desk.task).fetch_one(&pool).await.unwrap();
    assert!(untouched);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn publication_checks_the_reviewed_digest_and_available_bytes(pool: sqlx::PgPool) {
    let desk = Desk::open(pool).await;
    let original = desk.add("Readme.txt", b"Correct", None).await;
    let later = desk
        .add("Readme.txt", b"Replacement", Some(original.id))
        .await;
    let request = |hash: &str| {
        publish(
            State(desk.store.clone()),
            Extension(desk.files.clone()),
            RoutePath(original.id),
            desk.owner.clone(),
            Json(Publish {
                audience: PublishAudience::Team,
                expected_sha256: Some(hash.into()),
            }),
        )
    };
    assert!(request(&later.sha256).await.is_err());
    let path = desk
        .files
        .0
        .as_ref()
        .unwrap()
        .object(&original.sha256)
        .unwrap();
    tokio::fs::write(&path, b"Changed").await.unwrap();
    assert!(request(&original.sha256).await.is_err());
    tokio::fs::remove_file(&path).await.unwrap();
    assert!(request(&original.sha256).await.is_err());
    assert!(desk.download(original.id).await.is_err());
    tokio::fs::write(&path, b"Correct").await.unwrap();
    assert_eq!(
        request(&original.sha256).await.ok().unwrap().id,
        original.id
    );
    assert!(desk.download(later.id).await.is_err());
    let mut headers = desk.headers.clone();
    let check =
        |headers: HeaderMap| access(State(desk.store.clone()), RoutePath(original.id), headers);
    headers.insert(header::IF_MATCH, "\"stale\"".parse().unwrap());
    assert_eq!(
        check(headers.clone()).await.ok().unwrap().status(),
        StatusCode::PRECONDITION_FAILED
    );
    headers.insert(
        header::IF_MATCH,
        format!("\"{}\"", original.sha256).parse().unwrap(),
    );
    assert_eq!(
        check(headers).await.ok().unwrap().status(),
        StatusCode::NO_CONTENT
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_receiving_worker_keeps_lineage_without_rewriting_the_original_producer(
    pool: sqlx::PgPool,
) {
    let desk = Desk::open(pool).await;
    let original = desk.add("Report.txt", b"Original", None).await;
    desk.publish(original.id).await;
    let principal = Uuid::new_v4();
    let replacement = Uuid::new_v4();
    sqlx::query("INSERT INTO principals (id,name,kind) VALUES ($1,'New owner','agent')")
        .bind(principal)
        .execute(desk.store.postgres())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO seats (id,team_id,principal_id,name,role,role_digest,mode)
        SELECT $1,team_id,$2,'New owner',role,role_digest,mode FROM seats WHERE id=$3",
    )
    .bind(replacement)
    .bind(principal)
    .bind(original.seat_id)
    .execute(desk.store.postgres())
    .await
    .unwrap();
    desk.store
        .transfer(&desk.admin, desk.task, replacement, 1)
        .await
        .unwrap();
    let draft = desk.add("Report.txt", b"Updated", Some(original.id)).await;
    assert_eq!(draft.seat_id, replacement);
    assert_eq!(draft.prior_revision, Some(original.id));
    assert_eq!(
        desk.store
            .artifact_for_download(&desk.admin, original.id)
            .await
            .unwrap()
            .seat_id,
        original.seat_id
    );
    assert!(desk.download(draft.id).await.is_err());
    assert_eq!(
        to_bytes(
            desk.download(original.id).await.ok().unwrap().into_body(),
            LIMIT
        )
        .await
        .unwrap()
        .as_ref(),
        b"Original"
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn membership_loss_interrupts_delivery_and_a_replacement_never_changes_shared_bytes(
    pool: sqlx::PgPool,
) {
    let desk = Desk::open(pool).await;
    let data = vec![b'A'; CHUNK + 40];
    let original = desk.add("Note.txt", &data, None).await;
    assert!(desk.download(original.id).await.is_err());
    desk.publish(original.id).await;
    let response = desk.download(original.id).await.ok().unwrap();
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "attachment"
    );
    assert_eq!(
        response.headers()[header::CONTENT_LENGTH],
        data.len().to_string()
    );
    let mut body = response.into_body();
    assert_eq!(first(&mut body).await.as_ref(), &data[..CHUNK]);
    let draft = desk
        .add("Note.txt", b"Private revision", Some(original.id))
        .await;
    assert!(desk.preview(draft.id).await.is_err());
    assert_eq!(draft.prior_revision, Some(original.id));
    assert_eq!(draft.artifact_id, original.artifact_id);
    let signed = desk.download(original.id).await.ok().unwrap();
    assert_eq!(
        to_bytes(signed.into_body(), LIMIT).await.unwrap().as_ref(),
        data
    );
    sqlx::query("DELETE FROM memberships WHERE principal_id=$1")
        .bind(desk.employee)
        .execute(desk.store.postgres())
        .await
        .unwrap();
    assert!(to_bytes(body, LIMIT).await.is_err());
    assert!(desk.download(original.id).await.is_err());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn restored_review_authority_cannot_publish_a_previously_selected_draft(pool: sqlx::PgPool) {
    let desk = Desk::open(pool.clone()).await;
    let team = sqlx::query_scalar("SELECT team_id FROM memberships WHERE principal_id=$1")
        .bind(desk.employee)
        .fetch_one(&pool)
        .await
        .unwrap();
    desk.store
        .add_membership(&desk.admin, desk.employee, team, "reviewer")
        .await
        .unwrap();
    let draft = desk.add("Updated note.txt", b"New version", None).await;
    let actor = actor(&desk.store, &desk.headers).await.ok().unwrap();
    let held = desk
        .store
        .begin_artifact_download(actor.clone(), draft.id)
        .await
        .unwrap();
    for role in ["member", "reviewer"] {
        desk.store
            .add_membership(&desk.admin, desk.employee, team, role)
            .await
            .unwrap();
    }
    assert!(
        desk.store
            .publish_selected_artifact(&held, PublishAudience::Team)
            .await
            .is_err()
    );
    let current = desk
        .store
        .begin_artifact_download(actor, draft.id)
        .await
        .unwrap();
    assert_eq!(current.revision().audience, "draft");
    assert_ne!(current.grant_tag(), held.grant_tag());
    desk.store
        .publish_selected_artifact(&current, PublishAudience::Team)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_new_team_assignment_cannot_complete_an_earlier_preview_or_transfer(pool: sqlx::PgPool) {
    let desk = Desk::open(pool.clone()).await;
    let data = vec![b'A'; CHUNK + 20];
    let original = desk.add("Note.txt", &data, None).await;
    desk.publish(original.id).await;
    let mut download = desk.download(original.id).await.ok().unwrap().into_body();
    assert_eq!(first(&mut download).await.as_ref(), &data[..CHUNK]);
    let preview = desk.preview(original.id).await.ok().unwrap().into_body();
    let team =
        sqlx::query_scalar("DELETE FROM memberships WHERE principal_id=$1 RETURNING team_id")
            .bind(desk.employee)
            .fetch_one(&pool)
            .await
            .unwrap();
    desk.store
        .add_membership(&desk.admin, desk.employee, team, "member")
        .await
        .unwrap();
    let stale_preview = to_bytes(preview, LIMIT).await.is_ok();
    let stale_download = to_bytes(download, LIMIT).await.is_ok();
    assert_eq!(
        (stale_preview, stale_download),
        (false, false),
        "old responses used a replacement grant"
    );
    let fresh = desk.download(original.id).await.ok().unwrap();
    assert_eq!(
        to_bytes(fresh.into_body(), LIMIT).await.unwrap().as_ref(),
        data
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn expired_or_revoked_access_stops_rendered_previews_before_first_poll(pool: sqlx::PgPool) {
    let desk = Desk::open(pool).await;
    let plain = desk.add("Note.txt", b"<b>Plain text</b>", None).await;
    desk.publish(plain.id).await;
    let text = desk.preview(plain.id).await.ok().unwrap();
    assert_eq!(
        text.headers()[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(text.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(
        text.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("sandbox")
    );
    sqlx::query("UPDATE artifact_revisions SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(plain.id)
        .execute(desk.store.postgres())
        .await
        .unwrap();
    assert!(to_bytes(text.into_body(), LIMIT).await.is_err());
    let mut bytes = vec![];
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[0, 100, 255, 255])
        .unwrap();
    let photo = desk.add("Delivery.png", &bytes, None).await;
    desk.publish(photo.id).await;
    let image = desk.preview(photo.id).await.ok().unwrap();
    assert_eq!(image.headers()[header::CONTENT_TYPE], "application/json");
    assert!(
        image.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("sandbox")
    );
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
        .bind(desk.employee)
        .execute(desk.store.postgres())
        .await
        .unwrap();
    assert!(to_bytes(image.into_body(), LIMIT).await.is_err());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn revoking_one_invitation_during_transfer_does_not_revoke_the_other(pool: sqlx::PgPool) {
    let desk = Desk::open(pool).await;
    let data = vec![b'D'; CHUNK + 13];
    let original = desk.add("Note.txt", &data, None).await;
    desk.publish(original.id).await;
    desk.store
        .configure_external_delivery(
            &desk.admin,
            ConfigureDelivery {
                endpoint: "http://127.0.0.1:4959/mail".into(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let mut bodies = Vec::new();
    let mut confirmations = Vec::new();
    for address in ["reviewer@example.test", "owner@example.test"] {
        let link = desk
            .store
            .external_link(
                &desk.admin,
                original.id,
                CreateLink {
                    recipient: address.into(),
                    days: 1,
                },
            )
            .await
            .unwrap();
        let token = link.path.strip_prefix("/shared/").unwrap();
        let email = desk.store.verification_mail(token).await.unwrap();
        let access = desk
            .store
            .begin_external_download(token, &email.code)
            .await
            .unwrap();
        let response = serve_blob(desk.store.clone(), desk.files.clone(), access)
            .await
            .ok()
            .unwrap();
        let tag = response.headers()[FILE_GRANT].to_str().unwrap().to_owned();
        assert_eq!(tag.len(), 64);
        desk.store
            .confirm_external_download(token, &tag)
            .await
            .unwrap();
        confirmations.push((token.to_owned(), tag));
        let mut body = response.into_body();
        assert!(
            desk.store
                .begin_external_download(token, &email.code)
                .await
                .is_err()
        );
        assert_eq!(first(&mut body).await.as_ref(), &data[..CHUNK]);
        bodies.push((link.id, body));
    }
    assert!(
        desk.store
            .confirm_external_download(&confirmations[0].0, &confirmations[1].1)
            .await
            .is_err()
    );
    let (revoke, blocked) = bodies.remove(0);
    desk.store
        .revoke_external_link(&desk.admin, revoke)
        .await
        .unwrap();
    assert!(to_bytes(blocked, LIMIT).await.is_err());
    assert!(
        desk.store
            .confirm_external_download(&confirmations[0].0, &confirmations[0].1)
            .await
            .is_err()
    );
    assert_eq!(
        to_bytes(bodies.remove(0).1, LIMIT).await.unwrap().as_ref(),
        &data[CHUNK..]
    );
    let (token, tag) = &confirmations[1];
    desk.store
        .confirm_external_download(token, tag)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE artifact_links SET code_expires_at=clock_timestamp() WHERE revoked_at IS NULL",
    )
    .execute(desk.store.postgres())
    .await
    .unwrap();
    assert!(
        desk.store
            .confirm_external_download(token, tag)
            .await
            .is_err()
    );
}
