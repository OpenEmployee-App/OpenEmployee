//! Explicit local permissions are intentionally independent of managed
//! directory membership, upstream access and employee delegation.
use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use std::collections::BTreeSet;
use uuid::Uuid;

mod departure;
mod explanation;
pub use departure::EmployeeDeparture;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    CreateEmployees,
    CreateTeams,
    PublishRoles,
    ViewUsage,
    ManageRates,
    ViewQueryAnalytics,
    ReadQueryHistory,
    ReadQueryContent,
    ExportQueries,
}

impl Permission {
    pub const ALL: [Self; 9] = [
        Self::CreateEmployees,
        Self::CreateTeams,
        Self::PublishRoles,
        Self::ViewUsage,
        Self::ManageRates,
        Self::ViewQueryAnalytics,
        Self::ReadQueryHistory,
        Self::ReadQueryContent,
        Self::ExportQueries,
    ];
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupUpdate {
    pub expected_revision: i64,
    pub label: String,
    pub enabled: bool,
    pub members: BTreeSet<Uuid>,
    pub requester_seats: BTreeSet<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleUpdate {
    pub expected_revision: i64,
    pub label: String,
    pub enabled: bool,
    pub people: BTreeSet<Uuid>,
    pub groups: BTreeSet<Uuid>,
    pub permissions: BTreeSet<Permission>,
    pub expires_at: Option<DateTime<Utc>>,
}

pub(crate) struct Access {
    pub(crate) admin: bool,
    pub(crate) allowed: BTreeSet<Permission>,
}

impl Access {
    pub(crate) fn permits(&self, p: Permission) -> bool {
        self.admin || self.allowed.contains(&p)
    }
}

pub(crate) async fn access(tx: &mut Tx<'_>, human: &Human) -> Result<Access, Error> {
    let admin = current_human(tx, human).await? == "admin";
    if admin {
        return Ok(Access {
            admin,
            allowed: Permission::ALL.into(),
        });
    }
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended('oe:local-access',0))")
        .execute(&mut **tx)
        .await?;
    let allowed: Json<BTreeSet<Permission>> = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(permission),'[]'::jsonb)
        FROM effective_local_permissions WHERE principal_id=$1",
    )
    .bind(human.id())
    .fetch_one(&mut **tx)
    .await?;
    Ok(Access {
        admin,
        allowed: allowed.0,
    })
}

pub(crate) async fn require(tx: &mut Tx<'_>, human: &Human, p: Permission) -> Result<(), Error> {
    if !access(tx, human).await?.permits(p) {
        return Err(Error::Denied);
    }
    Ok(())
}

async fn write_guard(
    tx: &mut Tx<'_>,
    human: &Human,
    id: Uuid,
    label: &str,
    expected: i64,
    employees: BTreeSet<Uuid>,
) -> Result<Vec<Uuid>, Error> {
    if current_human(tx, human).await? != "admin" {
        return Err(Error::Denied);
    }
    if id.is_nil()
        || label.trim() != label
        || label.is_empty()
        || label.len() > 160
        || label.chars().any(char::is_control)
        || !(0..i64::MAX).contains(&expected)
    {
        return Err(Error::Invalid("local access settings"));
    }
    // Departure holds the employee row before updating group and role
    // revisions. Take the same lock order before replacing a member list.
    let ids = employees.into_iter().collect::<Vec<_>>();
    let users:Vec<Uuid>=sqlx::query_scalar("SELECT id FROM principals WHERE id=ANY($1) AND kind='employee' AND enabled ORDER BY id FOR SHARE")
        .bind(&ids).fetch_all(&mut **tx).await?;
    if ids != users {
        return Err(Error::Invalid("enabled local employees"));
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:local-access',0))")
        .execute(&mut **tx)
        .await?;
    Ok(ids)
}

fn current(check: Option<i64>, expected: i64) -> Result<i64, Error> {
    if check.unwrap_or(0) != expected {
        return Err(Error::Conflict(
            "local access changed; refresh before saving",
        ));
    }
    Ok(expected + 1)
}

impl Store {
    /// A hint for the editor. Publication checks the grant again in its own transaction.
    pub async fn can_publish_roles(&self, human: &Human) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        let allowed = access(&mut tx, human)
            .await?
            .permits(Permission::PublishRoles);
        tx.commit().await?;
        Ok(allowed)
    }

    pub async fn local_access(&self, human: &Human) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let actor = access(&mut tx, human).await?;
        let manage_hooks = actor.admin || crate::hooks::owns_team(&mut tx, human).await?;
        let mut data =
            json!({"admin":actor.admin,"permissions":actor.allowed,"manage_hooks":manage_hooks});
        if actor.admin {
            let groups:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('id',g.id,'label',g.label,'enabled',g.enabled,
                'revision',g.revision,'members',ARRAY(SELECT principal_id FROM local_group_members WHERE group_id=g.id ORDER BY principal_id),
                'requester_seats',ARRAY(SELECT seat_id FROM local_group_requesters WHERE group_id=g.id ORDER BY seat_id))
                FROM local_groups g ORDER BY g.label,g.id").fetch_all(&mut *tx).await?;
            let roles:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('id',r.id,'label',r.label,'enabled',r.enabled,
                'revision',r.revision,'permissions',r.permissions,'expires_at',r.expires_at,
                'people',ARRAY(SELECT principal_id FROM local_role_people WHERE role_id=r.id ORDER BY principal_id),
                'groups',ARRAY(SELECT group_id FROM local_role_groups WHERE role_id=r.id ORDER BY group_id))
                FROM local_roles r ORDER BY r.label,r.id").fetch_all(&mut *tx).await?;
            let people: Vec<Value> = sqlx::query_scalar(
                "SELECT jsonb_build_object('id',p.id,'name',p.name,'enabled',p.enabled,
                    'local_revision',CASE WHEN p.enabled THEN a.revision END,'closed_at',a.closed_at)
                FROM principals p LEFT JOIN local_employee_accounts a ON a.principal_id=p.id
                WHERE p.kind='employee' ORDER BY p.name,p.id",
            )
            .fetch_all(&mut *tx)
            .await?;
            let seats:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('id',s.id,'name',s.name,'team',t.label,'team_id',t.id)
                FROM seats s JOIN teams t ON t.id=s.team_id JOIN principals p ON p.id=s.principal_id WHERE p.enabled ORDER BY t.label,s.name,s.id")
                .fetch_all(&mut *tx).await?;
            data["groups"] = json!(groups);
            data["roles"] = json!(roles);
            data["people"] = json!(people);
            data["seats"] = json!(seats);
            log(
                &mut tx,
                human.id(),
                None,
                "local_access.inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(data)
    }

    pub async fn set_local_group(
        &self,
        human: &Human,
        id: Uuid,
        input: GroupUpdate,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        let members = write_guard(
            &mut tx,
            human,
            id,
            &input.label,
            input.expected_revision,
            input.members,
        )
        .await?;
        let revision = current(
            sqlx::query_scalar("SELECT revision FROM local_groups WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?,
            input.expected_revision,
        )?;
        let seats = input.requester_seats.into_iter().collect::<Vec<_>>();
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM seats s JOIN principals p ON p.id=s.principal_id
            WHERE s.id=ANY($1) AND p.enabled",
        )
        .bind(&seats)
        .fetch_one(&mut *tx)
        .await?;
        if n != seats.len() as i64 {
            return Err(Error::Invalid("active requester seats"));
        }
        sqlx::query("INSERT INTO local_groups(id,label,enabled,revision,updated_by) VALUES($1,$2,$3,$4,$5)
            ON CONFLICT(id) DO UPDATE SET label=$2,enabled=$3,revision=$4,updated_by=$5,updated_at=clock_timestamp()")
            .bind(id).bind(input.label).bind(input.enabled).bind(revision).bind(human.id()).execute(&mut *tx).await?;
        // Only actual withdrawals should revisit intake. When disabling the
        // group, all previous members lose this route, even those retained
        // on its inactive roster. Their deferred checks run at commit.
        sqlx::query(
            "DELETE FROM local_group_members
            WHERE group_id=$1 AND (NOT $3 OR principal_id<>ALL($2))",
        )
        .bind(id)
        .bind(&members)
        .bind(input.enabled)
        .execute(&mut *tx)
        .await?;
        // Recreating an unchanged foreign key waits on a busy seat, which
        // would let a pending task decision delay a member's removal.
        sqlx::query("DELETE FROM local_group_requesters WHERE group_id=$1 AND seat_id<>ALL($2)")
            .bind(id)
            .bind(&seats)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO local_group_members SELECT $1,unnest($2::uuid[])
            ON CONFLICT (group_id,principal_id) DO NOTHING",
        )
        .bind(id)
        .bind(members)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO local_group_requesters SELECT $1,unnest($2::uuid[])
            ON CONFLICT (group_id,seat_id) DO NOTHING",
        )
        .bind(id)
        .bind(seats)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id(),
            None,
            "local_group.changed",
            json!({"id":id,"revision":revision,"enabled":input.enabled}),
        )
        .await?;
        tx.commit().await?;
        Ok(revision)
    }

    pub async fn set_local_role(
        &self,
        human: &Human,
        id: Uuid,
        input: RoleUpdate,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        let people = write_guard(
            &mut tx,
            human,
            id,
            &input.label,
            input.expected_revision,
            input.people,
        )
        .await?;
        let revision = current(
            sqlx::query_scalar("SELECT revision FROM local_roles WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?,
            input.expected_revision,
        )?;
        if input.enabled
            && (input.permissions.is_empty() || input.expires_at.is_some_and(|at| at <= Utc::now()))
        {
            return Err(Error::Invalid("role permissions or expiry"));
        }
        let groups = input.groups.into_iter().collect::<Vec<_>>();
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM local_groups WHERE id=ANY($1)")
            .bind(&groups)
            .fetch_one(&mut *tx)
            .await?;
        if n != groups.len() as i64 {
            return Err(Error::Invalid("local role group"));
        }
        sqlx::query("INSERT INTO local_roles(id,label,enabled,revision,updated_by,permissions,expires_at)
            VALUES($1,$2,$3,$4,$5,ARRAY(SELECT jsonb_array_elements_text($6::jsonb)),$7)
            ON CONFLICT(id) DO UPDATE SET label=$2,enabled=$3,revision=$4,updated_by=$5,updated_at=clock_timestamp(),
            permissions=excluded.permissions,expires_at=excluded.expires_at")
            .bind(id).bind(input.label).bind(input.enabled).bind(revision).bind(human.id())
            .bind(Json(input.permissions)).bind(input.expires_at).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM local_role_people WHERE role_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM local_role_groups WHERE role_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO local_role_people SELECT $1,unnest($2::uuid[])")
            .bind(id)
            .bind(people)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO local_role_groups SELECT $1,unnest($2::uuid[])")
            .bind(id)
            .bind(groups)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id(),
            None,
            "local_role.changed",
            json!({"id":id,"revision":revision,"enabled":input.enabled}),
        )
        .await?;
        tx.commit().await?;
        Ok(revision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn a_busy_seat_does_not_delay_a_group_departure(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        let other = fixture.seats[1];
        let old = store.add_employee(&admin, "Leaving").await.unwrap().id;
        let keep = store.add_employee(&admin, "Retained").await.unwrap().id;
        let new = store.add_employee(&admin, "Joining").await.unwrap().id;
        let group = Uuid::new_v4();
        let roster = |expected_revision, members, requester_seats| GroupUpdate {
            label: "Operations".into(),
            expected_revision,
            enabled: true,
            members,
            requester_seats,
        };
        store
            .set_local_group(
                &admin,
                group,
                roster(0, [old, keep].into(), [seat, other].into()),
            )
            .await
            .unwrap();

        let mut busy = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
            .bind(seat)
            .fetch_one(&mut *busy)
            .await
            .unwrap();
        let edited = roster(1, [keep, new].into(), [seat].into());
        let revision = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            store.set_local_group(&admin, group, edited),
        )
        .await
        .expect("a routine membership change waited for an unrelated seat review")
        .unwrap();
        assert_eq!(revision, 2);
        let rights: (bool, bool, bool, bool) = sqlx::query_as(
            "SELECT seat_request_granted($1,$2), seat_request_granted($1,$3),
                    seat_request_granted($1,$4), seat_request_granted($5,$3)",
        )
        .bind(seat)
        .bind(old)
        .bind(keep)
        .bind(new)
        .bind(other)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(rights, (false, true, true, false));
        busy.rollback().await.unwrap();
        assert!(matches!(
            store
                .set_local_group(&admin, group, roster(1, [old].into(), [other].into()))
                .await,
            Err(Error::Conflict(_))
        ));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn groups_grant_only_declared_actions_and_requests_and_revoke_on_change(
        pool: sqlx::PgPool,
    ) {
        let store = Store::from_pool(pool).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        let employee = store.add_employee(&admin, "Operator").await.unwrap().id;
        let user = store
            .authenticate(&store.employee_session(&admin, employee).await.unwrap())
            .await
            .unwrap();
        let id = Uuid::new_v4();
        let group = |expected_revision, enabled| GroupUpdate {
            label: "Finance helpers".into(),
            expected_revision,
            enabled,
            members: [employee].into(),
            requester_seats: [seat].into(),
        };
        let role = Uuid::new_v4();
        let grant = |revision| RoleUpdate {
            expected_revision: revision,
            label: "Usage analyst".into(),
            enabled: true,
            permissions: [Permission::ViewUsage, Permission::CreateTeams].into(),
            people: Default::default(),
            groups: [id].into(),
            expires_at: None,
        };
        assert!(matches!(
            store.add_team(&user, "Private").await,
            Err(Error::Denied)
        ));
        assert!(
            store
                .set_local_group(&user, id, group(0, true))
                .await
                .is_err()
        );
        assert!(
            store
                .submit(&user, seat, "Try", json!({}), "before")
                .await
                .is_err()
        );
        store
            .set_local_group(&admin, id, group(0, true))
            .await
            .unwrap();
        store.set_local_role(&admin, role, grant(0)).await.unwrap();
        let assigned = store
            .submit(&user, seat, "Try", json!({}), "after")
            .await
            .unwrap();
        assert!(
            store
                .detail(&user, assigned.id)
                .await
                .unwrap()
                .review
                .is_none()
        );
        assert!(
            store
                .submit(&user, fixture.seats[1], "Other seat", json!({}), "other")
                .await
                .is_err()
        );
        assert!(store.usage_report(&user, Default::default()).await.is_ok());
        store.add_team(&user, "New team").await.unwrap();
        assert!(store.teams(&user).await.unwrap().is_empty());
        assert!(
            store
                .local_access(&user)
                .await
                .unwrap()
                .get("people")
                .is_none()
        );
        assert!(matches!(
            store.set_local_role(&user, role, grant(1)).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store.add_employee(&user, "Not permitted").await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store.employee_session(&user, employee).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store.company_budget(&user, 1000).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store.set_local_group(&admin, id, group(0, false)).await,
            Err(Error::Conflict(_))
        ));
        store
            .set_local_group(&admin, id, group(1, false))
            .await
            .unwrap();
        assert!(
            store
                .submit(&user, seat, "Another", json!({}), "revoked")
                .await
                .is_err()
        );
        assert!(matches!(
            store.usage_report(&user, Default::default()).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store.add_team(&user, "Prohibited").await,
            Err(Error::Denied)
        ));
        let mut direct = grant(1);
        direct.people.insert(employee);
        store.set_local_role(&admin, role, direct).await.unwrap();
        assert!(store.usage_report(&user, Default::default()).await.is_ok());
        sqlx::query("UPDATE local_roles SET expires_at=clock_timestamp() WHERE id=$1")
            .bind(role)
            .execute(store.postgres())
            .await
            .unwrap();
        assert!(matches!(
            store.usage_report(&user, Default::default()).await,
            Err(Error::Denied)
        ));
        assert!(
            store.local_access(&admin).await.unwrap()["roles"]
                .as_array()
                .unwrap()
                .len()
                == 1
        );
    }
}
