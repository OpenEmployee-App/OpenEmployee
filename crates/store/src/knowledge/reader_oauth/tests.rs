use super::*;
use crate::{CollectionGrant, NewSource, SelectSource};
use std::{io::Write, os::unix::fs::OpenOptionsExt};

struct Setup {
    store: Store,
    key: Keyring,
    person: Human,
    admin: Human,
    registration: Uuid,
    connection: Uuid,
    collection: Uuid,
    unverified: Human,
}

const ORIGIN: &str = "https://desk.example.org";
fn new_secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn issued<'a>(subject: &'a str, access: &'a str, refresh: &'a str) -> Issued<'a> {
    Issued {
        label: Some("reader@example.org"),
        subject,
        access,
        refresh,
        expires_at: Utc::now() + Duration::hours(1),
    }
}
impl Setup {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Research", "Owner").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let person_id = store.add_employee(&admin, "Reader").await.unwrap().id;
        let verified = store.employee_session(&admin, person_id).await.unwrap();
        sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
            .bind(person_id)
            .execute(store.postgres())
            .await
            .unwrap();
        let person = store.authenticate(&verified).await.unwrap();
        let unverified = store
            .authenticate(&store.employee_session(&admin, person_id).await.unwrap())
            .await
            .unwrap();
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .mode(0o600)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(Keyring::generate().as_ref()).unwrap();
        let key = Keyring::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let endpoint = "https://www.googleapis.com/drive/v3";
        let connection = store
            .register_knowledge_source(
                &admin,
                NewSource {
                    label: "Documents".into(),
                    provider: "google.drive".into(),
                    endpoint: endpoint.into(),
                    index_credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let collection = store
            .select_source(
                &admin,
                connection,
                SelectSource {
                    label: "Policies".into(),
                    external_id: "docs".into(),
                    synchronized: false,
                },
            )
            .await
            .unwrap();
        store
            .set_collection_grant(
                &admin,
                collection,
                1,
                person_id,
                Some(CollectionGrant {
                    principal_id: person_id,
                    can_publish: false,
                    can_delegate: false,
                    expires_at: None,
                }),
            )
            .await
            .unwrap();
        let registration = store
            .register_reader_app(
                &admin,
                connection,
                Registration {
                    provider: "google.drive".into(),
                    endpoint: endpoint.into(),
                    tenant: "example.org".into(),
                    client_id: "desk".into(),
                    client_secret: Zeroizing::new("app-fixture".into()),
                    redirect_uri: format!("{ORIGIN}/api/v1/knowledge/oauth/google.drive/callback"),
                    scopes: vec!["openid".into()],
                },
                &key,
            )
            .await
            .unwrap();
        Self {
            store,
            key,
            person,
            admin,
            connection,
            collection,
            registration,
            unverified,
        }
    }
    async fn start(&self, who: &Human, state: &str, browser: &str) -> Result<Uuid, Error> {
        self.store
            .begin_reader_consent(
                who,
                self.connection,
                Challenge {
                    registration: self.registration,
                    origin: ORIGIN,
                    state,
                    browser,
                    verifier: &new_secret(),
                },
                &self.key,
            )
            .await
            .map(|r| r.0)
    }
    async fn stage(&self) -> Uuid {
        self.stage_account("account-1").await
    }
    async fn stage_account(&self, subject: &str) -> Uuid {
        let state = new_secret();
        let browser = new_secret();
        let flow = self.start(&self.person, &state, &browser).await.unwrap();
        let request = self
            .store
            .take_reader_consent("google.drive", &state, &browser, &self.key)
            .await
            .unwrap();
        self.store
            .stage_reader_consent(
                request,
                issued(subject, "first-access", "first-renew"),
                &self.key,
            )
            .await
            .unwrap();
        flow
    }
    async fn connect(&self) -> Uuid {
        let flow = self.stage().await;
        self.store
            .confirm_reader_consent(&self.person, self.connection, flow, &self.key)
            .await
            .unwrap()
    }
    async fn due(&self, id: Uuid) {
        sqlx::query("UPDATE knowledge_identities SET expires_at=clock_timestamp()+interval '50 seconds' WHERE id=$1").bind(id).execute(self.store.postgres()).await.unwrap();
    }
    async fn reserve(&self) -> Result<Refresh, Error> {
        self.store
            .reserve_reader_refresh(&self.person, self.connection, &self.key)
            .await
    }
    async fn state(&self) -> Value {
        self.store
            .reader_connection_status(&self.person, self.connection)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_reader_can_end_a_personal_connection_after_losing_the_source(pool: sqlx::PgPool) {
    let c = Setup::new(pool).await;
    let identity = c.connect().await;
    let list = |person| c.store.personal_source_accounts(person, None);
    assert!(list(&c.unverified).await.is_err());
    let owned = list(&c.person).await.unwrap();
    let first = &owned["items"][0];
    assert_eq!(first["identity"], json!(identity));
    assert_eq!(first["connection"], json!(c.connection));
    assert_eq!(first["label"], "Documents");
    assert_eq!(first["state"], "connected");
    assert!(owned["next_after"].is_null());
    assert!(!owned.to_string().contains("first-"));
    assert!(!owned.to_string().contains("account-1"));
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(c.admin.id())
        .execute(c.store.postgres())
        .await
        .unwrap();
    assert_eq!(list(&c.admin).await.unwrap()["items"], json!([]));

    c.store
        .set_collection_grant(&c.admin, c.collection, 2, c.person.id(), None)
        .await
        .unwrap();
    assert!(
        c.store
            .knowledge_sources(&c.person)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        c.store
            .source_access(&c.person, c.connection, Some(c.collection))
            .await
            .is_err()
    );
    let unshared = list(&c.person).await.unwrap();
    let entry = &unshared["items"][0];
    assert_eq!(entry["identity"], json!(identity));
    assert_eq!(entry["state"], "unshared");
    assert!(entry.get("connection").is_none() && entry.get("label").is_none());
    for hidden in [
        "Documents",
        "Policies",
        "googleapis.com/drive/v3",
        &c.connection.to_string(),
    ] {
        assert!(!unshared.to_string().contains(hidden));
    }
    c.store
        .revoke_source_identity(&c.person, identity)
        .await
        .unwrap();
    assert_eq!(list(&c.person).await.unwrap()["items"], json!([]));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_manual_account_can_be_disconnected_but_not_used(pool: sqlx::PgPool) {
    let c = Setup::new(pool).await;
    let bind = || crate::BindSource {
        principal_id: c.person.id(),
        subject: "reader".into(),
        credential: new_secret(),
        expires_at: Utc::now() + Duration::hours(1),
    };
    let id = c
        .store
        .bind_source_identity(&c.person, c.connection, bind(), &c.key)
        .await
        .unwrap();
    let before = c
        .store
        .source_access(&c.person, c.connection, Some(c.collection))
        .await
        .unwrap();
    sqlx::query("UPDATE knowledge_identities SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(id).execute(c.store.postgres()).await.unwrap();
    assert!(
        c.store
            .check_source_access(&c.person, &before)
            .await
            .is_err()
    );
    let status = c.state().await;
    assert_eq!(status["state"], "manual");
    assert_eq!(status["identity"], json!(id));
    for who in [&c.person, &c.unverified, &c.admin] {
        let sources = c.store.knowledge_sources(who).await.unwrap();
        let row = sources.iter().find(|s| s.id == c.connection).unwrap();
        assert_eq!(row.identity, None);
        if who.session == c.person.session {
            assert_eq!(row.expired_manual_identity, Some(id));
            assert!(row.expires_at.unwrap() < Utc::now());
        } else {
            assert_eq!(row.expired_manual_identity, None);
            assert_eq!(row.expires_at, None);
        }
    }
    assert!(matches!(
        c.store
            .bind_source_identity(&c.person, c.connection, bind(), &c.key)
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        c.start(&c.person, &new_secret(), &new_secret()).await,
        Err(Error::Conflict(_))
    ));
    c.store.revoke_source_identity(&c.person, id).await.unwrap();
    assert_eq!(c.state().await["state"], "available");
    let fresh = c
        .store
        .bind_source_identity(&c.person, c.connection, bind(), &c.key)
        .await
        .unwrap();
    assert_ne!(fresh, id);
    let after = c
        .store
        .source_access(&c.person, c.connection, Some(c.collection))
        .await
        .unwrap();
    assert_eq!(after.identity, Some(fresh));
    assert!(
        c.store
            .check_source_access(&c.person, &before)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn personal_consent_requires_the_original_browser_session_and_employee(pool: sqlx::PgPool) {
    let c = Setup::new(pool).await;
    let (state, browser) = (new_secret(), new_secret());
    assert!(c.start(&c.unverified, &state, &browser).await.is_err());
    assert!(c.start(&c.admin, &state, &browser).await.is_err());
    let flow = c.start(&c.person, &state, &browser).await.unwrap();
    let reader_status = async |person: &Human| {
        c.store
            .knowledge_sources(person)
            .await
            .unwrap()
            .remove(0)
            .personal_read
    };
    assert_eq!(reader_status(&c.person).await, "pending");
    assert_eq!(reader_status(&c.unverified).await, "verify");
    let take = |p: &str, b: &str| {
        let p = p.to_owned();
        let b = b.to_owned();
        let c = &c;
        let state = &state;
        async move { c.store.take_reader_consent(&p, state, &b, &c.key).await }
    };
    assert!(take("microsoft.graph", &browser).await.is_err());
    assert!(take("google.drive", &new_secret()).await.is_err());
    let grant = take("google.drive", &browser).await.unwrap();
    assert!(take("google.drive", &browser).await.is_err());
    c.store
        .stage_reader_consent(
            grant,
            issued("account-1", "secret-access", "secret-renew"),
            &c.key,
        )
        .await
        .unwrap();
    let view = c.state().await;
    assert_eq!(view["state"], "review");
    assert_eq!(reader_status(&c.person).await, "review");
    assert!(!view.to_string().contains("secret-"));
    assert!(
        c.store
            .source_access(&c.person, c.connection, Some(c.collection))
            .await
            .is_err()
    );
    for who in [&c.unverified, &c.admin] {
        assert!(
            c.store
                .confirm_reader_consent(who, c.connection, flow, &c.key)
                .await
                .is_err()
        );
    }
    c.store
        .cancel_reader_consent(&c.person, c.connection, flow)
        .await
        .unwrap();
    assert_eq!(reader_status(&c.person).await, "disconnected");
    assert!(
        c.store
            .confirm_reader_consent(&c.person, c.connection, flow, &c.key)
            .await
            .is_err()
    );
    let flow = c.stage().await;
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1")
        .bind(c.person.session)
        .execute(c.store.postgres())
        .await
        .unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM knowledge_oauth_flows WHERE id=$1)"
        )
        .bind(flow)
        .fetch_one(c.store.postgres())
        .await
        .unwrap()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn individual_read_status_matches_the_account_list_during_renewal(pool: sqlx::PgPool) {
    let c = Setup::new(pool).await;
    let id = c.connect().await;
    let check = async |expected: &str| {
        let detail = c.state().await;
        let page = c
            .store
            .personal_source_accounts(&c.person, None)
            .await
            .unwrap();
        let source = c
            .store
            .knowledge_sources(&c.person)
            .await
            .unwrap()
            .remove(0);
        assert_eq!(detail["state"], expected);
        assert_eq!(source.personal_read, expected);
        assert_eq!(page["items"][0]["state"], expected);
        assert_eq!(page["items"][0]["purpose"], "personal_read");
        assert_eq!(detail["purpose"], "personal_read");
        assert_eq!(page["items"][0]["identity"], detail["identity"]);
        assert!(!detail.to_string().contains("first-"));
    };
    check("connected").await;
    let other = c
        .store
        .knowledge_sources(&c.unverified)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(other.personal_read, "verify");
    assert!(other.identity.is_none() && other.expires_at.is_none());
    c.due(id).await;
    check("renewable").await;
    sqlx::query("UPDATE knowledge_identities SET expires_at=statement_timestamp() WHERE id=$1")
        .bind(id)
        .execute(c.store.postgres())
        .await
        .unwrap();
    check("renewable").await;
    assert!(matches!(c.reserve().await, Ok(Refresh::Pending(_))));
    check("renewing").await;
    sqlx::query(
        "UPDATE knowledge_oauth_grants SET lease_until=statement_timestamp() WHERE identity_id=$1",
    )
    .bind(id)
    .execute(c.store.postgres())
    .await
    .unwrap();
    check("reconnect").await;
    c.store.revoke_source_identity(&c.person, id).await.unwrap();
    assert_eq!(c.state().await["state"], "available");
    assert_eq!(
        c.store.knowledge_sources(&c.person).await.unwrap()[0].personal_read,
        "disconnected"
    );
    let next = c.connect().await;
    sqlx::query("UPDATE knowledge_oauth_grants SET consent_until=statement_timestamp()+interval '90 seconds' WHERE identity_id=$1")
        .bind(next).execute(c.store.postgres()).await.unwrap();
    check("reconnect").await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn renewal_is_single_use_and_cannot_undo_disconnect(pool: sqlx::PgPool) {
    let c = Setup::new(pool).await;
    let id = c.connect().await;
    assert!(matches!(c.reserve().await, Ok(Refresh::Ready)));
    let prior = c
        .store
        .source_access(&c.person, c.connection, Some(c.collection))
        .await
        .unwrap();
    c.due(id).await;
    let (a, b) = tokio::join!(c.reserve(), c.reserve());
    let permit = match (a, b) {
        (Ok(Refresh::Pending(p)), Err(Error::Conflict(_)))
        | (Err(Error::Conflict(_)), Ok(Refresh::Pending(p))) => *p,
        _ => panic!("expected one renewal lease"),
    };
    assert_eq!(permit.refresh_token.as_str(), "first-renew");
    c.store
        .finish_reader_refresh(
            &c.person,
            permit,
            Some(issued("account-1", "second-access", "second-renew")),
            &c.key,
        )
        .await
        .unwrap();
    assert!(
        c.store
            .check_source_access(&c.person, &prior)
            .await
            .is_err()
    );
    let current = c
        .store
        .source_access(&c.person, c.connection, Some(c.collection))
        .await
        .unwrap();
    assert_eq!(
        current.credential(Some(&c.key)).unwrap().as_str(),
        "second-access"
    );
    c.due(id).await;
    let Refresh::Pending(p) = c.reserve().await.unwrap() else {
        panic!()
    };
    assert_eq!(p.refresh_token.as_str(), "second-renew");
    c.store.revoke_source_identity(&c.person, id).await.unwrap();
    assert!(
        c.store
            .finish_reader_refresh(
                &c.person,
                *p,
                Some(issued("account-1", "late", "late-renew")),
                &c.key
            )
            .await
            .is_err()
    );
    assert!(
        c.store
            .source_access(&c.person, c.connection, Some(c.collection))
            .await
            .is_err()
    );
    assert_eq!(c.state().await["state"], "available");
    assert!(sqlx::query_scalar::<_,bool>("SELECT refresh_secret IS NULL AND lease IS NULL FROM knowledge_oauth_grants WHERE identity_id=$1")
        .bind(id).fetch_one(c.store.postgres()).await.unwrap());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_lost_reply_or_changed_subject_requires_fresh_consent(pool: sqlx::PgPool) {
    let c = Setup::new(pool).await;
    for scenario in 0..3 {
        let id = c.connect().await;
        c.due(id).await;
        let Refresh::Pending(p) = c.reserve().await.unwrap() else {
            panic!()
        };
        if scenario == 0 {
            sqlx::query("UPDATE knowledge_oauth_grants SET lease_until=clock_timestamp() WHERE identity_id=$1").bind(id).execute(c.store.postgres()).await.unwrap();
        } else {
            let reply = (scenario == 1).then(|| issued("different-user", "access", "renew"));
            assert!(
                c.store
                    .finish_reader_refresh(&c.person, *p, reply, &c.key)
                    .await
                    .is_err()
            );
        }
        assert!(c.reserve().await.is_err());
        assert_eq!(c.state().await["state"], "reconnect");
        assert!(
            c.store
                .source_access(&c.person, c.connection, Some(c.collection))
                .await
                .is_err()
        );
        c.store.revoke_source_identity(&c.person, id).await.unwrap();
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reconnect_at_another_replica_cannot_inherit_an_earlier_renewal(pool: sqlx::PgPool) {
    let peer_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let c = Setup::new(pool).await;
    let peer = Store::from_pool(peer_pool.clone()).await.unwrap();
    let mut current = c.connect().await;
    // All three accounts have the same display email. Even an unchanged
    // provider subject must receive a new identity after disconnection.
    for subject in ["account-1", "account-2"] {
        let prior = c
            .store
            .source_access(&c.person, c.connection, Some(c.collection))
            .await
            .unwrap();
        assert_eq!(prior.identity, Some(current));
        c.due(current).await;
        let (first, second) = tokio::join!(
            c.reserve(),
            peer.reserve_reader_refresh(&c.person, c.connection, &c.key),
        );
        let pending = match (first, second) {
            (Ok(Refresh::Pending(p)), Err(Error::Conflict(_)))
            | (Err(Error::Conflict(_)), Ok(Refresh::Pending(p))) => *p,
            _ => panic!("only one replica may renew"),
        };
        peer.revoke_source_identity(&c.person, current)
            .await
            .unwrap();
        let flow = c.stage_account(subject).await;
        let replacement = peer
            .confirm_reader_consent(&c.person, c.connection, flow, &c.key)
            .await
            .unwrap();
        assert_ne!(replacement, current);
        assert!(
            c.store
                .finish_reader_refresh(
                    &c.person,
                    pending,
                    Some(issued("account-1", "old-reply", "old-renewal")),
                    &c.key
                )
                .await
                .is_err()
        );
        assert!(peer.check_source_access(&c.person, &prior).await.is_err());
        let after = c
            .store
            .source_access(&c.person, c.connection, Some(c.collection))
            .await
            .unwrap();
        assert_eq!(after.identity, Some(replacement));
        assert_eq!(
            after.credential(Some(&c.key)).unwrap().as_str(),
            "first-access"
        );
        let status = c.state().await;
        assert_eq!(status["subject"], subject);
        assert_eq!(status["account_label"], "reader@example.org");
        assert_eq!(status["state"], "connected");
        current = replacement;
    }
    peer_pool.close().await;
}
