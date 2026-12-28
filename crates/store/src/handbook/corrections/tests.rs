use super::*;
use crate::{StartQualification, UpdateSources};
use openemployee_domain::content::DetectionMode;

fn edit(version: i64) -> Update {
    let entries = [
        Section::Procedure,
        Section::Method,
        Section::Responsibility,
        Section::Decision,
    ]
    .into_iter()
    .enumerate()
    .map(|(index, section)| Entry {
        section,
        title: "Shared heading".into(),
        guidance: format!("Original {index}"),
    })
    .collect();
    Update {
        expected_revision: version,
        change: Change::Edit {
            entries,
            citations: BTreeSet::new(),
        },
        confirm_responsibilities: true,
    }
}

async fn setup(pool: sqlx::PgPool) -> (Store, Human, Uuid) {
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    sqlx::query("UPDATE seats SET mode='supervised' WHERE id=$1")
        .bind(seat)
        .execute(store.postgres())
        .await
        .unwrap();
    store.update_handbook(&admin, seat, edit(0)).await.unwrap();
    (store, admin, seat)
}

fn patch(view: &Value, index: usize, guidance: &str) -> Correction {
    Correction {
        expected_revision: view["revision"].as_i64().unwrap(),
        review: view["guidance_edit"]["review"].as_str().unwrap().into(),
        entry_id: view["guidance_edit"]["entry_ids"][index]
            .as_str()
            .unwrap()
            .into(),
        guidance: guidance.into(),
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_review_expires_after_thirty_two_intervening_versions(pool: sqlx::PgPool) {
    let (store, admin, seat) = setup(pool).await;
    let initial = store.handbook(&admin, seat, None).await.unwrap();
    let mut next = initial.clone();
    for number in 0..33 {
        store
            .correct_handbook(&admin, seat, patch(&next, 0, &format!("Change {number}")))
            .await
            .unwrap();
        next = store.handbook(&admin, seat, None).await.unwrap();
    }
    assert!(matches!(
        store
            .correct_handbook(&admin, seat, patch(&initial, 1, "Too old"))
            .await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(next["revision"], 34);
    store
        .correct_handbook(&admin, seat, patch(&next, 1, "Fresh"))
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn disjoint_tabs_preserve_both_edits_but_never_merge_over_the_same_entry(pool: sqlx::PgPool) {
    let (store, admin, seat) = setup(pool).await;
    let view = store.handbook(&admin, seat, None).await.unwrap();
    let ids = &view["guidance_edit"]["entry_ids"];
    assert_ne!(ids[0], ids[1]);
    assert!(ids[2].is_null() && ids[3].is_null());
    for index in [2, 3] {
        let mut attempt = patch(&view, 0, "New authority");
        attempt.entry_id = format!("{}:{index}", attempt.entry_id.split(':').next().unwrap());
        assert!(matches!(
            store.correct_handbook(&admin, seat, attempt).await,
            Err(Error::Conflict(_))
        ));
    }
    let (a, b) = tokio::join!(
        store.correct_handbook(&admin, seat, patch(&view, 0, "First revision")),
        store.correct_handbook(&admin, seat, patch(&view, 1, "Second revision"))
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a["rebased"], b["rebased"]);
    let current = store.handbook(&admin, seat, None).await.unwrap();
    assert_eq!(current["revision"], 3);
    assert_eq!(current["entries"][0]["guidance"], "First revision");
    assert_eq!(current["entries"][1]["guidance"], "Second revision");
    assert_eq!(current["guidance_edit"]["entry_ids"], *ids);
    assert_eq!(current["correction"]["reviewed_revision"], 1);
    assert_eq!(current["correction"]["previous_revision"], 2);
    let earlier = store.handbook(&admin, seat, Some(1)).await.unwrap();
    assert_eq!(earlier["entries"], view["entries"]);
    assert!(earlier.get("guidance_edit").is_none());
    assert!(matches!(
        store.update_handbook(&admin, seat, edit(1)).await,
        Err(Error::Conflict(_))
    ));
    store
        .correct_handbook(&admin, seat, patch(&current, 0, "Original 0"))
        .await
        .unwrap();
    assert!(matches!(
        store
            .correct_handbook(&admin, seat, patch(&view, 0, "Overwrite"))
            .await,
        Err(Error::Conflict(_))
    ));
    let fresh = store.handbook(&admin, seat, None).await.unwrap();
    let (first, second) = tokio::join!(
        store.correct_handbook(&admin, seat, patch(&fresh, 1, "Change one")),
        store.correct_handbook(&admin, seat, patch(&fresh, 1, "Change two"))
    );
    assert!(matches!(
        (first, second),
        (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn structural_replacement_reappointment_and_another_editor_require_fresh_review(
    pool: sqlx::PgPool,
) {
    let (store, admin, seat) = setup(pool).await;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    let user = store.add_employee(&admin, "Owner").await.unwrap().id;
    let editor = store
        .authenticate(&store.employee_session(&admin, user).await.unwrap())
        .await
        .unwrap();
    store
        .add_membership(&admin, user, team, "owner")
        .await
        .unwrap();
    let owner_view = store.handbook(&editor, seat, None).await.unwrap();
    let original = store.handbook(&admin, seat, None).await.unwrap();
    assert!(matches!(
        store
            .correct_handbook(&editor, seat, patch(&original, 0, "Not my review"))
            .await,
        Err(Error::Conflict(_))
    ));
    store
        .add_membership(&admin, user, team, "member")
        .await
        .unwrap();
    assert!(matches!(
        store
            .correct_handbook(&editor, seat, patch(&owner_view, 0, "Withdrawn"))
            .await,
        Err(Error::NotFound)
    ));
    store
        .add_membership(&admin, user, team, "owner")
        .await
        .unwrap();
    assert!(matches!(
        store
            .correct_handbook(&editor, seat, patch(&owner_view, 0, "Stale"))
            .await,
        Err(Error::Conflict(_))
    ));
    let renewed = store.handbook(&editor, seat, None).await.unwrap();
    store
        .correct_handbook(&editor, seat, patch(&renewed, 0, "Owner note"))
        .await
        .unwrap();
    assert!(matches!(
        store
            .correct_handbook(&admin, seat, patch(&original, 1, "Separate editor"))
            .await,
        Err(Error::Conflict(_))
    ));
    let second = store.handbook(&admin, seat, None).await.unwrap();
    store
        .update_handbook(
            &admin,
            seat,
            Update {
                expected_revision: 2,
                change: Change::Restore { revision: 1 },
                confirm_responsibilities: true,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .correct_handbook(&admin, seat, patch(&second, 1, "Before restore"))
            .await,
        Err(Error::Conflict(_))
    ));
    let third = store.handbook(&admin, seat, None).await.unwrap();
    store.update_handbook(&admin, seat, edit(3)).await.unwrap();
    assert!(matches!(
        store
            .correct_handbook(&admin, seat, patch(&third, 1, "Before replacement"))
            .await,
        Err(Error::Conflict(_))
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_safe_activation_retires_an_approval_and_stales_qualification(pool: sqlx::PgPool) {
    let (store, admin, seat) = setup(pool.clone()).await;
    let report = store
        .start_qualification(
            &admin,
            seat,
            StartQualification {
                minimum_days: 7,
                maximum_intervention_minutes: 10,
                other_material_work: vec![],
            },
        )
        .await
        .unwrap();
    let view = store.handbook(&admin, seat, None).await.unwrap();
    let request = || patch(&view, 0, "Check the reviewed record first");
    let task = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
        VALUES($1,$2,$3,'Review','{}','waiting_approval')",
    )
    .bind(task)
    .bind(seat)
    .bind(admin.id())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
        SELECT gen_random_uuid(),$1,1,policy_revision,'previous','{}','proposed' FROM seats WHERE id=$2")
        .bind(task).bind(seat).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO leases(seat_id,task_id,generation,token,expires_at)
        VALUES($1,$2,1,gen_random_uuid(),now()+interval '1 minute')",
    )
    .bind(seat)
    .bind(task)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        store.correct_handbook(&admin, seat, request()).await,
        Err(Error::Conflict(_))
    ));
    assert!(!store.qualification(&admin, report.id).await.unwrap().stale);
    sqlx::query("DELETE FROM leases WHERE seat_id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    let before: i64 = sqlx::query_scalar("SELECT policy_revision FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    store
        .correct_handbook(&admin, seat, request())
        .await
        .unwrap();
    let result:(i64,String,String)=sqlx::query_as("SELECT s.policy_revision,t.state,p.state
        FROM tasks t JOIN seats s ON s.id=t.seat_id JOIN proposals p ON p.task_id=t.id WHERE t.id=$1")
        .bind(task).fetch_one(&pool).await.unwrap();
    assert_eq!(result, (before + 1, "queued".into(), "rejected".into()));
    assert!(store.qualification(&admin, report.id).await.unwrap().stale);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn pending_refresh_and_changed_or_blocked_sources_cannot_be_bypassed(pool: sqlx::PgPool) {
    let (store, admin, seat) = setup(pool.clone()).await;
    let book = store.handbook(&admin, seat, None).await.unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Term records")
        .await
        .unwrap();
    sqlx::query("INSERT INTO knowledge_term_rules(id,seat_id,collection_id,authorized_by,scope,digest,expires_at)
      VALUES(gen_random_uuid(),$1,$2,$3,'{}',repeat('f',64),now()+interval '1 day')")
      .bind(seat).bind(collection).bind(admin.id()).execute(&pool).await.unwrap();
    assert!(store.handbook(&admin, seat, None).await.unwrap()["guidance_edit"].is_null());
    assert!(matches!(
        store
            .correct_handbook(&admin, seat, patch(&book, 0, "Do not publish"))
            .await,
        Err(Error::Conflict(_))
    ));
    let pending: bool =
        sqlx::query_scalar("SELECT ended_at IS NULL FROM knowledge_term_rules WHERE seat_id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(pending);
    sqlx::query(
        "UPDATE knowledge_term_rules SET ended_at=now(),outcome='revoked' WHERE seat_id=$1",
    )
    .bind(seat)
    .execute(&pool)
    .await
    .unwrap();
    store
        .set_source_rules(
            &admin,
            seat,
            UpdateSources {
                expected_revision: 0,
                rules: vec![SourceRule {
                    id: "block".into(),
                    source: "role.handbook".into(),
                    literal: "blocked".into(),
                    mode: DetectionMode::Block,
                }],
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .correct_handbook(&admin, seat, patch(&book, 0, "Stale policy"))
            .await,
        Err(Error::Conflict(_))
    ));
    let fresh = store.handbook(&admin, seat, None).await.unwrap();
    assert!(matches!(
        store
            .correct_handbook(&admin, seat, patch(&fresh, 0, "blocked"))
            .await,
        Err(Error::Conflict(_))
    ));
    store
        .correct_handbook(&admin, seat, patch(&fresh, 0, "Permitted"))
        .await
        .unwrap();
    let newest = store.handbook(&admin, seat, None).await.unwrap();
    assert_eq!(newest["revision"], 2);
    sqlx::query("UPDATE seats SET (role,role_digest)=(SELECT role,role_digest FROM seats WHERE id<>$1 LIMIT 1) WHERE id=$1")
        .bind(seat).execute(&pool).await.unwrap();
    assert!(matches!(
        store
            .correct_handbook(&admin, seat, patch(&newest, 0, "Different role"))
            .await,
        Err(Error::Conflict(_))
    ));
}
