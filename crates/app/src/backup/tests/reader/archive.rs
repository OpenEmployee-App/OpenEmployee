//! Exercise the real custom-format dump, verification, restore and key copy.
//! Run only on a disposable SQLx cluster with the matching PostgreSQL tools.
use super::*;
use sqlx::{
    Postgres,
    testing::{TestArgs, TestSupport},
};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture_url(database: &str) -> Url {
    assert!(database.starts_with("_sqlx_test_"));
    let mut url = Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(database);
    url
}

#[sqlx::test(migrator = "MIGRATOR")]
#[ignore = "requires disposable PostgreSQL, pg_dump and pg_restore"]
async fn reader_consents_do_not_cross_an_archive_restore(pool: sqlx::PgPool) {
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    new_private_dir(&root).unwrap();
    let scratch = Scratch(root);
    let original = scratch.0.join("original-key");
    let restored = scratch.0.join("restored-key");
    let archive = scratch.0.join("archive");
    new_file(&original)
        .unwrap()
        .write_all(Keyring::generate().as_ref())
        .unwrap();
    let key = Keyring::load(&original).unwrap();
    let target = Postgres::test_context(&TestArgs::new(concat!(module_path!(), "::destination")))
        .await
        .unwrap();
    let destination = fixture_url(&target.db_name);
    exercise_reader_restore(pool, key, async |pool, _key| {
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_ne!(database, target.db_name);
        backup(
            fixture_url(&database).as_str(),
            archive.clone(),
            None,
            Some(original),
        )
        .await
        .unwrap();
        restore(destination.as_str(), archive, None, Some(restored.clone()))
            .await
            .unwrap();
        let new_pool = target
            .pool_opts
            .connect_with(target.connect_opts)
            .await
            .unwrap();
        (new_pool, Keyring::load(&restored).unwrap())
    })
    .await;
    Postgres::cleanup_test(&target.db_name).await.unwrap();
}
