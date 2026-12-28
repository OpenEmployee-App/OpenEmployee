use super::*;

pub(super) fn github_row(headers: &HeaderMap, repo: &str, mut row: Value) -> Value {
    let host = headers[header::HOST].to_str().unwrap();
    row["repository_url"] = format!("http://{host}/repos/{repo}").into();
    row["id"] = (1000 + row["number"].as_u64().unwrap()).into();
    row
}

use axum::extract::OriginalUri;
use openemployee_store::{Human, Keyring, NewSource, SelectSource, SyncStatus};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
enum Repo {
    GitHub,
    GitLab,
    Bitbucket,
}

impl Repo {
    fn spec(self) -> (&'static str, &'static str, &'static str, &'static str, u64) {
        match self {
            Self::Bitbucket => (
                "bitbucket",
                "/2.0/repositories/labs/checks",
                "{20000000-0000-4000-8000-000000000001}",
                "/pullrequests",
                25,
            ),
            Self::GitLab => ("gitlab", "/api/v4", "42", "/projects/42/issues", 50),
            Self::GitHub => (
                "github.issues",
                "/repos/labs/checks",
                "issues",
                "/issues",
                50,
            ),
        }
    }

    fn row(self, headers: &HeaderMap, n: u64, edited: bool) -> Value {
        let updated = if edited {
            "2026-12-04T10:00:00Z"
        } else {
            "2026-12-03T10:00:00Z"
        };
        match self {
            Self::Bitbucket => {
                json!({"id":n,"title":format!("Renewal {n}"),"state":"OPEN","updated_on":updated,"description":format!("Renewal {n} {updated}"),
                "destination":{"repository":{"uuid":self.spec().2}},"source":{"repository":{"uuid":"{20000000-0000-4000-8000-000000000002}"}}})
            }
            Self::GitLab => {
                json!({"id":n+1000,"iid":n,"project_id":42,"title":format!("Renewal {n}"),"state":"opened","updated_at":updated,"description":format!("Renewal {n} {updated}")})
            }
            Self::GitHub => github_row(
                headers,
                "labs/checks",
                json!({"number":n,"title":format!("Renewal {n}"),"state":"open","updated_at":updated,"body":format!("Renewal {n} {updated}")}),
            ),
        }
    }
}

#[derive(Default)]
struct StateOfRepo {
    omit: Option<u64>,
    edited: bool,
    trouble: &'static str,
    lists: Vec<u64>,
    checks: Vec<u64>,
}

type Shared = Arc<Mutex<StateOfRepo>>;

async fn serve(
    State((repo, remote)): State<(Repo, Shared)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let mut remote = remote.lock().unwrap();
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
    let (_, base, _, list, limit) = repo.spec();
    let path = format!("{base}{list}");
    if uri.path() == path {
        let page = params["page"].parse::<u64>().unwrap();
        remote.lists.push(page);
        let visible = (1..=limit + 1)
            .filter(|n| Some(*n) != remote.omit)
            .collect::<Vec<_>>();
        let rows = visible
            .iter()
            .skip(((page - 1) * limit) as usize)
            .take(limit as usize)
            .map(|&id| repo.row(&headers, id, remote.edited && id == limit + 1))
            .collect::<Vec<_>>();
        return match repo {
            Repo::GitHub | Repo::GitLab => Json(rows).into_response(),
            Repo::Bitbucket => {
                let mut data = json!({"values":rows,"page":page,"pagelen":limit});
                if page == 1 {
                    data["next"] = format!("{path}?page=2").into();
                }
                Json(data).into_response()
            }
        };
    }
    let id = uri
        .path()
        .strip_prefix(&format!("{path}/"))
        .unwrap()
        .parse::<u64>()
        .unwrap();
    remote.checks.push(id);
    match remote.trouble {
        "moved" | "other_global" => {
            let mut row = repo.row(&headers, id, false);
            row["moved_to_id"] = 7777.into();
            if remote.trouble == "other_global" {
                row["id"] = 9876.into();
            }
            Json(row).into_response()
        }
        "hidden" => StatusCode::NOT_FOUND.into_response(),
        "denied" => StatusCode::FORBIDDEN.into_response(),
        "throttle" => (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "180")],
        )
            .into_response(),
        _ => Json(repo.row(&headers, id, remote.edited)).into_response(),
    }
}

struct Fixture {
    store: Store,
    owner: Human,
    key: Arc<Keyring>,
    id: Uuid,
    remote: Shared,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Fixture {
    async fn new(pool: sqlx::PgPool, repo: Repo) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Office", "Admin").await.unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let key = notion_tests::keyring();
        let remote = Arc::new(Mutex::new(StateOfRepo::default()));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (provider, base, collection, _, _) = repo.spec();
        let endpoint = format!("http://{}{base}", socket.local_addr().unwrap());
        let app = Router::new()
            .fallback(get(serve))
            .with_state((repo, remote.clone()));
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let connection = store
            .register_knowledge_source(
                &owner,
                NewSource {
                    provider: provider.into(),
                    label: "Work".into(),
                    endpoint,
                    index_credential: Some("fixture-index".into()),
                },
                Some(&key),
            )
            .await
            .unwrap();
        let id = store
            .select_source(
                &owner,
                connection,
                SelectSource {
                    external_id: collection.into(),
                    label: "Tasks".into(),
                    synchronized: true,
                },
            )
            .await
            .unwrap();
        Self {
            store,
            owner,
            key,
            id,
            remote,
            server,
        }
    }
    async fn due(&self) {
        sqlx::query("UPDATE knowledge_sync SET due_at=now() WHERE collection_id=$1")
            .bind(self.id)
            .execute(self.store.postgres())
            .await
            .unwrap();
    }
    async fn step(&self) -> SyncStatus {
        self.due().await;
        let reopened = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        assert!(poll(&reopened, &self.key).await.unwrap());
        reopened.sync_status(&self.owner, self.id).await.unwrap()
    }
}

async fn shifted_and_hidden(pool: sqlx::PgPool, repo: Repo) {
    let f = Fixture::new(pool, repo).await;
    let (_, _, collection, _, limit) = repo.spec();
    let count = (limit + 1) as i64;
    assert_eq!(f.step().await.pages, 1);
    let prior = f.step().await;
    assert_eq!((prior.state.as_str(), prior.indexed), ("current", count));
    assert_eq!(f.step().await.pages, 1);
    f.remote.lock().unwrap().omit = Some(1);
    let shifted = f.step().await;
    assert_eq!(
        (shifted.state.as_str(), shifted.indexed, shifted.removed),
        ("cursor_expired", count, 0)
    );
    assert_eq!(shifted.completed_at, prior.completed_at);
    f.remote.lock().unwrap().omit = Some(limit + 1);
    assert_eq!(f.step().await.pages, 1);
    for (problem, reason) in [
        ("hidden", "missing"),
        ("denied", "denied"),
        ("throttle", "throttled"),
    ] {
        f.remote.lock().unwrap().trouble = problem;
        let wait = f.step().await;
        assert_eq!(
            (
                wait.state.as_str(),
                wait.indexed,
                wait.removed,
                wait.pending_recheck
            ),
            (reason, count, 0, Some(1))
        );
        assert_eq!(wait.completed_at, prior.completed_at);
        if problem == "throttle" {
            assert!(wait.due_at > Utc::now() + chrono::Duration::seconds(150));
            let reopened = Store::from_pool(f.store.postgres().clone()).await.unwrap();
            assert!(!poll(&reopened, &f.key).await.unwrap());
        }
    }
    f.remote.lock().unwrap().trouble = "";
    assert_eq!(f.step().await.state, "cursor_expired");
    assert_eq!(f.remote.lock().unwrap().checks, [limit + 1; 4]);
    f.remote.lock().unwrap().omit = None;
    assert_eq!(f.step().await.pages, 1);
    f.due().await;
    let mut old = f.store.claim_scan().await.unwrap().unwrap();
    let page = old.checked_departure_page(&f.store, &f.key).await.unwrap();
    sqlx::query(
        "UPDATE knowledge_sync SET lease_until=now()-interval '1 second' WHERE collection_id=$1",
    )
    .bind(f.id)
    .execute(f.store.postgres())
    .await
    .unwrap();
    f.remote.lock().unwrap().edited = true;
    let done = f.step().await;
    assert_eq!(
        (done.state.as_str(), done.indexed, done.removed),
        ("current", count, 0)
    );
    let docs = page
        .items
        .into_iter()
        .map(|row| sync::normalize(row, collection).unwrap())
        .collect();
    assert!(f.store.finish_scan(&old, &f.key, docs, None).await.is_err());
    assert!(f.store.fail_scan(&old, "denied", None).await.is_err());
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM knowledge_revisions")
        .fetch_one(f.store.postgres())
        .await
        .unwrap();
    assert_eq!(versions, count + 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn github_preserves_a_displaced_issue_and_rejects_a_late_scan(pool: sqlx::PgPool) {
    shifted_and_hidden(pool, Repo::GitHub).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gitlab_rechecks_the_same_project_after_restart(pool: sqlx::PgPool) {
    shifted_and_hidden(pool, Repo::GitLab).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn bitbucket_rechecks_forked_prs_against_the_destination_after_restart(pool: sqlx::PgPool) {
    shifted_and_hidden(pool, Repo::Bitbucket).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gitlab_transfer_requires_both_global_and_project_local_identity(pool: sqlx::PgPool) {
    let f = Fixture::new(pool, Repo::GitLab).await;
    assert_eq!(f.step().await.pages, 1);
    let prior = f.step().await;
    assert_eq!(prior.indexed, 51);
    f.remote.lock().unwrap().omit = Some(51);
    assert_eq!(f.step().await.pages, 1);
    f.remote.lock().unwrap().trouble = "other_global";
    let masked = f.step().await;
    assert_eq!(
        (masked.state.as_str(), masked.indexed, masked.removed),
        ("denied", 51, 0)
    );
    assert_eq!(masked.completed_at, prior.completed_at);
    f.remote.lock().unwrap().trouble = "moved";
    let moved = f.step().await;
    assert_eq!(
        (moved.state.as_str(), moved.indexed, moved.removed),
        ("current", 50, 1)
    );
    assert_eq!(f.remote.lock().unwrap().checks, [51, 51]);
}
