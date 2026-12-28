use crate::Store;
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::{sleep, timeout},
};

#[sqlx::test(migrations = false)]
#[ignore = "requires a disposable Postgres test cluster"]
async fn startup_waiting_on_restore_rechecks_before_any_migration(pool: PgPool) {
    let mut controller = pool.acquire().await.unwrap();
    sqlx::query("SELECT pg_advisory_lock(hashtextextended('openemployee:restore',0))")
        .execute(&mut *controller)
        .await
        .unwrap();
    let starting = tokio::spawn(Store::from_pool(pool.clone()));
    // Confirm that startup saw an empty database and reached the same lock.
    timeout(Duration::from_secs(10), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM pg_stat_activity
                 WHERE datname=current_database() AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *controller)
            .await
            .unwrap();
            if blocked {
                break;
            }
            assert!(!starting.is_finished());
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    sqlx::query("CREATE SCHEMA openemployee_restore_incomplete")
        .execute(&mut *controller)
        .await
        .unwrap();
    controller.close().await.unwrap();
    assert!(matches!(
        starting.await.unwrap(),
        Err(crate::Error::Conflict(_))
    ));
    assert!(matches!(
        Store::from_pool(pool.clone()).await,
        Err(crate::Error::Conflict(_))
    ));
    let untouched: bool =
        sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(untouched);
}

#[sqlx::test(migrations = false)]
#[ignore = "requires a disposable Postgres test cluster"]
async fn stale_idle_socket_is_replaced_before_sending_work(db: PgPool) {
    let origin = db.connect_options();
    #[cfg(unix)]
    if let Some(dir) = origin.get_socket().cloned().or_else(|| {
        origin
            .get_host()
            .starts_with('/')
            .then(|| origin.get_host().into())
    }) {
        use std::os::unix::fs::DirBuilderExt;
        use tokio::net::{UnixListener, UnixStream};

        // SQLx prefers an explicit socket over host/port. Keep local-only
        // database authentication behind a private socket on both sides.
        let scratch = std::env::temp_dir().join(format!("oe-{}", uuid::Uuid::new_v4().simple()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&scratch)
            .unwrap();
        let name = format!(".s.PGSQL.{}", origin.get_port());
        let relay = UnixListener::bind(scratch.join(&name)).unwrap();
        exercise((*origin).clone().socket(&scratch), async || {
            let (client, _) = relay.accept().await.unwrap();
            (client, UnixStream::connect(dir.join(&name)).await.unwrap())
        })
        .await;
        std::fs::remove_file(scratch.join(name)).unwrap();
        std::fs::remove_dir(scratch).unwrap();
        return;
    }
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let options = (*origin)
        .clone()
        .host("127.0.0.1")
        .port(relay.local_addr().unwrap().port());
    exercise(options, async || {
        let (client, _) = relay.accept().await.unwrap();
        (
            client,
            TcpStream::connect((origin.get_host(), origin.get_port()))
                .await
                .unwrap(),
        )
    })
    .await;
}

async fn exercise<S: AsyncRead + AsyncWrite + Unpin>(
    options: PgConnectOptions,
    connect: impl AsyncFn() -> (S, S),
) {
    let (stall, when_idle) = oneshot::channel();
    let (stalled, ready) = oneshot::channel();
    let server = async {
        let (mut initial, mut upstream) = connect().await;
        tokio::select! {
            _ = copy_bidirectional(&mut initial, &mut upstream) => panic!("lost initial connection"),
            _ = when_idle => (),
        }
        // Leave the original socket open and silent. Only fresh connections
        // can reach PostgreSQL, as during a stale network path after failover.
        stalled.send(()).unwrap();
        let (mut fresh, mut other) = connect().await;
        copy_bidirectional(&mut fresh, &mut other).await.unwrap();
    };
    timeout(Duration::from_secs(30), async {
        tokio::join!(server, check_replacement(options, stall, ready));
    })
    .await
    .expect("relay did not finish");
}

async fn check_replacement(
    options: PgConnectOptions,
    stall: oneshot::Sender<()>,
    ready: oneshot::Receiver<()>,
) {
    let pool = Store::pool_options().connect_with(options).await.unwrap();
    let first: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&pool)
        .await
        .unwrap();
    timeout(Duration::from_secs(5), async {
        while pool.num_idle() != 1 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    stall.send(()).unwrap();
    ready.await.unwrap();
    let row: (i32, i32) = timeout(
        Duration::from_secs(10),
        // The checkout deadline must not become a deadline on the query.
        sqlx::query_as("SELECT pg_backend_pid(), 42 FROM pg_sleep(2.2)").fetch_one(&pool),
    )
    .await
    .expect("did not replace the stale connection")
    .unwrap();
    assert_ne!(row.0, first);
    assert_eq!(row.1, 42);
    pool.close().await;
}
