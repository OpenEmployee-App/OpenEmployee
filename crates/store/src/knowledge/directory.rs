//! Collection membership is broader than a person's visible company directory.
use super::*;
use openemployee_domain::{canonical_json, sha256};
use serde_json::Value;

#[derive(FromRow, Serialize)]
struct Person {
    principal_id: Uuid,
    #[serde(skip)]
    identity_revision: Option<Uuid>,
    name: Option<String>,
    kind: Option<String>,
    context: Option<String>,
    member: bool,
    can_publish: bool,
    can_delegate: bool,
    expires_at: Option<DateTime<Utc>>,
}

impl Person {
    fn selection(&self, collection: Uuid, generation: i64) -> String {
        sha256(&canonical_json(&json!([
            "knowledge.selection.v2",
            collection,
            generation,
            self.identity_revision,
            self
        ])))
    }
}

async fn people(
    tx: &mut Tx<'_>,
    actor: &Human,
    collection: Uuid,
    query: Option<&str>,
    after: Option<Uuid>,
    selected: Option<Uuid>,
) -> Result<Vec<Person>, Error> {
    let admin = current_human(tx, actor).await? == "admin";
    Ok(sqlx::query_as(include_str!("directory.sql"))
        .bind(actor.id)
        .bind(admin)
        .bind(collection)
        .bind(query)
        .bind(after)
        .bind(selected)
        .fetch_all(&mut **tx)
        .await?)
}

pub(super) async fn verify(
    tx: &mut Tx<'_>,
    actor: &Human,
    collection: Uuid,
    generation: i64,
    selected: Uuid,
    expected: &str,
) -> Result<(), Error> {
    let person = people(tx, actor, collection, Some(""), None, Some(selected))
        .await?
        .pop();
    if !person.is_some_and(|p| p.name.is_some() && p.selection(collection, generation) == expected)
    {
        return Err(Error::Conflict(
            "directory entry changed; select the person again",
        ));
    }
    Ok(())
}

impl Store {
    /// An omitted query lists grants. A search shows only enabled profiles
    /// that are visible in the caller's directory. Both require ownership.
    pub async fn collection_directory(
        &self,
        actor: &Human,
        collection: Uuid,
        query: Option<&str>,
        after: Option<Uuid>,
    ) -> Result<Value, Error> {
        if query.is_some_and(|q| q.len() > 160 || q.chars().any(char::is_control)) {
            return Err(Error::Invalid("directory query"));
        }
        let (mut tx, _, generation) = membership_owner(
            self.pool.begin().await?,
            actor,
            collection,
            "knowledge.directory_inspection_denied",
        )
        .await?;
        log(
            &mut tx,
            actor.id,
            None,
            "knowledge.directory_inspected",
            json!({"collection":collection}),
        )
        .await?;
        let mut rows = people(
            &mut tx,
            actor,
            collection,
            query.map(str::trim),
            after,
            None,
        )
        .await?;
        let next = (rows.len() > 25).then(|| rows[24].principal_id);
        rows.truncate(25);
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let mut value = json!(row);
            if row.name.is_some() {
                value["selection"] = json!(row.selection(collection, generation));
            }
            items.push(value);
        }
        current_human(&mut tx, actor).await?;
        tx.commit().await?;
        Ok(json!({"generation":generation,"items":items,"next_after":next}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(id: Uuid) -> CollectionGrant {
        CollectionGrant {
            principal_id: id,
            can_publish: false,
            can_delegate: false,
            expires_at: None,
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn membership_decisions_do_not_need_an_enterprise_installation(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let owner = store.authenticate(&fixture.admin_token).await.unwrap();
        let collection = store
            .create_collection(&owner, Uuid::new_v4(), "Private handbook")
            .await
            .unwrap();
        let worker: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
            .bind(fixture.seats[0])
            .fetch_one(&pool)
            .await
            .unwrap();
        let prior: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
            .fetch_one(&pool)
            .await
            .unwrap();
        let mut elevated = reader(worker);
        elevated.can_delegate = true;
        assert!(matches!(
            store
                .set_collection_grant(&owner, collection, 1, worker, Some(elevated))
                .await,
            Err(Error::Denied)
        ));
        let revision = store
            .set_collection_grant(&owner, collection, 1, worker, Some(reader(worker)))
            .await
            .unwrap();
        assert_eq!(revision, 2);
        assert!(matches!(
            store
                .set_collection_grant(&owner, collection, 1, worker, None)
                .await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(
            store
                .collection_grants(&owner, collection)
                .await
                .unwrap()
                .len(),
            2
        );
        store
            .set_collection_grant(&owner, collection, revision, worker, None)
            .await
            .unwrap();
        let events: Vec<(String,Value)> = sqlx::query_as(
            "SELECT event,detail FROM history WHERE seq>$1 AND actor_id=$2 AND task_id IS NULL ORDER BY seq")
            .bind(prior).bind(owner.id()).fetch_all(&pool).await.unwrap();
        let pair = json!({"collection":collection,"principal":worker});
        assert_eq!(
            events,
            [
                ("knowledge.access_grant_denied".into(), json!({})),
                ("knowledge.access_granted".into(), pair.clone()),
                ("knowledge.access_revoke_stale".into(), json!({})),
                (
                    "knowledge.members_inspected".into(),
                    json!({"collection":collection})
                ),
                ("knowledge.access_revoked".into(), pair),
            ]
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn picker_uses_agent_identity_and_stops_when_a_profile_is_hidden(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let employee = store.add_employee(&admin, "Publisher").await.unwrap().id;
        let owner = store
            .authenticate(&store.employee_session(&admin, employee).await.unwrap())
            .await
            .unwrap();
        let id = store
            .create_collection(&owner, Uuid::new_v4(), "Records")
            .await
            .unwrap();
        let seat = fixture.seats[0];
        let worker: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        let directory = || store.collection_directory(&owner, id, Some(""), None);
        let page = directory().await.unwrap();
        let row = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["principal_id"] == json!(worker))
            .unwrap();
        assert_eq!(row["kind"], "agent");
        assert_ne!(worker, seat);
        let selection = row["selection"].as_str().unwrap();
        let mut elevated = reader(worker);
        elevated.can_publish = true;
        assert!(
            store
                .grant_from_directory(&owner, id, 1, elevated, selection)
                .await
                .is_err()
        );
        store
            .set_directory_visibility(&admin, seat, false)
            .await
            .unwrap();
        assert!(
            !directory()
                .await
                .unwrap()
                .to_string()
                .contains(&worker.to_string())
        );
        assert!(
            store
                .grant_from_directory(&owner, id, 1, reader(worker), selection)
                .await
                .is_err()
        );
        store
            .set_directory_visibility(&admin, seat, true)
            .await
            .unwrap();
        let latest = directory().await.unwrap();
        let choice = latest["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["principal_id"] == json!(worker))
            .unwrap();
        store
            .grant_from_directory(
                &owner,
                id,
                1,
                reader(worker),
                choice["selection"].as_str().unwrap(),
            )
            .await
            .unwrap();
        assert!(
            store
                .collection_grants(&owner, id)
                .await
                .unwrap()
                .iter()
                .any(|g| g.principal_id == worker && !g.can_publish && !g.can_delegate)
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn directory_checks_ownership_team_and_fresh_selection(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let actor = store.add_employee(&admin, "Planner").await.unwrap().id;
        let team = store.add_team(&admin, "Client services").await.unwrap().id;
        let alex = store.add_employee(&admin, "Alex Brown").await.unwrap().id;
        let hidden = store.add_employee(&admin, "Alex Brooks").await.unwrap().id;
        for who in [actor, alex] {
            store
                .add_membership(&admin, who, team, "member")
                .await
                .unwrap();
        }
        let owner = store
            .authenticate(&store.employee_session(&admin, actor).await.unwrap())
            .await
            .unwrap();
        let id = store
            .create_collection(&owner, Uuid::new_v4(), "Guide")
            .await
            .unwrap();
        assert!(
            store
                .collection_directory(&admin, id, Some("Alex"), None)
                .await
                .is_err()
        );
        let page = store
            .collection_directory(&owner, id, Some("ALEx"), None)
            .await
            .unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        let choice = &page["items"][0];
        assert_eq!(choice["principal_id"], json!(alex));
        assert_eq!(choice["context"], "Client services");
        let selection = choice["selection"].as_str().unwrap();
        for active in [false, true] {
            sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
                .bind(alex)
                .bind(active)
                .execute(&pool)
                .await
                .unwrap();
        }
        store
            .add_membership(&admin, alex, team, "member")
            .await
            .unwrap();
        assert!(matches!(
            store
                .grant_from_directory(&owner, id, 1, reader(alex), selection)
                .await,
            Err(Error::Conflict(_))
        ));
        let selected = store
            .collection_directory(&owner, id, Some("Alex"), None)
            .await
            .unwrap();
        assert!(!selected.to_string().contains("identity_revision"));
        let selection = selected["items"][0]["selection"].as_str().unwrap();
        assert!(
            store
                .grant_from_directory(&owner, id, 1, reader(hidden), selection)
                .await
                .is_err()
        );
        assert_eq!(
            store
                .grant_from_directory(&owner, id, 1, reader(alex), selection)
                .await
                .unwrap(),
            2
        );
        let open = store
            .collection_directory(&owner, id, None, None)
            .await
            .unwrap();
        let checked = open["items"][0]["selection"].as_str().unwrap();
        sqlx::query("DELETE FROM memberships WHERE principal_id=$1")
            .bind(alex)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            store
                .grant_from_directory(&owner, id, 2, reader(alex), checked)
                .await
                .is_err()
        );
        let withdrawn = store
            .collection_directory(&owner, id, None, None)
            .await
            .unwrap();
        assert_eq!(withdrawn["items"][0]["principal_id"], json!(alex));
        assert!(withdrawn["items"][0]["name"].is_null());
        assert!(!withdrawn.to_string().contains("Alex"));
        store
            .set_collection_grant(&owner, id, 2, alex, None)
            .await
            .unwrap();
        assert_eq!(
            store
                .collection_directory(&owner, id, None, None)
                .await
                .unwrap()["items"],
            json!([])
        );
    }
}
