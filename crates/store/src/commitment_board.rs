//! Paginated commitments plus the earliest open deadlines, independent of
//! which page or status the operator is inspecting.
use crate::{
    CommitmentView, Error, Human, Store,
    work::{current_human, log},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitmentBoardQuery {
    pub q: Option<String>,
    pub seat: Option<Uuid>,
    pub task: Option<Uuid>,
    #[serde(default)]
    pub filter: CommitmentBoardFilter,
    pub after: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitmentBoardFilter {
    #[default]
    All,
    Open,
    Late,
    Ended,
}

#[derive(Debug, Serialize, FromRow, PartialEq, Eq)]
pub struct CommitmentBoardCounts {
    pub all: i64,
    pub open: i64,
    pub late: i64,
    pub ended: i64,
}

#[derive(Debug, Serialize)]
pub struct CommitmentBoard {
    pub items: Vec<CommitmentView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub round_links: Vec<crate::rounds::RoundLink>,
    pub next_after: Option<String>,
    pub counts: CommitmentBoardCounts,
    pub upcoming: Vec<CommitmentView>,
    pub as_of: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct CommitmentTasks {
    pub commitment_id: Uuid,
    pub revision: i64,
    pub items: Vec<crate::TaskView>,
    pub next_after: Option<Uuid>,
}

#[derive(FromRow)]
struct Page {
    #[sqlx(flatten)]
    counts: CommitmentBoardCounts,
    items: Json<Vec<CommitmentView>>,
    upcoming: Json<Vec<CommitmentView>>,
    as_of: DateTime<Utc>,
}

// A cursor only describes the observed boundary. Preserve Postgres precision
// without looking up the referenced commitment after access or due dates change.
fn cursor(item: &CommitmentView) -> String {
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&item.due_at.timestamp_micros().to_be_bytes());
    bytes[8..].copy_from_slice(item.id.as_bytes());
    hex::encode(bytes)
}

fn boundary(value: &str) -> Result<(DateTime<Utc>, Uuid), Error> {
    let invalid = || Error::Invalid("commitment board cursor");
    let mut bytes = [0; 24];
    hex::decode_to_slice(value, &mut bytes).map_err(|_| invalid())?;
    let micros = i64::from_be_bytes(bytes[..8].try_into().map_err(|_| invalid())?);
    let due = DateTime::from_timestamp_micros(micros).ok_or_else(invalid)?;
    let id = Uuid::from_slice(&bytes[8..]).map_err(|_| invalid())?;
    Ok((due, id))
}

impl Store {
    /// Return only associations the caller could also see from the task drawer.
    /// Neither being a requester nor owning the promise grants task review.
    pub async fn commitment_tasks(
        &self,
        human: &Human,
        id: Uuid,
        revision: i64,
        after: Option<Uuid>,
    ) -> Result<CommitmentTasks, Error> {
        const LIMIT: usize = 5;
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        let actual = sqlx::query_scalar::<_, i64>(
            "SELECT c.revision FROM commitments c JOIN seats s ON s.id=c.seat_id
             WHERE c.id=$1 AND ($2 OR EXISTS (
                SELECT FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=$3))",
        )
        .bind(id)
        .bind(admin)
        .bind(human.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if actual != revision {
            return Err(Error::Conflict(
                "This commitment changed. Refresh the list.",
            ));
        }
        let mut items = Vec::new();
        let mut boundary = after;
        // Scan past withheld rows but never return their count or use one as
        // a client cursor. Only an additional visible task proves another page.
        while items.len() <= LIMIT {
            let batch = sqlx::query_as::<_, crate::TaskView>(
                "SELECT t.id,t.seat_id,t.title,t.state,t.revision,t.created_at,t.updated_at
                 FROM commitment_tasks ct JOIN tasks t ON t.id=ct.task_id
                 JOIN seats s ON s.id=t.seat_id
                 WHERE ct.commitment_id=$1 AND ($2::uuid IS NULL OR t.id>$2)
                   AND ($3 OR EXISTS (SELECT FROM memberships m WHERE m.team_id=s.team_id
                     AND m.principal_id=$4 AND m.role IN ('owner','reviewer')))
                 ORDER BY t.id LIMIT $5",
            )
            .bind(id)
            .bind(boundary)
            .bind(admin)
            .bind(human.id)
            .bind((LIMIT + 1) as i64)
            .fetch_all(&mut *tx)
            .await?;
            let last = batch.len() <= LIMIT;
            for task in batch {
                boundary = Some(task.id);
                if crate::work::recovery_sources_readable(&mut tx, task.id, task.seat_id, human.id)
                    .await?
                {
                    items.push(task);
                    if items.len() > LIMIT {
                        break;
                    }
                }
            }
            if last {
                break;
            }
        }
        let next_after = if items.len() > LIMIT {
            items.truncate(LIMIT);
            items.last().map(|task| task.id)
        } else {
            None
        };
        if admin {
            log(
                &mut tx,
                human.id,
                None,
                "admin.commitments_inspected",
                json!({"ids":[id],"task_ids":items.iter().map(|t| t.id).collect::<Vec<_>>()}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(CommitmentTasks {
            commitment_id: id,
            revision,
            items,
            next_after,
        })
    }

    pub async fn commitment_board(
        &self,
        human: &Human,
        query: CommitmentBoardQuery,
    ) -> Result<CommitmentBoard, Error> {
        let limit = query.limit.unwrap_or(25).clamp(1, 100) as usize;
        let after = query.after.as_deref().map(boundary).transpose()?;
        let q = query.q.unwrap_or_default();
        if q.len() > 512 || q.contains('\0') {
            return Err(Error::Invalid("commitment board search"));
        }
        let filter = match query.filter {
            CommitmentBoardFilter::All => "all",
            CommitmentBoardFilter::Open => "open",
            CommitmentBoardFilter::Late => "late",
            CommitmentBoardFilter::Ended => "ended",
        };
        let mut tx = self.pool.begin().await?;
        if query.task.is_some() {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .execute(&mut *tx)
                .await?;
        }
        let admin = current_human(&mut tx, human).await? == "admin";
        if let Some(task) = query.task {
            // The association itself is private. Being able to see either
            // the task status or a promise in isolation is not enough.
            let (seat, team): (Uuid, Uuid) = sqlx::query_as(
                "SELECT t.seat_id,s.team_id FROM tasks t JOIN seats s ON s.id=t.seat_id
                 WHERE t.id=$1",
            )
            .bind(task)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
            if !crate::work::can_review(&mut tx, human.id, team).await?
                || !crate::task_evidence::readable(&mut tx, task, human.id).await?
                || !crate::live::reply_access(&mut tx, task, seat, true).await?
            {
                return Err(Error::NotFound);
            }
        }
        // The promise belongs to its seat's team, even after a linked task
        // changes hands. One snapshot covers the list, all counts and the
        // independent due-soon preview. Fetch full outcomes only for those rows.
        let Page {
            counts,
            items: Json(mut items),
            upcoming: Json(upcoming),
            as_of,
        } = sqlx::query_as(
            r#"WITH visible AS MATERIALIZED (
                SELECT c.id, c.due_at, c.state IN ('planned','communicated') AS is_open
                FROM commitments c JOIN seats s ON s.id=c.seat_id
                WHERE ($2::boolean OR EXISTS (
                    SELECT 1 FROM memberships m WHERE m.principal_id=$1 AND m.team_id=s.team_id))
                  AND ($3::uuid IS NULL OR c.seat_id=$3)
                  AND ($4='' OR strpos(lower(c.outcome),lower($4))>0)
                  AND ($9::uuid IS NULL OR EXISTS (
                    SELECT 1 FROM commitment_tasks ct WHERE ct.task_id=$9 AND ct.commitment_id=c.id))
            ), page AS (
                SELECT id FROM visible
                WHERE CASE $5::text WHEN 'open' THEN is_open
                        WHEN 'late' THEN is_open AND due_at<statement_timestamp()
                        WHEN 'ended' THEN NOT is_open ELSE true END
                  AND ($6::timestamptz IS NULL OR (due_at,id)>($6,$7::uuid))
                ORDER BY due_at,id LIMIT $8
            ), upcoming AS (
                SELECT id FROM visible WHERE is_open ORDER BY due_at,id LIMIT 3
            ), details AS (
                SELECT c.id,c.seat_id,c.outcome,c.due_at,c.state,c.revision
                FROM commitments c JOIN (SELECT id FROM page UNION SELECT id FROM upcoming) ids USING(id)
            )
            SELECT statement_timestamp() AS as_of,
                count(*) AS "all", count(*) FILTER (WHERE is_open) AS open,
                count(*) FILTER (WHERE is_open AND due_at<statement_timestamp()) AS late,
                count(*) FILTER (WHERE NOT is_open) AS ended,
                (SELECT coalesce(jsonb_agg(d ORDER BY d.due_at,d.id),'[]')
                 FROM page JOIN details d USING(id)) AS items,
                (SELECT coalesce(jsonb_agg(d ORDER BY d.due_at,d.id),'[]')
                 FROM upcoming JOIN details d USING(id)) AS upcoming
            FROM visible"#,
        )
        .bind(human.id)
        .bind(admin)
        .bind(query.seat)
        .bind(q)
        .bind(filter)
        .bind(after.map(|v| v.0))
        .bind(after.map(|v| v.1))
        .bind(limit as i64 + 1)
        .bind(query.task)
        .fetch_one(&mut *tx)
        .await?;
        let next_after = if items.len() > limit {
            items.truncate(limit);
            items.last().map(cursor)
        } else {
            None
        };
        let round_links = if let Some(task) = query.task
            && human.session.is_some()
            && !items.is_empty()
        {
            crate::rounds::commitment_links(&mut tx, human, task, &items).await?
        } else {
            Vec::new()
        };
        if admin {
            let mut ids = items.iter().map(|item| item.id).collect::<Vec<_>>();
            for item in &upcoming {
                if !ids.contains(&item.id) {
                    ids.push(item.id);
                }
            }
            let mut inspection = json!({"ids":ids});
            if !round_links.is_empty() {
                inspection["round_ids"] =
                    json!(round_links.iter().map(|r| r.round_id).collect::<Vec<_>>());
            }
            if let Some(task) = query.task {
                inspection["task_id"] = json!(task);
            }
            log(
                &mut tx,
                human.id,
                None,
                "admin.commitments_inspected",
                inspection,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(CommitmentBoard {
            items,
            round_links,
            next_after,
            counts,
            upcoming,
            as_of,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CommitmentBoardFilter::{Ended, Late, Open};
    use sqlx::PgPool;

    fn ids(rows: &[CommitmentView]) -> Vec<u128> {
        rows.iter().map(|r| r.id.as_u128()).collect()
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn old_history_cannot_bury_open_work_and_tied_deadlines_page_exactly(pool: PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        sqlx::query(
            "INSERT INTO commitments(id,seat_id,created_by,outcome,due_at,state)
             SELECT lpad(to_hex(n),32,'0')::uuid, $1, $2, 'Commitment '||n,
                 statement_timestamp() + CASE
                    WHEN n<=100 THEN interval '-2 days'
                    WHEN n=101 THEN interval '-1 day 1 microsecond'
                    WHEN n<=103 THEN interval '-1 day'
                    ELSE interval '1 day' END,
                 CASE WHEN n=100 THEN 'withdrawn' WHEN n<100 THEN 'fulfilled'
                    WHEN n=101 THEN 'communicated' ELSE 'planned' END
             FROM generate_series(1,105) n",
        )
        .bind(fixture.seats[0])
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
        let legacy = store.commitments(&admin).await.unwrap();
        assert_eq!(legacy.len(), 100);
        assert_eq!(legacy.last().unwrap().state, "withdrawn");
        let page = store
            .commitment_board(
                &admin,
                CommitmentBoardQuery {
                    filter: Ended,
                    limit: Some(2),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(ids(&page.items), [1, 2]);
        assert_eq!(ids(&page.upcoming), [102, 103, 101]);
        assert_eq!(
            page.counts,
            CommitmentBoardCounts {
                all: 105,
                open: 5,
                late: 3,
                ended: 100
            }
        );
        let audit: serde_json::Value = sqlx::query_scalar(
            "SELECT detail FROM history WHERE actor_id=$1 AND event='admin.commitments_inspected'
             ORDER BY seq DESC LIMIT 1",
        )
        .bind(admin.id())
        .fetch_one(&pool)
        .await
        .unwrap();
        // Include the independent preview, not the unreturned lookahead row.
        let expected = [1, 2, 102, 103, 101].map(Uuid::from_u128);
        assert_eq!(audit, json!({"ids":expected}));
        let first = store
            .commitment_board(
                &admin,
                CommitmentBoardQuery {
                    filter: Open,
                    limit: Some(1),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(ids(&first.items), [102]);
        let cursor = first.next_after.unwrap();
        assert_eq!(cursor.len(), 48);
        // Moving the boundary row must not move the cursor past its tied peer.
        sqlx::query("UPDATE commitments SET due_at=statement_timestamp()+interval '2 days',state='fulfilled' WHERE id=$1")
            .bind(first.items[0].id)
            .execute(&pool)
            .await
            .unwrap();
        let rest = store
            .commitment_board(
                &admin,
                CommitmentBoardQuery {
                    filter: Open,
                    limit: Some(4),
                    after: Some(cursor),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(ids(&rest.items), [103, 101, 104, 105]);
        assert!(rest.next_after.is_none());
        assert_eq!(rest.counts.late, 2);
        assert_eq!(ids(&rest.upcoming), [103, 101, 104]);
        let late = store
            .commitment_board(
                &admin,
                CommitmentBoardQuery {
                    filter: Late,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(ids(&late.items), [103, 101]);
        assert!(late.items.iter().all(|c| c.due_at < late.as_of));
        assert_eq!(late.counts, rest.counts);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn linked_work_pages_recheck_both_teams_without_counting_hidden_tasks(pool: PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let person = store
            .add_employee(&admin, "Billing owner")
            .await
            .unwrap()
            .id;
        let owner = store
            .authenticate(&store.employee_session(&admin, person).await.unwrap())
            .await
            .unwrap();
        let first = fixture.seats[0];
        let second = fixture.seats[1];
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(first)
            .fetch_one(&pool)
            .await
            .unwrap();
        store
            .add_membership(&admin, person, team, "owner")
            .await
            .unwrap();
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO commitments(id,seat_id,created_by,outcome,due_at)
            VALUES($1,$2,$3,'Deliver the report',now())",
        )
        .bind(id)
        .bind(first)
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "WITH added AS (
                INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
                SELECT lpad(to_hex(n),32,'0')::uuid, CASE WHEN n IN (3,8,9) THEN $3 ELSE $2 END,
                       $4,'Follow-up '||n,'{}',CASE WHEN n=1 THEN 'closed' ELSE 'waiting' END
                FROM generate_series(1,9) n RETURNING id)
             INSERT INTO commitment_tasks SELECT $1,id FROM added",
        )
        .bind(id)
        .bind(first)
        .bind(second)
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
        let first_page = store.commitment_tasks(&owner, id, 1, None).await.unwrap();
        let task_ids = |page: &CommitmentTasks| {
            page.items
                .iter()
                .map(|t| t.id.as_u128())
                .collect::<Vec<_>>()
        };
        assert_eq!(task_ids(&first_page), [1, 2, 4, 5, 6]);
        assert_eq!(first_page.items[0].state, "closed");
        let after = first_page.next_after;
        assert_eq!(after, Some(Uuid::from_u128(6)));
        let last = store.commitment_tasks(&owner, id, 1, after).await.unwrap();
        assert_eq!(task_ids(&last), [7]);
        assert_eq!(last.next_after, None);
        sqlx::query("UPDATE tasks SET seat_id=$1 WHERE id=$2")
            .bind(second)
            .bind(Uuid::from_u128(7))
            .execute(&pool)
            .await
            .unwrap();
        let moved = store.commitment_tasks(&owner, id, 1, None).await.unwrap();
        assert_eq!(moved.next_after, None);
        assert!(
            store
                .commitment_tasks(&owner, id, 1, after)
                .await
                .unwrap()
                .items
                .is_empty()
        );
        assert_eq!(
            store
                .commitment_board(&owner, Default::default())
                .await
                .unwrap()
                .counts
                .open,
            1
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn membership_rechecked_for_rows_preview_and_counts_even_with_a_cursor(pool: PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let person = store.add_employee(&admin, "Team member").await.unwrap().id;
        let member = store
            .authenticate(&store.employee_session(&admin, person).await.unwrap())
            .await
            .unwrap();
        let [seat, private, ..] = fixture.seats[..] else {
            unreachable!()
        };
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        store
            .add_membership(&admin, person, team, "member")
            .await
            .unwrap();
        // Even a requester on a linked private task cannot read its team's
        // commitments by following the task or guessing the seat ID.
        let task = Uuid::new_v4();
        sqlx::query("INSERT INTO tasks(id,seat_id,requester_id,title,input,state) VALUES($1,$2,$3,'Follow up','{}','queued')")
            .bind(task).bind(private).bind(person).execute(&pool).await.unwrap();
        for (id, owner, outcome, state) in [
            (1, private, "Fee_50% private", "planned"),
            (2, seat, "Fee_50% north", "fulfilled"),
            (3, seat, "Fee_50% south", "communicated"),
            (4, seat, "FeeA50x west", "planned"),
        ] {
            sqlx::query(
                "INSERT INTO commitments(id,seat_id,created_by,outcome,due_at,state)
                 VALUES ($1,$2,$3,$4,timestamptz '2020-01-01 00:00Z',$5)",
            )
            .bind(Uuid::from_u128(id))
            .bind(owner)
            .bind(admin.id())
            .bind(outcome)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query("INSERT INTO commitment_tasks VALUES ($1,$2)")
            .bind(Uuid::from_u128(1))
            .bind(task)
            .execute(&pool)
            .await
            .unwrap();
        let search = || CommitmentBoardQuery {
            q: Some("fEE_50%".into()),
            limit: Some(1),
            ..Default::default()
        };
        let linked = |task| CommitmentBoardQuery {
            task: Some(task),
            ..Default::default()
        };
        // A direct requester can see the task, but not its private promises.
        assert!(matches!(
            store.commitment_board(&member, linked(task)).await,
            Err(Error::NotFound)
        ));
        let helper = Uuid::new_v4();
        sqlx::query("INSERT INTO tasks(id,seat_id,requester_id,title,input,state) VALUES($1,$2,$3,'Review','{}','queued')")
            .bind(helper).bind(seat).bind(person).execute(&pool).await.unwrap();
        for id in [1, 3] {
            sqlx::query("INSERT INTO commitment_tasks VALUES ($1,$2)")
                .bind(Uuid::from_u128(id))
                .bind(helper)
                .execute(&pool)
                .await
                .unwrap();
        }
        store
            .add_membership(&admin, person, team, "reviewer")
            .await
            .unwrap();
        let view = store
            .commitment_board(&member, linked(helper))
            .await
            .unwrap();
        assert_eq!(ids(&view.items), [3]);
        assert_eq!(ids(&view.upcoming), [3]);
        assert_eq!(view.counts.all, 1);
        assert_eq!(view.counts.late, 1);
        // The reverse view needs both sides independently. A visible task is
        // not a grant on the promise, or vice versa.
        let promise = Uuid::from_u128(3);
        assert!(matches!(
            store
                .commitment_tasks(&member, Uuid::from_u128(1), 1, None)
                .await,
            Err(Error::NotFound)
        ));
        assert!(matches!(
            store.commitment_tasks(&member, promise, 2, None).await,
            Err(Error::Conflict(_))
        ));
        sqlx::query("INSERT INTO commitment_tasks VALUES ($1,$2)")
            .bind(promise)
            .bind(task)
            .execute(&pool)
            .await
            .unwrap();
        let reverse = store
            .commitment_tasks(&member, promise, 1, None)
            .await
            .unwrap();
        assert_eq!(reverse.items.len(), 1);
        assert_eq!(reverse.items[0].id, helper);
        assert_eq!(reverse.next_after, None);
        let full = store
            .commitment_tasks(&admin, promise, 1, None)
            .await
            .unwrap();
        assert_eq!(full.items.len(), 2);
        assert!(full.items.iter().any(|row| row.id == task));

        assert_eq!(
            ids(&store
                .commitment_board(&admin, linked(helper))
                .await
                .unwrap()
                .items),
            [1, 3]
        );
        store
            .add_membership(&admin, person, team, "member")
            .await
            .unwrap();
        assert!(matches!(
            store.commitment_board(&member, linked(helper)).await,
            Err(Error::NotFound)
        ));
        let hidden = store
            .commitment_tasks(&member, promise, 1, None)
            .await
            .unwrap();
        assert!(hidden.items.is_empty() && hidden.next_after.is_none());
        let first = store.commitment_board(&member, search()).await.unwrap();
        assert_eq!(ids(&first.items), [2]);
        assert_eq!(ids(&first.upcoming), [3]);
        assert_eq!(
            first.counts,
            CommitmentBoardCounts {
                all: 2,
                open: 1,
                late: 1,
                ended: 1
            }
        );
        let mut page = search();
        page.after = Some(first.next_after.unwrap());
        let empty = |board: CommitmentBoard| {
            assert!(
                board.items.is_empty() && board.upcoming.is_empty() && board.next_after.is_none()
            );
            assert_eq!(
                board.counts,
                CommitmentBoardCounts {
                    all: 0,
                    open: 0,
                    late: 0,
                    ended: 0
                }
            );
        };
        for other in [private, Uuid::new_v4()] {
            empty(
                store
                    .commitment_board(
                        &member,
                        CommitmentBoardQuery {
                            seat: Some(other),
                            ..search()
                        },
                    )
                    .await
                    .unwrap(),
            );
        }
        sqlx::query("DELETE FROM memberships WHERE principal_id=$1")
            .bind(person)
            .execute(&pool)
            .await
            .unwrap();
        empty(store.commitment_board(&member, page).await.unwrap());
        assert!(matches!(
            store
                .commitment_tasks(&member, promise, 1, Some(helper))
                .await,
            Err(Error::NotFound)
        ));
        sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
            .bind(person)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(
            store.commitment_board(&member, search()).await,
            Err(Error::Denied)
        ));
    }
}
