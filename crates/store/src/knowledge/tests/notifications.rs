use super::*;
use crate::{
    Keyring,
    knowledge_notifications::{Registration, SignedNotice},
};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::{io::Write, os::unix::fs::OpenOptionsExt};

const SECRET: &str = "test-only-knowledge-notice-authenticator";

struct Case {
    db: Store,
    admin: Human,
    connection: Uuid,
    collection: Uuid,
    key: Keyring,
    subscription: Uuid,
}

impl Case {
    async fn new(pool: sqlx::PgPool) -> Self {
        Self::at(pool, "http://127.0.0.1:1".into()).await
    }

    async fn at(pool: sqlx::PgPool, endpoint: String) -> Self {
        let (db, admin, employee, _) = setup(pool).await;
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(Keyring::generate().as_ref()).unwrap();
        let key = Keyring::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let connection = db
            .register_knowledge_source(
                &admin,
                NewSource {
                    provider: "wikipedia".into(),
                    label: "Wiki".into(),
                    endpoint,
                    index_credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let cfg = || Registration {
            source: "wiki".into(),
            revision: 0,
            secret: SECRET.into(),
        };
        assert!(
            db.register_source_notifications(&admin, connection, cfg(), &key)
                .await
                .is_err()
        );
        let collection = db
            .select_source(
                &admin,
                connection,
                SelectSource {
                    label: "Root".into(),
                    external_id: "0".into(),
                    synchronized: true,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            db.register_source_notifications(&employee, connection, cfg(), &key)
                .await,
            Err(Error::Denied)
        ));
        let status = db
            .register_source_notifications(&admin, connection, cfg(), &key)
            .await
            .unwrap();
        assert!(matches!(
            db.register_source_notifications(&admin, connection, cfg(), &key)
                .await,
            Err(Error::Conflict(_))
        ));
        Self {
            db,
            admin,
            connection,
            collection,
            key,
            subscription: status.subscription.unwrap(),
        }
    }

    async fn send(&self, delivery: &str, kind: &str) -> Result<(), Error> {
        let body = serde_json::to_vec(
            &json!({"provider":"wikipedia","source":"wiki","collection":"0",
            "delivery":delivery,"kind":kind}),
        )
        .unwrap();
        let timestamp = Utc::now().timestamp();
        let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
        mac.update(
            format!(
                "oe-knowledge-v1\n{}\n{}\n{timestamp}\n",
                self.connection, self.subscription
            )
            .as_bytes(),
        );
        mac.update(&body);
        self.db
            .notify_source(
                self.connection,
                SignedNotice {
                    subscription: self.subscription,
                    timestamp,
                    signature: &mac.finalize().into_bytes(),
                    body: &body,
                },
                &self.key,
            )
            .await
    }

    async fn due(&self) -> KnowledgeScan {
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(self.collection)
            .execute(self.db.postgres())
            .await
            .unwrap();
        self.db.claim_scan().await.unwrap().unwrap()
    }

    async fn status(&self) -> SyncStatus {
        self.db
            .sync_status(&self.admin, self.collection)
            .await
            .unwrap()
    }

    async fn prove(&self, document: &KnowledgeDocument) {
        let access = self
            .db
            .source_access(&self.admin, self.connection, Some(self.collection))
            .await
            .unwrap();
        let proof = self
            .db
            .begin_source_read(
                &self.admin,
                &access,
                &document.external_id,
                &document.source_revision,
            )
            .await
            .unwrap();
        assert!(
            self.db
                .confirm_source_read(&self.admin, &access, proof, document)
                .await
                .unwrap()
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_notifications_coalesce_without_disturbing_cursors_or_backoff(
    pool: sqlx::PgPool,
) {
    let t = Case::new(pool).await;
    let scan = t.due().await;
    t.db.finish_scan(&scan, &t.key, vec![], Some("page-2"))
        .await
        .unwrap();
    let (one, two) = tokio::join!(t.send("d1", "changed"), t.send("d1", "changed"));
    one.unwrap();
    two.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_notice_receipts")
            .fetch_one(t.db.postgres())
            .await
            .unwrap(),
        1
    );
    assert!(matches!(
        t.send("d1", "withdrawn").await,
        Err(Error::Conflict(_))
    ));
    let page = t.due().await;
    assert_eq!(page.cursor(&t.key).unwrap().unwrap().as_str(), "page-2");
    t.send("d2", "changed").await.unwrap();
    t.db.finish_scan(&page, &t.key, vec![], None).await.unwrap();
    let status = t.status().await;
    assert_eq!(status.state, "pending");
    assert_eq!(status.refresh_pending, "ordinary");
    assert!(!status.refresh_required);
    let throttle: DateTime<Utc> =
        sqlx::query_scalar("SELECT refresh_after FROM knowledge_sync WHERE collection_id=$1")
            .bind(t.collection)
            .fetch_one(t.db.postgres())
            .await
            .unwrap();
    assert!(status.due_at >= throttle);
    let retry = t.due().await;
    assert_eq!(t.status().await.refresh_pending, "none");
    t.db.fail_scan(&retry, "throttled", Some(600))
        .await
        .unwrap();
    let delay = t.status().await.due_at;
    t.send("d3", "changed").await.unwrap();
    t.send("d4", "permissions_changed").await.unwrap();
    assert_eq!(t.status().await.due_at, delay);
    let s = t.status().await;
    t.db.manage_sync(&t.admin, t.collection, s.generation, true, false)
        .await
        .unwrap();
    t.send("d5", "withdrawn").await.unwrap();
    let s = t.status().await;
    assert!(s.paused && s.refresh_required);
    t.db.manage_sync(&t.admin, t.collection, s.generation, false, true)
        .await
        .unwrap();
    assert_eq!(t.status().await.due_at, delay);
    assert!(t.db.claim_scan().await.unwrap().is_none());
    let final_scan = t.due().await;
    t.db.finish_scan(&final_scan, &t.key, vec![], None)
        .await
        .unwrap();
    assert_eq!(t.status().await.state, "current");
    assert!(!t.status().await.refresh_required);
    assert!(t.db.claim_scan().await.unwrap().is_none());
    // Move the throttle deadline, rather than sleeping through it.
    sqlx::query("UPDATE knowledge_sync SET refresh_after=now() WHERE collection_id=$1")
        .bind(t.collection)
        .execute(t.db.postgres())
        .await
        .unwrap();
    t.send("fresh-delivery", "changed").await.unwrap();
    assert!(t.db.claim_scan().await.unwrap().is_some());
}

async fn wiki_refresh() -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let first = json!({"query":{"pages":[{"pageid":124,"ns":0,"title":"Survivor","lastrevid":9,
            "revisions":[{"revid":9,"timestamp":"2026-01-01T00:00:00Z","slots":{"main":{"content":"Surviving content"}}}]}]},
            "continue":{"continue":"gapcontinue||","gapcontinue":"Next"}});
        for (expected, body) in [
            ("generator=allpages", first.clone()),
            ("gapcontinue=Next", json!({"batchcomplete":true})),
            ("generator=allpages", first),
            (
                "pageids=123&prop=info",
                json!({"batchcomplete":true,"query":{"pages":[{"pageid":123,"ns":2,"lastrevid":10}]}}),
            ),
        ] {
            let (stream, _) = socket.accept().await.unwrap();
            let mut io = BufReader::new(stream);
            let mut line = String::new();
            io.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("GET /api.php?") && line.contains(expected));
            loop {
                line.clear();
                assert!(io.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
            }
            let body = body.to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            io.get_mut().write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (endpoint, server)
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_notifications_fence_reads_until_post_notice_scan_and_new_reader_proof(
    pool: sqlx::PgPool,
) {
    let (endpoint, server) = wiki_refresh().await;
    let mut t = Case::at(pool, endpoint).await;
    let document = doc("123", "abc", "Confidential brief");
    let survivor = doc("124", "def", "Surviving content");
    let scan = t.due().await;
    t.db.finish_scan(
        &scan,
        &t.key,
        vec![document.clone(), survivor.clone()],
        None,
    )
    .await
    .unwrap();
    t.prove(&document).await;
    t.prove(&survivor).await;
    let hit =
        t.db.search_knowledge(&t.admin, query("Confidential"))
            .await
            .unwrap()
            .remove(0);
    let stale =
        t.db.source_access(&t.admin, t.connection, Some(t.collection))
            .await
            .unwrap();
    let proof =
        t.db.begin_source_read(&t.admin, &stale, "124", "def")
            .await
            .unwrap();
    let first_page = t.due().await;
    t.db.finish_scan(&first_page, &t.key, vec![], Some("before"))
        .await
        .unwrap();
    let stale_scan = t.due().await;
    t.send("remove", "withdrawn").await.unwrap();
    assert!(t.db.check_scan(&stale_scan).await.is_err());
    assert!(
        t.db.finish_scan(&stale_scan, &t.key, vec![], None)
            .await
            .is_err()
    );
    assert!(
        t.db.resolve_knowledge_hit(&t.admin, hit.citation_id)
            .await
            .is_err()
    );
    assert!(
        t.db.confirm_source_read(&t.admin, &stale, proof, &survivor)
            .await
            .is_err()
    );
    assert!(
        t.db.source_candidates(&t.admin, t.collection, "Surviving")
            .await
            .is_err()
    );
    let held = t.status().await;
    assert!(held.refresh_required && !held.paused);
    assert_eq!(held.indexed, 2, "a notice alone cannot delete data");
    assert_eq!(held.pages, 0);
    let mut scan = t.due().await;
    assert!(scan.cursor(&t.key).unwrap().is_none());
    let listed = scan.checked_departure_page(&t.db, &t.key).await.unwrap();
    assert_eq!(listed.items[0].document.id, survivor.external_id);
    let cursor = listed.next.unwrap();
    t.db.finish_scan(&scan, &t.key, vec![survivor.clone()], Some(&cursor))
        .await
        .unwrap();
    let page = t.due().await;
    t.send("changed-acl", "permissions_changed").await.unwrap();
    t.send("fresh", "changed").await.unwrap();
    t.db.fail_scan(&page, "unavailable", None).await.unwrap();
    assert!(t.status().await.refresh_required);
    t.db = Store::from_pool(t.db.pool.clone()).await.unwrap();
    let mut recovered = t.due().await;
    assert_eq!(recovered.cursor(&t.key).unwrap().unwrap().as_str(), cursor);
    assert!(matches!(
        t.db.finish_scan(&recovered, &t.key, vec![], None).await,
        Err(Error::Conflict("unverified source departures"))
    ));
    let end = recovered
        .checked_departure_page(&t.db, &t.key)
        .await
        .unwrap();
    assert!(end.items.is_empty() && end.next.is_none());
    tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    t.db.finish_scan(&recovered, &t.key, vec![], None)
        .await
        .unwrap();
    assert_eq!(t.status().await.indexed, 1);
    assert!(t.status().await.refresh_required);
    let scan = t.due().await;
    t.send("changed-acl", "permissions_changed").await.unwrap(); // exact retry, no extra hold
    t.db.disable_source_notifications(&t.admin, t.connection, 1)
        .await
        .unwrap();
    assert!(matches!(
        t.send("after-disable", "changed").await,
        Err(Error::Denied)
    ));
    assert!(
        t.db.source_access(&t.admin, t.connection, Some(t.collection))
            .await
            .is_err()
    );
    t.db.finish_scan(&scan, &t.key, vec![survivor.clone()], None)
        .await
        .unwrap();
    assert!(!t.status().await.refresh_required);
    assert!(
        t.db.search_knowledge(&t.admin, query("Surviving"))
            .await
            .unwrap()
            .is_empty()
    );
    t.prove(&survivor).await;
    assert_eq!(
        t.db.search_knowledge(&t.admin, query("Surviving"))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        t.db.resolve_knowledge_hit(&t.admin, hit.citation_id)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_notifications_replay_window_and_disconnect_are_durable(pool: sqlx::PgPool) {
    let t = Case::new(pool).await;
    t.send("a", "changed").await.unwrap();
    sqlx::query("UPDATE knowledge_notice_receipts SET received_at=now()-interval '8 days'")
        .execute(t.db.postgres())
        .await
        .unwrap();
    t.send("b", "changed").await.unwrap();
    sqlx::query("UPDATE knowledge_sources SET notice_sequence=20001 WHERE connection_id=$1")
        .bind(t.connection)
        .execute(t.db.postgres())
        .await
        .unwrap();
    t.send("c", "changed").await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, Vec<i64>>(
            "SELECT array_agg(sequence) FROM knowledge_notice_receipts"
        )
        .fetch_one(t.db.postgres())
        .await
        .unwrap(),
        vec![20002]
    );
    sqlx::query("UPDATE connections SET enabled=false WHERE id=$1")
        .bind(t.connection)
        .execute(t.db.postgres())
        .await
        .unwrap();
    assert!(matches!(t.send("d", "withdrawn").await, Err(Error::Denied)));
    let active: bool = sqlx::query_scalar(
        "SELECT notice_subscription IS NOT NULL OR notice_secret IS NOT NULL
        FROM knowledge_sources WHERE connection_id=$1",
    )
    .bind(t.connection)
    .fetch_one(t.db.postgres())
    .await
    .unwrap();
    assert!(!active);
}
