use super::*;
use openemployee_store::local_access::GroupUpdate;

const PATH: &str = "/group-requests";
const SAVED: StatusCode = StatusCode::NO_CONTENT;
mod campaigns;
mod evidence;
mod role_grants;

struct Group {
    f: Fixture,
    id: Uuid,
    seat: Uuid,
    second: Uuid,
    peer: Human,
}

impl Group {
    async fn new(pool: PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let seed = store.seed_fixture().await.unwrap();
        let f = Fixture::start(pool, store, seed.admin_token).await;
        let peer = f
            .store
            .add_employee(&f.admin, "Other requester")
            .await
            .unwrap();
        let token = f.store.employee_session(&f.admin, peer.id).await.unwrap();
        let peer = f.store.authenticate(&token).await.unwrap();
        let g = Self {
            f,
            id: Uuid::new_v4(),
            seat: seed.seats[0],
            second: seed.seats[1],
            peer,
        };
        g.edit(0, false).await;
        g
    }
    fn update(&self, expected_revision: i64, conflict: bool) -> GroupUpdate {
        let mut members: std::collections::BTreeSet<_> =
            [self.f.employee.id(), self.peer.id()].into();
        if conflict {
            members.insert(self.f.reviewer);
        }
        GroupUpdate {
            label: "Intake".into(),
            expected_revision,
            enabled: true,
            members,
            requester_seats: [self.seat, self.second].into(),
        }
    }
    async fn edit(&self, revision: i64, conflict: bool) {
        self.f
            .store
            .set_local_group(&self.f.admin, self.id, self.update(revision, conflict))
            .await
            .unwrap();
    }
    async fn grant(&self, seat: Uuid) -> Value {
        let page = self.f.call(&self.f.token, "", None, StatusCode::OK).await;
        page["group_grants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["seat_id"] == json!(seat))
            .unwrap()
            .clone()
    }
    async fn request(&self, seat: Uuid) -> Value {
        let grant = self.grant(seat).await;
        json!({"group_id":self.id,"group_revision":grant["group_revision"],"seat_id":seat,
            "seat_revision":grant["seat_revision"],"roster":grant["roster"],"reviewer_id":self.f.reviewer,
            "purpose":"Review seasonal request access","reference":"PRIVATE-case","review_minutes":90})
    }
    async fn open(&self, seat: Uuid) -> String {
        self.f
            .call(
                &self.f.token,
                PATH,
                Some(self.request(seat).await),
                StatusCode::CREATED,
            )
            .await["id"]
            .as_str()
            .unwrap()
            .into()
    }
    async fn decide(&self, id: &str, decision: &str, status: StatusCode) {
        self.f
            .call(
                &self.f.reader,
                &format!("{PATH}/{id}/decision"),
                Some(json!({"decision":decision,"reference":"PRIVATE-vote"})),
                status,
            )
            .await;
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn removing_a_route_preserves_the_roster_other_routes_and_independent_access(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let f = &g.f;
    let prior = f
        .store
        .submit(&f.employee, g.seat, "Prior request", json!({}), "before")
        .await
        .unwrap();
    sqlx::query("INSERT INTO request_allowlist(seat_id,principal_id) VALUES($1,$2)")
        .bind(g.seat)
        .bind(g.peer.id())
        .execute(&pool)
        .await
        .unwrap();
    let request = g.request(g.seat).await;
    let id = g.open(g.seat).await;
    f.call(&f.token, PATH, Some(request.clone()), STALE).await;
    let mine = f.mine().await;
    assert_eq!(mine[0]["id"], id);
    assert_eq!(mine[0]["member_count"], 2);
    assert!(!mine.to_string().contains(&f.employee.id().to_string()));
    assert!(mine[0].get("roster").is_none() && mine[0].get("excluded_reviewers").is_none());
    let vote = Some(json!({"decision":"remove","reference":"PRIVATE-never"}));
    let path = format!("{PATH}/{id}/decision");
    f.call(&f.subject, &path, vote.clone(), MISSING).await;
    f.call(&f.token, &path, vote, StatusCode::FORBIDDEN).await;
    g.decide(&id, "remove", SAVED).await;
    g.decide(&id, "keep", STALE).await;
    assert!(matches!(
        f.store
            .submit(&f.employee, g.seat, "Not allowed", json!({}), "later")
            .await,
        Err(openemployee_store::Error::Denied)
    ));
    assert_eq!(
        f.store.detail(&f.employee, prior.id).await.unwrap().task.id,
        prior.id
    );
    f.store
        .submit(&f.employee, g.second, "Other route", json!({}), "other")
        .await
        .unwrap();
    f.store
        .submit(&g.peer, g.seat, "Direct grant", json!({}), "independent")
        .await
        .unwrap();
    assert!(f.allowed().await);
    let group = &f.store.local_access(&f.admin).await.unwrap()["groups"][0];
    assert_eq!(group["revision"], 2);
    assert_eq!(group["members"].as_array().unwrap().len(), 2);
    assert_eq!(group["requester_seats"], json!([g.second]));
    assert!(
        f.store
            .set_local_group(&f.admin, g.id, g.update(1, false))
            .await
            .is_err()
    );
    f.call(&f.token, PATH, Some(request), STALE).await;
    let results = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(results["items"][0]["evidence"], "PRIVATE-vote");
    assert_eq!(results["items"][0]["status"], "removed");
    assert_eq!(f.mine().await, json!([]));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn linked_members_and_reappointments_cannot_decide_their_own_group_route(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let f = &g.f;
    let first = g.open(g.seat).await;
    g.edit(1, true).await;
    assert_eq!(f.mine().await, json!([]));
    g.decide(&first, "remove", STALE).await;
    let conflict = g.request(g.seat).await;
    f.call(&f.token, PATH, Some(conflict), STALE).await;
    g.edit(2, false).await;
    g.decide(&first, "keep", STALE).await;
    let latest = g.open(g.seat).await;
    // A linked account of any member, including one other than the first,
    // cannot review the group's access. Re-registering a passkey is irrelevant.
    sqlx::query("INSERT INTO oe_oidc_bindings(issuer,client_id,subject,principal_id)
        VALUES('https://identity.test','v1','same-person',$1),('https://identity.test','v2','same-person',$2)")
        .bind(g.peer.id()).bind(f.reviewer).execute(&pool).await.unwrap();
    let grant = g.grant(g.seat).await;
    let excluded = grant["excluded_reviewers"].as_array().unwrap();
    assert!(excluded.contains(&json!(f.employee.id())) && excluded.contains(&json!(f.reviewer)));
    assert_eq!(f.mine().await, json!([]));
    g.decide(&latest, "remove", STALE).await;
    let denied = g.request(g.seat).await;
    f.call(&f.token, PATH, Some(denied), STALE).await;
    f.store
        .submit(&f.employee, g.seat, "Unchanged", json!({}), "unchanged")
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_group_review_rechecks_the_worker_appointment_passkey_epoch_and_term(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let f = &g.f;
    for change in ["seat", "member", "reviewer", "owner", "restore", "term"] {
        let id = g.open(g.seat).await;
        match change {
            "seat" => {
                f.store
                    .retire_workspace(&f.admin, g.seat, 30)
                    .await
                    .unwrap();
                f.store.restore_workspace(&f.admin, g.seat).await.unwrap();
            }
            "member" | "owner" => {
                sqlx::query(
                    "UPDATE principals SET identity_revision=gen_random_uuid() WHERE id=$1",
                )
                .bind(if change == "member" {
                    g.peer.id()
                } else {
                    f.admin.id()
                })
                .execute(&pool)
                .await
                .unwrap();
            }
            "reviewer" => {
                sqlx::query(
                    "UPDATE local_passkey_accounts SET revision=revision+1 WHERE principal_id=$1",
                )
                .bind(f.reviewer)
                .execute(&pool)
                .await
                .unwrap();
            }
            "restore" => {
                sqlx::query("UPDATE oe_audit_retention SET stream_epoch=gen_random_uuid()")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            _ => {
                let mut term = f.licenses.require().await.unwrap();
                term.revision += 1;
                let (issuer, _) = signer();
                f.licenses.import(&issue(&issuer, &term)).await.unwrap();
            }
        }
        assert_eq!(f.mine().await, json!([]), "{change}");
        g.decide(&id, "remove", STALE).await;
    }
    let fresh = g.open(g.seat).await;
    g.decide(&fresh, "keep", SAVED).await;
    assert_eq!(g.grant(g.seat).await["group_revision"], 1);
}
