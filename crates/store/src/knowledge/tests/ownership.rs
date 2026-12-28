use super::super::ownership::Request;
use super::*;
use serde_json::Value;

struct Fixture {
    store: Store,
    owner: Human,
    publisher: Human,
    reader: Human,
    collection: Uuid,
}

async fn person(store: &Store, admin: &Human, name: &str) -> Human {
    let id = store.add_employee(admin, name).await.unwrap().id;
    let token = store.employee_session(admin, id).await.unwrap();
    let employee = store.authenticate(&token).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='saml' WHERE session_id=$1")
        .bind(employee.session)
        .execute(store.postgres())
        .await
        .unwrap();
    employee
}

fn publisher(id: Uuid) -> CollectionGrant {
    CollectionGrant {
        can_publish: true,
        ..read(id)
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn published_handoff_never_moves_connected_access_even_with_legacy_publisher_flags(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool.clone()).await;
    let c = f.collection;
    let id = Uuid::new_v4();
    f.offer(id).await;
    let connection = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO connections(id,label,provider,endpoint)
        VALUES($1,'Tracker','github.issues','https://example.invalid')",
    )
    .bind(connection)
    .execute(&pool)
    .await
    .unwrap();
    for origin in ["live", "synchronized"] {
        sqlx::query("UPDATE knowledge_collections SET origin=$2,connection_id=$3,external_id='external' WHERE id=$1")
            .bind(c).bind(origin).bind(connection).execute(&pool).await.unwrap();
        assert!(f.store.collection_ownership(&f.owner, c).await.is_err());
        assert!(
            f.change(&f.publisher, Request::Accept { id, generation: 3 })
                .await
                .is_err()
        );
        assert!(
            f.change(&f.owner, f.proposal(Uuid::new_v4(), f.publisher.id).await)
                .await
                .is_err()
        );
        assert!(f.store.collection_grants(&f.owner, c).await.is_ok());
    }
}

impl Fixture {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let data = store.seed_fixture().await.unwrap();
        let owner = store.authenticate(&data.admin_token).await.unwrap();
        let publisher = person(&store, &owner, "New owner").await;
        let reader = person(&store, &owner, "Independent reader").await;
        let collection = store
            .create_collection(&owner, Uuid::new_v4(), "Manual")
            .await
            .unwrap();
        store
            .set_collection_grant(
                &owner,
                collection,
                1,
                publisher.id,
                Some(self::publisher(publisher.id)),
            )
            .await
            .unwrap();
        store
            .set_collection_grant(&owner, collection, 2, reader.id, Some(read(reader.id)))
            .await
            .unwrap();
        Self {
            store,
            owner,
            publisher,
            reader,
            collection,
        }
    }

    async fn proposal(&self, id: Uuid, recipient: Uuid) -> Request {
        let data = self
            .store
            .collection_directory(&self.owner, self.collection, None, None)
            .await
            .unwrap();
        let person = data["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["principal_id"] == json!(recipient))
            .unwrap();
        Request::Offer {
            id,
            generation: data["generation"].as_i64().unwrap(),
            recipient,
            selection: person["selection"].as_str().unwrap().into(),
        }
    }

    async fn change(&self, actor: &Human, req: Request) -> Result<Value, Error> {
        self.store
            .change_collection_ownership(actor, self.collection, req)
            .await
    }

    async fn offer(&self, id: Uuid) -> Value {
        self.change(&self.owner, self.proposal(id, self.publisher.id).await)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn two_acceptances_move_only_local_authority_once(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let s = &f.store;
    let c = f.collection;
    let original = s
        .publish_knowledge(&f.owner, c, 0, doc("KB-23", "v1", "Blue desk"))
        .await
        .unwrap();
    let key = s
        .create_publisher(&f.owner, c, "Intake", Utc::now() + Duration::days(1))
        .await
        .unwrap();
    let reader = s
        .search_knowledge(&f.reader, query("KB-23"))
        .await
        .unwrap()
        .remove(0);
    let old = s
        .search_knowledge(&f.owner, query("KB-23"))
        .await
        .unwrap()
        .remove(0);
    assert!(!s.independently_verified(&f.publisher).await.unwrap());
    let id = Uuid::new_v4();
    let first = f.offer(id).await;
    assert_eq!(first["state"], "pending");
    assert_eq!(first, f.offer(id).await);
    let expires: DateTime<Utc> = serde_json::from_value(first["expires_at"].clone()).unwrap();
    assert!(expires > Utc::now() && expires <= Utc::now() + Duration::minutes(15));
    let view = s.collection_ownership(&f.publisher, c).await.unwrap();
    assert_eq!(view["offer"]["owner"]["id"], json!(f.owner.id));
    assert_eq!(view["offer"]["recipient"]["name"], "New owner");
    let accept = || f.change(&f.publisher, Request::Accept { id, generation: 3 });
    let (one, two) = tokio::join!(accept(), accept());
    let receipt = one.unwrap();
    assert_eq!(receipt, two.unwrap());
    assert_eq!(receipt["state"], "accepted");
    assert_eq!(receipt["generation"], 4);
    assert_eq!(
        s.collection_ownership(&f.publisher, c).await.unwrap()["owned"],
        true
    );
    assert!(s.collection_grants(&f.owner, c).await.is_err());
    assert!(
        s.resolve_knowledge_hit(&f.owner, old.citation_id)
            .await
            .is_err()
    );
    assert!(
        s.publish_knowledge(&f.owner, c, 1, doc("KB-23", "v2", "Red desk"))
            .await
            .is_err()
    );
    assert!(
        s.ingest_knowledge(&key.secret, c, 1, doc("KB-23", "v2", "Red desk"))
            .await
            .is_err()
    );
    let kept = s
        .resolve_knowledge_hit(&f.reader, reader.citation_id)
        .await
        .unwrap();
    assert_eq!(
        (kept.object_id, kept.binding),
        (original.object_id, reader.binding)
    );
    assert!(
        !s.collection_grants(&f.publisher, c)
            .await
            .unwrap()
            .iter()
            .find(|p| p.principal_id == f.publisher.id)
            .unwrap()
            .can_delegate
    );
    assert!(!s.independently_verified(&f.publisher).await.unwrap());
    let events: Vec<Value> =
        sqlx::query_scalar("SELECT detail FROM history WHERE event='knowledge.ownership_changed'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| {
        !e.to_string()
            .contains(&f.owner.session.unwrap().to_string())
    }));
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(f.owner.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        s.collection_ownership(&f.publisher, c).await.unwrap()["owned"],
        true
    );
    s.publish_knowledge(&f.publisher, c, 1, doc("KB-23", "v2", "Green desk"))
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn offers_are_private_and_only_the_right_party_can_end_them(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let s = &f.store;
    let c = f.collection;
    let id = Uuid::new_v4();
    assert!(
        f.change(&f.owner, f.proposal(id, f.reader.id).await)
            .await
            .is_err()
    );
    assert!(
        f.change(&f.publisher, f.proposal(id, f.publisher.id).await)
            .await
            .is_err()
    );
    assert!(
        f.change(
            &Human::internal(f.owner.id),
            f.proposal(id, f.publisher.id).await
        )
        .await
        .is_err()
    );
    assert!(s.collection_ownership(&f.reader, c).await.is_err());
    s.set_collection_grant(&f.owner, c, 3, f.reader.id, Some(publisher(f.reader.id)))
        .await
        .unwrap();
    let id = Uuid::new_v4();
    f.offer(id).await;
    let temporary = s
        .authenticate(&s.employee_session(&f.owner, f.publisher.id).await.unwrap())
        .await
        .unwrap();
    let hidden = s.collection_ownership(&temporary, c).await.unwrap();
    assert_eq!(hidden["verified"], false);
    assert!(hidden["offer"].is_null());
    assert!(s.collection_ownership(&f.reader, c).await.unwrap()["offer"].is_null());
    for denied in [&f.owner, &f.reader, &temporary] {
        assert!(
            f.change(denied, Request::Accept { id, generation: 4 })
                .await
                .is_err()
        );
    }
    assert!(
        f.change(&f.publisher, Request::Cancel { id, generation: 4 })
            .await
            .is_err()
    );
    assert!(
        f.change(&f.owner, Request::Decline { id, generation: 4 })
            .await
            .is_err()
    );
    assert!(
        f.change(&f.owner, f.proposal(Uuid::new_v4(), f.reader.id).await)
            .await
            .is_err()
    );
    for _ in 0..2 {
        let receipt = f
            .change(&f.publisher, Request::Decline { id, generation: 4 })
            .await
            .unwrap();
        assert_eq!(receipt["state"], "declined");
    }
    assert!(
        f.change(&f.owner, f.proposal(id, f.publisher.id).await)
            .await
            .is_err()
    );
    let later = Uuid::new_v4();
    f.offer(later).await;
    assert!(
        f.change(&f.publisher, Request::Accept { id, generation: 4 })
            .await
            .is_err()
    );
    assert!(
        f.change(
            &f.publisher,
            Request::Accept {
                id: later,
                generation: 3
            }
        )
        .await
        .is_err()
    );
    for _ in 0..2 {
        let receipt = f
            .change(
                &f.owner,
                Request::Cancel {
                    id: later,
                    generation: 4,
                },
            )
            .await
            .unwrap();
        assert_eq!(receipt["state"], "canceled");
    }
    assert!(
        f.change(
            &f.publisher,
            Request::Accept {
                id: later,
                generation: 4
            }
        )
        .await
        .is_err()
    );
    assert_eq!(
        s.collection_ownership(&f.owner, c).await.unwrap()["generation"],
        4
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn profile_binding_expiry_and_grant_changes_require_a_fresh_offer(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let s = &f.store;
    let c = f.collection;
    for statement in [
        "UPDATE principals SET name='Updated recipient' WHERE id=$1",
        "UPDATE knowledge_members SET binding=gen_random_uuid() WHERE principal_id=$1",
        "UPDATE knowledge_ownership_offers SET expires_at=clock_timestamp() WHERE recipient_id=$1",
    ] {
        let id = Uuid::new_v4();
        f.offer(id).await;
        sqlx::query(statement)
            .bind(f.publisher.id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(s.collection_ownership(&f.publisher, c).await.unwrap()["offer"].is_null());
        assert!(matches!(
            f.change(&f.publisher, Request::Accept { id, generation: 3 })
                .await,
            Err(Error::Conflict(_))
        ));
    }
    let id = Uuid::new_v4();
    f.offer(id).await;
    let p = f.publisher.id;
    let mut grant = publisher(p);
    grant.expires_at = Some(Utc::now() + Duration::days(1));
    s.set_collection_grant(&f.owner, c, 3, p, Some(grant))
        .await
        .unwrap();
    assert!(s.collection_ownership(&f.publisher, c).await.is_err());
    assert!(
        f.change(&f.owner, f.proposal(Uuid::new_v4(), p).await)
            .await
            .is_err()
    );
    s.set_collection_grant(&f.owner, c, 4, p, Some(publisher(p)))
        .await
        .unwrap();
    assert!(
        f.change(&f.publisher, Request::Accept { id, generation: 3 })
            .await
            .is_err()
    );
    assert!(
        f.change(&f.publisher, Request::Accept { id, generation: 5 })
            .await
            .is_err()
    );
    assert!(f.change(&f.owner, f.proposal(id, p).await).await.is_err());
    let fresh = Uuid::new_v4();
    f.offer(fresh).await;
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(f.owner.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
        .bind(f.owner.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        f.change(
            &f.publisher,
            Request::Accept {
                id: fresh,
                generation: 5
            }
        )
        .await
        .is_err()
    );
    assert!(s.collection_grants(&f.publisher, c).await.is_err());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_administrator_cannot_offer_for_an_employee_or_revive_a_session(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let s = &f.store;
    let team = s.add_team(&f.owner, "Shared").await.unwrap().id;
    for who in [f.reader.id, f.publisher.id] {
        s.add_membership(&f.owner, who, team, "member")
            .await
            .unwrap();
    }
    let c = s
        .create_collection(&f.reader, Uuid::new_v4(), "Field logs")
        .await
        .unwrap();
    s.set_collection_grant(
        &f.reader,
        c,
        1,
        f.publisher.id,
        Some(publisher(f.publisher.id)),
    )
    .await
    .unwrap();
    let data = s
        .collection_directory(&f.reader, c, None, None)
        .await
        .unwrap();
    let selection = data["items"][0]["selection"].as_str().unwrap();
    let id = Uuid::new_v4();
    let req = || Request::Offer {
        id,
        generation: 2,
        recipient: f.publisher.id,
        selection: selection.to_owned(),
    };
    let temporary = s
        .authenticate(&s.employee_session(&f.owner, f.reader.id).await.unwrap())
        .await
        .unwrap();
    for wrong in [&f.owner, &temporary] {
        assert!(
            s.change_collection_ownership(wrong, c, req())
                .await
                .is_err()
        );
    }
    s.change_collection_ownership(&f.reader, c, req())
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1")
        .bind(f.reader.session)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE session_id=$1")
        .bind(temporary.session)
        .execute(&pool)
        .await
        .unwrap();
    assert!(s.collection_ownership(&temporary, c).await.unwrap()["offer"].is_null());
    assert!(
        s.change_collection_ownership(&temporary, c, req())
            .await
            .is_err()
    );
    assert!(
        s.change_collection_ownership(&f.publisher, c, Request::Accept { id, generation: 2 })
            .await
            .is_err()
    );
}
