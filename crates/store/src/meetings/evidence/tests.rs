use super::*;
use crate::{Deploy, RegisterModel, meetings::Authorize};
use openemployee_domain::{Mode, RolePack, integrations::ModelProfile};
use sqlx::PgPool;
use std::{io::Write, os::unix::fs::OpenOptionsExt};

const ORIGIN: &str = "wss://room.example.test";
struct Room {
    store: Store,
    owner: Human,
    admin: Human,
    reviewer: Human,
    team: Uuid,
    task: Uuid,
    seat: Uuid,
    visit: Uuid,
    role: String,
    key: Keyring,
}
fn keyring() -> Keyring {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    f.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    key
}
impl Room {
    async fn new(pool: PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Meeting fixture", "Admin").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let team = store.add_team(&admin, "Operations").await.unwrap().id;
        let mut people = vec![];
        for role in ["reviewer", "owner"] {
            let person = store.add_employee(&admin, role).await.unwrap().id;
            store
                .add_membership(&admin, person, team, role)
                .await
                .unwrap();
            people.push(
                store
                    .authenticate(&store.employee_session(&admin, person).await.unwrap())
                    .await
                    .unwrap(),
            );
        }
        let owner = people.pop().unwrap();
        let reviewer = people.pop().unwrap();
        let profile:ModelProfile=serde_json::from_value(json!({"label":"Unused","model":"unused",
            "endpoint":"https://model.example.test","data":{"scope":"all_authorized"},"max_call_micros":0})).unwrap();
        let model = store
            .register_model(
                &admin,
                RegisterModel {
                    profile,
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let mut pack: RolePack = serde_json::from_str(include_str!(
            "../../../../../fixtures/roles/operations.json"
        ))
        .unwrap();
        pack.capabilities = [
            "meeting.listen",
            "meeting.transcribe",
            "meeting.speak",
            "meeting.retain",
            "meeting.frames",
            "meeting.promise",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let role = store.publish_role(&admin, pack.clone()).await.unwrap();
        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team,
                    name: "Recorder".into(),
                    role: pack.role,
                    digest: role.clone(),
                    mode: Mode::Supervised,
                    primary: model.id,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: true,
                },
            )
            .await
            .unwrap();
        let task = store
            .submit(
                &owner,
                seat,
                "Review meeting",
                json!({"request":"Summarize outcomes"}),
                "review-meeting",
            )
            .await
            .unwrap()
            .id;
        let visit = Uuid::new_v4();
        store
            .authorize_meeting(
                &owner,
                task,
                Authorize {
                    id: visit,
                    seat_id: seat,
                    task_revision: 1,
                    role_digest: role.clone(),
                    origin: ORIGIN.into(),
                    room: "Planning".into(),
                    seconds: 300,
                    listen: true,
                    speak: true,
                    present: false,
                    transcript_seconds: 60,
                },
            )
            .await
            .unwrap();
        Self {
            store,
            owner,
            admin,
            reviewer,
            team,
            task,
            seat,
            visit,
            role,
            key: keyring(),
        }
    }
    fn permit(&self, frames: bool) -> Permission {
        Permission {
            seat_id: self.seat,
            task_revision: 1,
            role_digest: self.role.clone(),
            room: "Planning".into(),
            origin: ORIGIN.into(),
            seconds: 3600,
            allow_frames: frames,
        }
    }
    async fn start(&self, frames: bool) {
        self.store
            .retain_meeting(&self.owner, self.task, self.visit, self.permit(frames))
            .await
            .unwrap();
        self.store.start_meeting(self.visit, ORIGIN).await.unwrap();
    }
    async fn find(&self, viewer: &Human, query: &str) -> Result<Results, Error> {
        self.store
            .search_meeting_moments(
                viewer,
                self.task,
                self.visit,
                Search {
                    query: query.into(),
                    after: None,
                },
                &self.key,
            )
            .await
    }
    fn selection(&self, id: Uuid) -> Select {
        Select {
            task_revision: 1,
            seat_id: self.seat,
            moment_id: id,
            prepare_written_update: true,
        }
    }
    fn frame(&self) -> Frame {
        Frame {
            id: Uuid::new_v4(),
            task_revision: 1,
            caption: "North region pricing".into(),
            grayscale: STANDARD.encode([125; 9216]),
        }
    }
    async fn count(&self, table: &str) -> i64 {
        let query = match table {
            "meeting_moments" => "SELECT count(*) FROM meeting_moments",
            "meeting_decisions" => "SELECT count(*) FROM meeting_decisions",
            "commitments" => "SELECT count(*) FROM commitments",
            "meeting_transcripts" => "SELECT count(*) FROM meeting_transcripts",
            _ => unreachable!(),
        };
        sqlx::query_scalar(query)
            .fetch_one(self.store.postgres())
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn retention_is_separate_from_the_rolling_transcript(pool: PgPool) {
    let r = Room::new(pool).await;
    let s = &r.store;
    assert!(
        s.retain_meeting(&r.reviewer, r.task, r.visit, r.permit(false))
            .await
            .is_err()
    );
    assert!(
        s.retain_meeting(&r.admin, r.task, r.visit, r.permit(false))
            .await
            .is_err()
    );
    let mut bad = r.permit(false);
    bad.room = "Other".into();
    assert!(
        s.retain_meeting(&r.owner, r.task, r.visit, bad)
            .await
            .is_err()
    );
    s.start_meeting(r.visit, ORIGIN).await.unwrap();
    assert!(
        s.retain_meeting(&r.owner, r.task, r.visit, r.permit(false))
            .await
            .is_err()
    );
    s.record_meeting_text(r.visit, "Not retained", &r.key)
        .await
        .unwrap();
    assert_eq!(
        s.meeting_text(&r.owner, r.task, r.visit, &r.key)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(r.find(&r.owner, "").await.is_err());
    s.end_meeting(r.visit).await.unwrap();
    assert_eq!(r.count("meeting_moments").await, 0);
    assert_eq!(r.count("meeting_transcripts").await, 0);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn search_and_withdrawal_cover_frames_clips_and_decision_links(pool: PgPool) {
    let r = Room::new(pool.clone()).await;
    let s = &r.store;
    r.start(true).await;
    s.record_meeting_turn(
        r.visit,
        "North region budget",
        Some("PA_first"),
        false,
        &r.key,
    )
    .await
    .unwrap();
    s.record_meeting_turn(
        r.visit,
        "North competing voices",
        Some("PA_second"),
        true,
        &r.key,
    )
    .await
    .unwrap();
    s.record_meeting_text(r.visit, "North unassigned", &r.key)
        .await
        .unwrap();
    assert!(
        s.attach_meeting_frame(&r.reviewer, r.task, r.visit, r.frame(), &r.key)
            .await
            .is_err()
    );
    s.attach_meeting_frame(&r.owner, r.task, r.visit, r.frame(), &r.key)
        .await
        .unwrap();
    let result = r.find(&r.owner, "NORTH").await.unwrap();
    assert_eq!(result.items.len(), 4);
    assert_eq!(result.items[0].participant.as_deref(), Some("PA_first"));
    assert_eq!(result.items[1].attribution, "overlap");
    assert!(result.items[1].participant.is_none());
    assert_eq!(result.items[2].attribution, "unknown");
    assert!(result.items[3].grayscale.is_some());
    assert!(result.items.iter().all(|m| m.offset_ms >= 0));
    assert!(r.find(&r.reviewer, "").await.is_err());
    assert!(
        s.search_meeting_moments(
            &r.owner,
            r.task,
            r.visit,
            Search {
                query: "".into(),
                after: None
            },
            &keyring()
        )
        .await
        .is_err()
    );
    let moment = result.items[0].id;
    assert!(
        s.accept_meeting_decision(&r.owner, r.task, r.visit, r.selection(moment), &r.key)
            .await
            .is_err()
    );
    s.end_meeting(r.visit).await.unwrap();
    assert_eq!(r.count("meeting_transcripts").await, 0);
    assert_eq!(
        r.find(&r.admin, "pricing NORTH").await.unwrap().items.len(),
        1
    );
    let accept =
        || s.accept_meeting_decision(&r.owner, r.task, r.visit, r.selection(moment), &r.key);
    let (a, b) = tokio::join!(accept(), accept());
    let decision = a.unwrap();
    assert_eq!(decision.commitment_id, b.unwrap().commitment_id);
    assert_eq!(r.count("commitments").await, 1);
    assert!(!decision.verified_outcome);
    assert!(
        s.fulfill_commitment(&r.owner, decision.commitment_id, 1)
            .await
            .is_err()
    );
    assert!(
        s.accept_meeting_decision(
            &r.owner,
            r.task,
            r.visit,
            r.selection(result.items[1].id),
            &r.key
        )
        .await
        .is_err()
    );
    let leaked:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM history WHERE detail::text ILIKE '%north%' OR detail::text LIKE '%PA_first%')
         OR EXISTS(SELECT FROM tasks WHERE input::text ILIKE '%north%')
         OR EXISTS(SELECT FROM meeting_moments WHERE position('North'::bytea in ciphertext)>0)"
    ).fetch_one(&pool).await.unwrap();
    assert!(!leaked);
    s.withdraw_meeting_evidence(&r.owner, r.task, r.visit)
        .await
        .unwrap();
    assert!(r.find(&r.admin, "").await.is_err());
    assert!(accept().await.is_err());
    assert_eq!(r.count("meeting_moments").await, 0);
    assert_eq!(r.count("meeting_decisions").await, 0);
    assert_eq!(r.count("commitments").await, 1);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expiry_and_reappointment_do_not_restore_data(pool: PgPool) {
    let r = Room::new(pool.clone()).await;
    r.start(false).await;
    assert!(
        r.store
            .attach_meeting_frame(&r.owner, r.task, r.visit, r.frame(), &r.key)
            .await
            .is_err()
    );
    r.store
        .record_meeting_text(r.visit, "A temporary turn", &r.key)
        .await
        .unwrap();
    r.store.end_meeting(r.visit).await.unwrap();
    sqlx::query("UPDATE meeting_retention SET approved_at=clock_timestamp()-interval '2 hours',expires_at=clock_timestamp()-interval '1 hour'")
        .execute(&pool).await.unwrap();
    assert!(r.find(&r.owner, "").await.is_err());
    r.store.expire_meeting_text().await.unwrap();
    assert_eq!(r.count("meeting_moments").await, 0);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn existing_promise_is_reused_and_never_fulfilled_by_speech(pool: PgPool) {
    let r = Room::new(pool).await;
    let s = &r.store;
    let p = s
        .approve_meeting_promise(
            &r.owner,
            r.task,
            r.visit,
            promise::Approval {
                seat_id: r.seat,
                task_revision: 1,
                role_digest: r.role.clone(),
                origin: ORIGIN.into(),
                room: "Planning".into(),
                recipient: "one-participant".into(),
                words: promise::WORDS.into(),
            },
        )
        .await
        .unwrap();
    r.start(false).await;
    s.record_meeting_text(r.visit, "One written update", &r.key)
        .await
        .unwrap();
    s.dispatch_meeting_promise(r.visit, "one-participant", "RM_room", "PA_recipient")
        .await
        .unwrap();
    s.meeting_promise_submitted(r.visit).await.unwrap();
    s.end_meeting(r.visit).await.unwrap();
    let m = r.find(&r.owner, "").await.unwrap().items[0].id;
    let decision = s
        .accept_meeting_decision(&r.owner, r.task, r.visit, r.selection(m), &r.key)
        .await
        .unwrap();
    assert_eq!(decision.commitment_id, p.commitment_id);
    assert_eq!(decision.follow_up, p.follow_up);
    assert!(!decision.verified_outcome);
    assert_eq!(r.count("commitments").await, 1);
    assert!(
        s.fulfill_commitment(&r.owner, p.commitment_id, 1)
            .await
            .is_err()
    );
    s.add_membership(&r.admin, r.owner.id(), r.team, "owner")
        .await
        .unwrap();
    assert_eq!(r.find(&r.owner, "").await.unwrap().items.len(), 1);
    for role in ["member", "owner"] {
        s.add_membership(&r.admin, r.owner.id(), r.team, role)
            .await
            .unwrap();
        assert!(r.find(&r.owner, "").await.is_err());
        assert_eq!(r.count("meeting_moments").await, 0);
    }
}

// Seed the broker's journal, then exercise the real outcome review,
// evidence projection and commitment settlement together.
async fn reviewed_result(r: &Room, task: Uuid, kind: &str) -> Uuid {
    let connection = Uuid::new_v4();
    let action = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let mut db = r.store.postgres().begin().await.unwrap();
    sqlx::query("INSERT INTO connections(id,label,provider,endpoint) VALUES($1,'Fixture','fixture-planning','https://records.example.test')")
        .bind(connection).execute(&mut *db).await.unwrap();
    let capability = if kind == "read" {
        "record.read"
    } else {
        "message.send"
    };
    sqlx::query("INSERT INTO operations(connection_id,capability,definition) VALUES ($1,$2,$3)")
        .bind(connection)
        .bind(capability)
        .bind(json!({"verification":{"kind":kind}}))
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
        VALUES($1,$2,1,1,$3,$4,'verified')",
    )
    .bind(action)
    .bind(task)
    .bind("a".repeat(64))
    .bind(json!({"capability":capability,
          "target":{"connection":connection,"resource":"record"},"arguments":{}}))
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO attempts(id,proposal_id,seat_id,generation,outcome,connection,resource)
        VALUES($1,$2,$3,1,'verified',$4,'record')",
    )
    .bind(attempt)
    .bind(action)
    .bind(r.seat)
    .bind(connection)
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO receipts(attempt_id,verified,evidence) VALUES($1,true,'{}')")
        .bind(attempt)
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
        .bind(task)
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO task_outcomes(task_id,revision,report,evidence,proposed_by)
        SELECT $1,1,'Work completed',ARRAY[$2::uuid],principal_id FROM seats WHERE id=$3",
    )
    .bind(task)
    .bind(attempt)
    .bind(r.seat)
    .execute(&mut *db)
    .await
    .unwrap();
    // A delivery must not become evidence when an operation is later edited.
    sqlx::query("UPDATE operations SET definition=$2 WHERE connection_id=$1")
        .bind(connection)
        .bind(json!({"verification":{"kind":"read"}}))
        .execute(&mut *db)
        .await
        .unwrap();
    db.commit().await.unwrap();
    r.store
        .verify_outcome(&r.owner, task, 1, None)
        .await
        .unwrap();
    attempt
}

async fn check_settlement(pool: PgPool, kind: &str) {
    let r = Room::new(pool).await;
    let s = &r.store;
    r.start(false).await;
    s.record_meeting_text(r.visit, "A decision to prepare an update", &r.key)
        .await
        .unwrap();
    s.end_meeting(r.visit).await.unwrap();
    let source = r.find(&r.owner, "decision").await.unwrap().items[0].id;
    let accepted = s
        .accept_meeting_decision(&r.owner, r.task, r.visit, r.selection(source), &r.key)
        .await
        .unwrap();
    reviewed_result(&r, r.task, "read").await;
    let attempt = reviewed_result(&r, accepted.follow_up, kind).await;
    let result = r
        .find(&r.owner, "decision")
        .await
        .unwrap()
        .decision
        .unwrap();
    assert_eq!(result.receipts[0]["receipt_id"], json!(attempt));
    assert_eq!(result.reviewed_by, Some(r.owner.id()));
    assert_eq!(result.verified_outcome, kind == "read");
    assert_eq!(
        s.fulfill_commitment(&r.owner, result.commitment_id, 1)
            .await
            .is_ok(),
        kind == "read"
    );
    let settled = r.find(&r.owner, "").await.unwrap().decision.unwrap();
    assert_eq!(settled.commitment_state == "fulfilled", kind == "read");
}
#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reviewed_external_observation_can_close_the_exact_commitment(pool: PgPool) {
    check_settlement(pool, "read").await;
}
#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn message_receipt_and_human_review_are_not_external_observation(pool: PgPool) {
    check_settlement(pool, "receipt").await;
}
