//! Task list pagination by observed update time, with counts over the same
//! authorized title/seat selection even when the requested page is empty.
use crate::{
    Error, Human, Store, TaskView,
    work::{current_human, log},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskBoardQuery {
    #[serde(default)]
    pub snapshot: bool,
    pub q: Option<String>,
    pub seat: Option<Uuid>,
    #[serde(default)]
    pub filter: TaskBoardFilter,
    pub before: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskBoardFilter {
    #[default]
    All,
    Open,
    Waiting,
    Review,
    Done,
    Canceled,
}

impl TaskBoardFilter {
    fn key(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Open => "open",
            Self::Waiting => "waiting",
            Self::Review => "review",
            Self::Done => "done",
            Self::Canceled => "canceled",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum TaskLane {
    Queued,
    Running,
    Waiting,
    Review,
    Finished,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskLanesQuery {
    #[serde(default)]
    pub snapshot: bool,
    pub q: Option<String>,
    pub seat: Option<Uuid>,
    #[serde(default)]
    pub filter: TaskBoardFilter,
    pub lane: Option<TaskLane>,
    pub before: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct TaskLanePage {
    pub lane: TaskLane,
    pub total: i64,
    pub items: Vec<TaskView>,
    pub next_before: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TaskLanes {
    pub counts: TaskBoardCounts,
    pub snapshot: String,
    pub lanes: Vec<TaskLanePage>,
}

#[derive(Debug, Serialize, FromRow, PartialEq, Eq)]
pub struct TaskBoardCounts {
    pub all: i64,
    pub open: i64,
    pub waiting: i64,
    pub review: i64,
    pub done: i64,
    pub canceled: i64,
}

#[derive(Debug, Serialize)]
pub struct TaskBoard {
    pub items: Vec<TaskView>,
    pub next_before: Option<String>,
    pub counts: TaskBoardCounts,
    pub snapshot: String,
}

#[derive(FromRow)]
struct Page {
    #[sqlx(flatten)]
    counts: TaskBoardCounts,
    snapshot: i64,
    items: Json<Vec<TaskView>>,
}

// Both views must notice a change to any previously displayed task or
// employee-help grant, even if a different team replaces it at the same count.
macro_rules! task_selection {
    () => {
        concat!(
            include_str!("task_board_scope.sql"),
            r#", with_help AS MATERIALIZED (
                SELECT t.*,"#,
            include_str!("cards/help.sql"),
            r#" AS employee_help FROM selected t
            ), version AS (
                SELECT coalesce(bit_xor(hash_record_extended(
                    ROW(id,seat_id,state,revision,updated_at,employee_help),0)),0) AS snapshot
                FROM with_help
            )"#
        )
    };
}

// A cursor is only a sort boundary, never a lookup or an authorization grant.
// Keep PostgreSQL microseconds so ties and moved rows need no follow-up read.
fn cursor(task: &TaskView) -> String {
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&task.updated_at.timestamp_micros().to_be_bytes());
    bytes[8..].copy_from_slice(task.id.as_bytes());
    hex::encode(bytes)
}

fn boundary(value: &str) -> Result<(DateTime<Utc>, Uuid), Error> {
    let invalid = || Error::Invalid("task board cursor");
    let mut bytes = [0; 24];
    hex::decode_to_slice(value, &mut bytes).map_err(|_| invalid())?;
    let micros = i64::from_be_bytes(bytes[..8].try_into().map_err(|_| invalid())?);
    let updated = DateTime::from_timestamp_micros(micros).ok_or_else(invalid)?;
    let id = Uuid::from_slice(&bytes[8..]).map_err(|_| invalid())?;
    Ok((updated, id))
}

fn search_text(value: Option<String>) -> Result<String, Error> {
    let q = value.unwrap_or_default();
    if q.len() > 512 || q.contains('\0') {
        return Err(Error::Invalid("task board search"));
    }
    Ok(q)
}

fn trim_page(items: &mut Vec<TaskView>, limit: usize) -> Option<String> {
    if items.len() <= limit {
        return None;
    }
    items.truncate(limit);
    items.last().map(cursor)
}

impl Store {
    pub async fn task_board(
        &self,
        human: &Human,
        query: TaskBoardQuery,
    ) -> Result<TaskBoard, Error> {
        let limit = query.limit.unwrap_or(25).clamp(1, 100) as usize;
        let before = query.before.as_deref().map(boundary).transpose()?;
        let q = search_text(query.q)?;
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        // Match list_tasks visibility. One statement gives counts and the page
        // the same snapshot, including an empty page after the last update.
        let Page {
            counts,
            snapshot,
            items: Json(mut items),
        } = sqlx::query_as(concat!(
            task_selection!(),
            r#", page AS (
                SELECT id, employee_help FROM with_help
                WHERE ($6::timestamptz IS NULL OR (updated_at,id)<($6,$7::uuid))
                ORDER BY updated_at DESC,id DESC LIMIT $8
            )
            SELECT counts.*,version.snapshot,
                   (SELECT coalesce(jsonb_agg(item ORDER BY item.updated_at DESC,item.id DESC),'[]')
                    FROM (SELECT t.id,t.seat_id,t.title,t.state,t.revision,t.created_at,t.updated_at,page.employee_help
                          FROM page JOIN tasks t USING(id)) item) AS items
            FROM counts CROSS JOIN version"#,
        ))
        .bind(human.id)
        .bind(&kind)
        .bind(query.seat)
        .bind(q)
        .bind(query.filter.key())
        .bind(before.map(|v| v.0))
        .bind(before.map(|v| v.1))
        .bind(limit as i64 + 1)
        .fetch_one(&mut *tx)
        .await?;
        let next_before = trim_page(&mut items, limit);
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                None,
                "admin.task_listing",
                json!({"task_ids":items.iter().map(|t| t.id).collect::<Vec<_>>()}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(TaskBoard {
            items,
            next_before,
            counts,
            snapshot: format!("{snapshot:016x}"),
        })
    }

    pub async fn task_lanes(
        &self,
        human: &Human,
        query: TaskLanesQuery,
    ) -> Result<TaskLanes, Error> {
        #[derive(FromRow)]
        struct LaneRow {
            #[sqlx(flatten)]
            counts: TaskBoardCounts,
            snapshot: i64,
            lane: TaskLane,
            total: i64,
            items: Json<Vec<TaskView>>,
        }
        let q = search_text(query.q)?;
        let limit = query.limit.unwrap_or(12).clamp(1, 50) as usize;
        let before = query.before.as_deref().map(boundary).transpose()?;
        if before.is_some() && query.lane.is_none() {
            return Err(Error::Invalid("task board lane required for cursor"));
        }
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        // A long queue must not crowd out older approvals. Use one snapshot and
        // bound the detail reads independently for each requested column.
        let mut rows: Vec<LaneRow> = sqlx::query_as(concat!(
            task_selection!(),
            r#", classified AS MATERIALIZED (
                SELECT id, updated_at, employee_help,
                    CASE
                    WHEN state IN ('waiting_approval','needs_reconciliation') THEN 'review'
                    WHEN state IN ('canceled','closed','done') THEN 'finished'
                    ELSE state END AS lane
                FROM with_help
            ), totals AS (
                SELECT lane, count(*) AS total FROM classified GROUP BY lane
            )
            SELECT counts.*, version.snapshot, columns.lane, coalesce(totals.total,0) AS total,
                   (SELECT coalesce(jsonb_agg(item ORDER BY item.updated_at DESC,item.id DESC),'[]')
                    FROM (SELECT t.id,t.seat_id,t.title,t.state,t.revision,t.created_at,t.updated_at,page.employee_help
                          FROM (SELECT id,employee_help FROM classified
                                WHERE lane=columns.lane
                                  AND ($6::timestamptz IS NULL OR (updated_at,id)<($6,$7::uuid))
                                ORDER BY updated_at DESC,id DESC LIMIT $8) page
                          JOIN tasks t USING(id)) item) AS items
            FROM unnest(ARRAY['queued','running','waiting','review','finished'])
                 WITH ORDINALITY AS columns(lane,position)
            LEFT JOIN totals USING(lane) CROSS JOIN counts CROSS JOIN version
            WHERE $9::text IS NULL OR columns.lane=$9
            ORDER BY columns.position"#,
        ))
        .bind(human.id)
        .bind(&kind)
        .bind(query.seat)
        .bind(q)
        .bind(query.filter.key())
        .bind(before.map(|v| v.0))
        .bind(before.map(|v| v.1))
        .bind(limit as i64 + 1)
        .bind(query.lane)
        .fetch_all(&mut *tx)
        .await?;
        let mut lanes = Vec::with_capacity(rows.len());
        for row in &mut rows {
            let mut items = std::mem::take(&mut row.items.0);
            lanes.push(TaskLanePage {
                lane: row.lane,
                total: row.total,
                next_before: trim_page(&mut items, limit),
                items,
            });
        }
        // A consistency hint for display, never a grant. The aggregate sees
        // only authorized rows and does not depend on page or sort order.
        let last = rows.pop().ok_or(Error::Invalid("task board lane"))?;
        let counts = last.counts;
        let snapshot = format!("{:016x}", last.snapshot);
        if kind == "admin" {
            let ids: Vec<_> = lanes
                .iter()
                .flat_map(|l| l.items.iter().map(|t| t.id))
                .collect();
            log(
                &mut tx,
                human.id,
                None,
                "admin.task_listing",
                json!({"task_ids": ids}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(TaskLanes {
            counts,
            snapshot,
            lanes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    #[sqlx::test(migrations = "./migrations")]
    #[ignore = "requires a disposable Postgres test cluster"]
    async fn counts_only_visible_titles_before_filtering_and_rechecks_membership(pool: PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let id = store.add_employee(&admin, "Board reader").await.unwrap().id;
        let reader = store
            .authenticate(&store.employee_session(&admin, id).await.unwrap())
            .await
            .unwrap();
        let [a, b, hidden] = fixture.seats[..] else {
            unreachable!()
        };
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
        store
            .add_membership(&admin, id, team, "member")
            .await
            .unwrap();
        for (seat, requester, state, title) in [
            (a, admin.id(), "queued", "Road_50% north"),
            (a, admin.id(), "done", "Road_50% south"),
            (a, admin.id(), "canceled", "Road_50% west"),
            (a, admin.id(), "closed", "Archive"),
            (a, admin.id(), "running", "RoadA50x"),
            (b, id, "waiting_approval", "road_50% early"),
            (b, id, "needs_reconciliation", "ROAD_50% late"),
            (b, admin.id(), "waiting_approval", "Road_50% private"),
            (hidden, admin.id(), "done", "Classified title"),
        ] {
            sqlx::query(
                "INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
               VALUES(gen_random_uuid(),$1,$2,$3,'{}',$4)",
            )
            .bind(seat)
            .bind(requester)
            .bind(title)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
        }
        let report = store
            .task_board(&reader, TaskBoardQuery::default())
            .await
            .unwrap();
        assert_eq!(
            report.counts,
            TaskBoardCounts {
                all: 7,
                open: 4,
                waiting: 0,
                review: 2,
                done: 2,
                canceled: 1,
            }
        );
        assert_eq!(report.items.len(), 7);
        let board = store
            .task_lanes(
                &reader,
                TaskLanesQuery {
                    limit: Some(1),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(board.counts, report.counts);
        assert_eq!(board.snapshot, report.snapshot);
        assert_eq!(
            board
                .lanes
                .iter()
                .map(|lane| lane.total)
                .collect::<Vec<_>>(),
            [1, 1, 0, 2, 3]
        );
        assert_eq!(board.lanes[3].lane, TaskLane::Review);
        let review = &board.lanes[3];
        assert_eq!(review.items.len(), 1);
        let continuation = review.next_before.clone().unwrap();
        // A change outside this actor's view must not cause a refresh or
        // identify activity on an inaccessible team.
        sqlx::query(
            "UPDATE tasks SET revision=revision+1,updated_at=clock_timestamp() WHERE seat_id=$1",
        )
        .bind(hidden)
        .execute(&pool)
        .await
        .unwrap();
        let next = store
            .task_lanes(
                &reader,
                TaskLanesQuery {
                    lane: Some(TaskLane::Review),
                    before: Some(continuation.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(next.lanes.len(), 1);
        assert_eq!(next.snapshot, board.snapshot);
        assert_eq!(next.lanes[0].total, 2);
        assert_eq!(next.lanes[0].items.len(), 1);
        assert_ne!(next.lanes[0].items[0].id, review.items[0].id);
        assert!(next.lanes[0].next_before.is_none());
        assert!(
            store
                .task_lanes(
                    &reader,
                    TaskLanesQuery {
                        before: Some(continuation),
                        ..Default::default()
                    }
                )
                .await
                .is_err()
        );
        let terminal = store
            .task_lanes(
                &reader,
                TaskLanesQuery {
                    filter: TaskBoardFilter::Done,
                    seat: Some(a),
                    q: Some("ROAD_50%".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(terminal.lanes[4].total, 1);
        assert_eq!(terminal.lanes[4].items[0].state, "done");
        assert_eq!(terminal.counts.all, 3);
        assert!(
            report
                .items
                .iter()
                .all(|t| !t.title.contains("private") && t.seat_id != hidden)
        );
        let query = |filter| TaskBoardQuery {
            q: Some("rOaD_50%".into()),
            filter,
            ..Default::default()
        };
        for (filter, rows) in [
            (TaskBoardFilter::All, 5),
            (TaskBoardFilter::Open, 3),
            (TaskBoardFilter::Waiting, 0),
            (TaskBoardFilter::Review, 2),
            (TaskBoardFilter::Done, 1),
            (TaskBoardFilter::Canceled, 1),
        ] {
            let result = store.task_board(&reader, query(filter)).await.unwrap();
            assert_eq!(
                result.counts,
                TaskBoardCounts {
                    all: 5,
                    open: 3,
                    waiting: 0,
                    review: 2,
                    done: 1,
                    canceled: 1,
                }
            );
            assert_eq!(result.items.len(), rows);
        }
        let page = store
            .task_board(
                &reader,
                TaskBoardQuery {
                    seat: Some(a),
                    ..query(TaskBoardFilter::Review)
                },
            )
            .await
            .unwrap();
        assert!(page.items.is_empty() && page.next_before.is_none());
        assert_eq!(
            page.counts,
            TaskBoardCounts {
                all: 3,
                open: 1,
                waiting: 0,
                review: 0,
                done: 1,
                canceled: 1,
            }
        );
        for query in [
            TaskBoardQuery {
                q: Some("classified".into()),
                ..Default::default()
            },
            TaskBoardQuery {
                q: Some(a.to_string()),
                ..Default::default()
            },
            TaskBoardQuery {
                seat: Some(hidden),
                ..Default::default()
            },
            TaskBoardQuery {
                seat: Some(Uuid::new_v4()),
                ..Default::default()
            },
        ] {
            let result = store.task_board(&reader, query).await.unwrap();
            assert_eq!(
                result.counts,
                TaskBoardCounts {
                    all: 0,
                    open: 0,
                    waiting: 0,
                    review: 0,
                    done: 0,
                    canceled: 0,
                }
            );
            assert!(result.items.is_empty() && result.next_before.is_none());
        }
        sqlx::query("DELETE FROM memberships WHERE principal_id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        let after = store
            .task_board(&reader, TaskBoardQuery::default())
            .await
            .unwrap();
        assert_eq!(after.counts.all, 2);
        assert!(after.items.iter().all(|t| t.seat_id == b));
        let restricted = store
            .task_lanes(&reader, TaskLanesQuery::default())
            .await
            .unwrap();
        assert_eq!(restricted.counts, after.counts);
        assert_ne!(restricted.snapshot, board.snapshot);
        assert_eq!(
            restricted.lanes.iter().map(|l| l.total).collect::<Vec<_>>(),
            [0, 0, 0, 2, 0]
        );
        sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(
            store.task_board(&reader, TaskBoardQuery::default()).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store.task_lanes(&reader, TaskLanesQuery::default()).await,
            Err(Error::Denied)
        ));
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore = "requires a disposable Postgres test cluster"]
    async fn recent_first_with_stable_ties_exact_last_page_and_private_admin_audit(pool: PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let requester = store.add_employee(&admin, "Requester").await.unwrap();
        // The smallest ID has the newest timestamp by just one microsecond.
        sqlx::query(
            "INSERT INTO tasks(id,seat_id,requester_id,title,input,state,updated_at)
            SELECT lpad(to_hex(n),32,'0')::uuid, $1, $2, 'Board '||n, '{}','queued',
                   timestamptz '2026-11-01 01:00:00.000001+00' + CASE WHEN n=1
                       THEN interval '1 microsecond' ELSE interval '0' END
            FROM generate_series(1,104) n",
        )
        .bind(fixture.seats[0])
        .bind(requester.id)
        .execute(&pool)
        .await
        .unwrap();
        let page = store
            .task_board(
                &admin,
                TaskBoardQuery {
                    q: Some("board".into()),
                    limit: Some(500),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(page.items.len(), 100);
        assert_eq!(page.counts.all, 104);
        assert_eq!(page.items[0].id, Uuid::from_u128(1));
        assert_eq!(page.items[1].id, Uuid::from_u128(104));
        let last = page.items.last().unwrap();
        assert_eq!(last.id, Uuid::from_u128(6));
        let audit: serde_json::Value = sqlx::query_scalar(
            "SELECT detail FROM history WHERE actor_id=$1 AND event='admin.task_listing'
             ORDER BY seq DESC LIMIT 1",
        )
        .bind(admin.id())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            audit,
            json!({"task_ids":page.items.iter().map(|t| t.id).collect::<Vec<_>>()})
        );
        let lanes = store
            .task_lanes(
                &admin,
                TaskLanesQuery {
                    limit: Some(2),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(lanes.lanes[0].total, 104);
        assert_eq!(lanes.lanes[0].items, page.items[..2]);
        assert_eq!(lanes.lanes[0].next_before, Some(cursor(&page.items[1])));
        let audit: serde_json::Value = sqlx::query_scalar(
            "SELECT detail FROM history WHERE actor_id=$1 AND event='admin.task_listing'
             ORDER BY seq DESC LIMIT 1",
        )
        .bind(admin.id())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            audit,
            json!({"task_ids":[page.items[0].id, page.items[1].id]})
        );
        // Do not dereference a cursor to find its new timestamp.
        sqlx::query("UPDATE tasks SET updated_at=clock_timestamp() WHERE id=$1")
            .bind(last.id)
            .execute(&pool)
            .await
            .unwrap();
        let next = store
            .task_board(
                &admin,
                TaskBoardQuery {
                    before: page.next_before,
                    limit: Some(4),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            next.items
                .iter()
                .map(|t| t.id.as_u128())
                .collect::<Vec<_>>(),
            [5, 4, 3, 2]
        );
        assert_eq!(next.counts, page.counts);
        assert!(next.next_before.is_none());
        let end = store
            .task_board(
                &admin,
                TaskBoardQuery {
                    before: Some(cursor(next.items.last().unwrap())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(end.items.is_empty() && end.next_before.is_none());
        assert_eq!(end.counts, page.counts);
        for bad in [last.id.to_string(), "x".repeat(48), "7f".repeat(24)] {
            assert!(matches!(
                store
                    .task_board(
                        &admin,
                        TaskBoardQuery {
                            before: Some(bad),
                            ..Default::default()
                        }
                    )
                    .await,
                Err(Error::Invalid(_))
            ));
        }
    }
}
