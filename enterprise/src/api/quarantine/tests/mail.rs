use super::*;
use openemployee_domain::presets::Preset;
use openemployee_store::{InboxConfig, InboxMessage, InboxPage, NewConnection};
mod boundaries;

const SAVED: StatusCode = StatusCode::NO_CONTENT;
struct Inbox {
    f: Fixture,
    team: Uuid,
    connection: Uuid,
    source: Uuid,
    task: Uuid,
    case: String,
}

impl Inbox {
    async fn new(pool: PgPool, preset: Preset) -> Self {
        Self::with_rules(pool, preset, None).await
    }
    async fn with_rules(pool: PgPool, preset: Preset, rules: Option<Vec<SourceRule>>) -> Self {
        let f = Fixture::with_tools(pool, &["mail.message.read", "mail.inbox.intake"]).await;
        if let Some(rules) = rules {
            f.core
                .set_source_rules(
                    &f.admin,
                    f.seat,
                    UpdateSources {
                        expected_revision: 1,
                        rules,
                    },
                )
                .await
                .unwrap();
        }
        let (team, role_digest): (Uuid, String) =
            sqlx::query_as("SELECT team_id,role_digest FROM seats WHERE id=$1")
                .bind(f.seat)
                .fetch_one(&f.pool)
                .await
                .unwrap();
        f.core
            .add_membership(&f.admin, f.employee.id(), team, "reviewer")
            .await
            .unwrap();
        let key = crate::delivery::tests::test_key();
        let connection = f
            .core
            .register_connection(
                &f.admin,
                NewConnection {
                    team_id: Some(team),
                    label: "PRIVATE inbox".into(),
                    provider: preset.provider().into(),
                    endpoint: "http://127.0.0.1:1".into(),
                    credential: Some("fixture".into()),
                    operations: preset.operations(),
                },
                Some(&key),
            )
            .await
            .unwrap()
            .id;
        let source = f
            .core
            .configure_inbox(
                &f.admin,
                connection,
                InboxConfig {
                    seat_id: f.seat,
                    role_digest,
                    duty: "confirm".into(),
                    lookback_hours: 1,
                },
            )
            .await
            .unwrap();
        let lease = f.core.claim_inbox().await.unwrap().unwrap();
        let messages = vec![InboxMessage {
            id: "PRIVATE-thread".into(),
            received_at: chrono::Utc::now(),
            subject: "Shipping PRIVATE-NUMBER".into(),
            sender: "PRIVATE-sender".into(),
            excerpt: "Check order PRIVATE-NUMBER with finance.".into(),
        }];
        f.core
            .finish_inbox(
                &key,
                &lease,
                InboxPage {
                    messages,
                    cursor: "PRIVATE-cursor".into(),
                    more: false,
                },
            )
            .await
            .unwrap();
        let job = f.core.claim_live().await.unwrap().unwrap();
        let task = job.task_id();
        assert!(matches!(
            f.core.plan_live(&job).await,
            Err(Error::Conflict("required content was blocked"))
        ));
        f.core.hold(&job, "blocked").await.unwrap();
        let page = f.call(&f.token, "quarantine", None, StatusCode::OK).await;
        assert_eq!(page["items"][0]["source"], "mail");
        assert!(!page.to_string().contains("PRIVATE") && !page.to_string().contains("Shipping"));
        let case = page["items"][0]["id"].as_str().unwrap().to_owned();
        Self {
            f,
            team,
            connection,
            source,
            task,
            case,
        }
    }
    fn path(&self, action: &str) -> String {
        format!("quarantine/mail/{}/{action}", self.case)
    }
    async fn offer(&self) {
        self.f
            .call(
                &self.f.token,
                &self.path("decision"),
                Some(json!({"action":"offer_read","reviewer_id":self.f.employee.id(),"minutes":5})),
                SAVED,
            )
            .await;
    }
    async fn read(&self, actor: &str, status: StatusCode) -> Value {
        self.f
            .call(actor, &self.path("read"), Some(json!({})), status)
            .await
    }
    async fn mine(&self) -> Value {
        self.f
            .call(&self.f.author, "quarantine/mine", None, StatusCode::OK)
            .await["items"]
            .clone()
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn overlapping_mail_rules_cover_both_subject_and_excerpt(pool: PgPool) {
    let m = Inbox::with_rules(
        pool,
        Preset::GoogleGmail,
        Some(vec![
            redact_part("mail.message", "VATE-NU"),
            rule("PRIVATE-NUMBER"),
        ]),
    )
    .await;
    m.offer().await;
    let response = m.read(&m.f.author, StatusCode::OK).await;
    assert_eq!(
        response["message"],
        json!({"subject":"Shipping [redacted]", "excerpt":"Check order [redacted] with finance."})
    );
    m.read(&m.f.author, STALE).await;
    assert!(m.f.core.mail_evidence(&m.f.employee, m.task).await.is_err());
    assert!(m.f.core.claim_live().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_inbox_exception_remains_one_personal_read_and_never_releases_the_task(pool: PgPool) {
    let m = Inbox::new(pool.clone(), Preset::MicrosoftGraph).await;
    let f = &m.f;
    let reviewers = f
        .call(&f.token, &m.path("reviewers"), None, StatusCode::OK)
        .await;
    assert_eq!(reviewers["items"].as_array().unwrap().len(), 1);
    assert_eq!(reviewers["items"][0]["id"], json!(f.employee.id()));
    let outsider = f.core.authenticate(&f.other).await.unwrap().id();
    f.call(
        &f.token,
        &m.path("decision"),
        Some(json!({"action":"offer_read","reviewer_id":outsider,"minutes":5})),
        STALE,
    )
    .await;
    m.offer().await;
    install(&pool).await.unwrap();
    assert_eq!(m.mine().await[0]["id"], m.case);
    m.read(&f.other, MISSING).await;
    m.read(&f.token, StatusCode::FORBIDDEN).await;
    assert!(
        f.core
            .employee_session(&f.admin, f.employee.id())
            .await
            .is_err()
    );
    let newcomer = f
        .core
        .add_employee(&f.admin, "New reviewer")
        .await
        .unwrap()
        .id;
    let issued = f.core.employee_session(&f.admin, newcomer).await.unwrap();
    m.read(&issued, StatusCode::FORBIDDEN).await;
    let response = m.read(&f.author, StatusCode::OK).await;
    assert_eq!(
        response["message"],
        json!({"subject":"Shipping [redacted]","excerpt":"Check order [redacted] with finance."})
    );
    m.read(&f.author, STALE).await;
    assert_eq!(m.mine().await, json!([]));
    assert!(f.core.mail_evidence(&f.employee, m.task).await.is_err());
    let row:(String,i64,Value,Uuid)=sqlx::query_as("SELECT t.state,t.revision,i.evidence,t.requester_id FROM tasks t JOIN mail_items i ON i.task_id=t.id WHERE t.id=$1").bind(m.task).fetch_one(&pool).await.unwrap();
    assert_eq!(row.0, "waiting");
    assert_eq!(row.1, 1);
    assert_eq!(row.2["unverified_sender"], "PRIVATE-sender");
    assert_eq!(row.2["excerpt"], "Check order PRIVATE-NUMBER with finance.");
    assert_ne!(row.3, f.employee.id());
    assert!(f.core.claim_live().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn losing_the_team_appointment_invalidates_an_unread_offer(pool: PgPool) {
    let m = Inbox::new(pool.clone(), Preset::GoogleGmail).await;
    let f = &m.f;
    m.offer().await;
    f.core
        .add_membership(&f.admin, f.employee.id(), m.team, "member")
        .await
        .unwrap();
    f.core
        .add_membership(&f.admin, f.employee.id(), m.team, "reviewer")
        .await
        .unwrap();
    m.read(&f.author, STALE).await;
    assert_eq!(m.mine().await, json!([]));
    // Reinstating the same reviewer does not clear the end marker.
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM oe_mail_review_ended")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}
