//! Operational query analytics. All searches count, but only a human's
//! explicit save request can retain text in a permitted local collection.
use crate::{
    Error, Human, KnowledgeHit, Store,
    local_access::{Permission, access},
    work::{Tx, current_human, log},
};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(FromRow, Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryPolicy {
    pub revision: i64,
    pub capture_collections: Vec<Uuid>,
    pub show_identity: bool,
    pub operator_content: bool,
    pub allow_export: bool,
    pub retention_days: Option<i32>,
    pub content_days: i32,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub before: Option<Uuid>,
}

async fn policy(tx: &mut Tx<'_>) -> Result<HistoryPolicy, Error> {
    Ok(
        sqlx::query_as("SELECT * FROM query_history_policy WHERE singleton FOR SHARE")
            .fetch_one(&mut **tx)
            .await?,
    )
}

// Do not store opaque credentials, address/URL syntax, pasted payloads or
// identifiers shaped like keys. This is an additional guard after opt-in.
fn plain_query(query: &str) -> bool {
    if query.trim().is_empty()
        || query.len() > 256
        || query
            .chars()
            .any(|c| !(c.is_alphanumeric() || " ,-?".contains(c)))
    {
        return false;
    }
    let lower = query.to_lowercase();
    if [
        "authorization",
        "password",
        "passwd",
        "token",
        "secret",
        "api key",
        "apikey",
        "api-key",
        "bearer",
        "private key",
        "credential",
        "access key",
        "session",
        "sk-",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return false;
    }
    query.split(|c: char| !c.is_alphanumeric()).all(|word| {
        word.chars().count() <= 24
            && word.chars().filter(|c| c.is_ascii_digit()).count() <= 5
            && !(word.chars().count() > 12
                && word.chars().any(|c| c.is_ascii_digit())
                && word.chars().any(|c| c.is_ascii_alphabetic()))
    })
}

pub(crate) async fn record(
    tx: &mut Tx<'_>,
    principal: Uuid,
    collection: Option<Uuid>,
    save: Option<&str>,
    rows: &[KnowledgeHit],
    elapsed_ms: i64,
) -> Result<Uuid, Error> {
    let _stage = crate::search_timing::Stage::Receipt.enter();
    let settings = policy(tx).await?;
    let id = Uuid::new_v4();
    let collection:Option<Uuid>=sqlx::query_scalar("INSERT INTO knowledge_queries(id,principal_id,collection_id,hits,elapsed_ms,expires_at)
        VALUES($1,$2,(SELECT collection_id FROM knowledge_members WHERE principal_id=$2 AND collection_id=$3
        AND (expires_at IS NULL OR expires_at>clock_timestamp())),$4,$5,
        CASE WHEN $6::integer IS NOT NULL THEN clock_timestamp()+make_interval(days=>$6) END) RETURNING collection_id")
        .bind(id).bind(principal).bind(collection).bind(rows.len() as i32).bind(elapsed_ms.max(0)).bind(settings.retention_days)
        .fetch_one(&mut **tx).await?;
    if let (Some(query), Some(collection), Some(first)) = (save, collection, rows.first())
        && settings.capture_collections.contains(&collection)
        && plain_query(query)
        && rows.iter().all(|r| {
            r.collection_id == collection && r.origin == "published" && r.binding == first.binding
        })
    {
        let citations: Vec<_> = rows.iter().map(|h| h.citation_id).collect();
        sqlx::query("INSERT INTO saved_searches(query_id,source_binding,text_value,citations,expires_at)
            SELECT $1,$2,$3,$4,clock_timestamp()+make_interval(days=>$5)
            WHERE EXISTS(SELECT 1 FROM principals WHERE id=$6 AND enabled AND kind IN ('admin','employee'))")
            .bind(id).bind(first.binding).bind(query).bind(citations)
            .bind(settings.content_days.min(settings.retention_days.unwrap_or(90))).bind(principal)
            .execute(&mut **tx).await?;
    }
    // A receipt can wait behind a policy change or storage I/O. Validate
    // every returned passage together after that wait. A mismatch rolls
    // back the receipt and any saved text along with the stale result.
    require_current(tx, principal, rows).await?;
    Ok(id)
}

pub(crate) async fn require_current(
    tx: &mut Tx<'_>,
    principal: Uuid,
    rows: &[KnowledgeHit],
) -> Result<(), Error> {
    if !rows.is_empty() {
        let current: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM unnest($2::uuid[], $3::uuid[], $4::bigint[], $5::text[], $6::uuid[])
              AS wanted(citation,binding,generation,digest,decision)
             JOIN readable_passages p ON p.citation_id=wanted.citation
               AND p.binding=wanted.binding AND p.generation=wanted.generation AND p.digest=wanted.digest
               AND (p.precedence->>'decision_id')::uuid IS NOT DISTINCT FROM wanted.decision
             WHERE p.principal_id=$1",
        )
        .bind(principal)
        .bind(rows.iter().map(|h| h.citation_id).collect::<Vec<_>>())
        .bind(rows.iter().map(|h| h.binding).collect::<Vec<_>>())
        .bind(rows.iter().map(|h| h.generation).collect::<Vec<_>>())
        .bind(rows.iter().map(|h| h.digest.as_str()).collect::<Vec<_>>())
        .bind(rows.iter().map(|h| h.precedence.as_ref().map(|p| p.decision_id)).collect::<Vec<_>>())
        .fetch_one(&mut **tx)
        .await?;
        if current != rows.len() as i64 {
            return Err(Error::Conflict(RESULTS_CHANGED));
        }
    }
    Ok(())
}

pub(crate) const RESULTS_CHANGED: &str = "Search results changed. Please search again.";

async fn interval(tx: &mut Tx<'_>, w: &Window) -> Result<(NaiveDate, NaiveDate), Error> {
    let today: NaiveDate =
        sqlx::query_scalar("SELECT (statement_timestamp() AT TIME ZONE 'UTC')::date")
            .fetch_one(&mut **tx)
            .await?;
    let to = w.to.unwrap_or(today);
    let from = w.from.unwrap_or(
        to.checked_sub_days(chrono::Days::new(6))
            .ok_or(Error::Invalid("start date"))?,
    );
    if from > to || to > today || (to - from).num_days() > 89 {
        return Err(Error::Invalid("history window"));
    }
    Ok((from, to))
}

impl Store {
    pub async fn history_options(&self, human: &Human) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let settings = policy(&mut tx).await?;
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT c.id FROM knowledge_collections c
            JOIN knowledge_members m ON m.collection_id=c.id
            WHERE m.principal_id=$1 AND c.id=ANY($2) AND c.origin='published' AND NOT c.paused
            AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()) ORDER BY c.id",
        )
        .bind(human.id())
        .bind(&settings.capture_collections)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(
            json!({"collections":ids,"operator_content":settings.operator_content,"allow_export":settings.allow_export,
            "content_days":settings.content_days.min(settings.retention_days.unwrap_or(90))}),
        )
    }

    pub async fn history_policy(&self, human: &Human) -> Result<HistoryPolicy, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let result = policy(&mut tx).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn set_history_policy(
        &self,
        human: &Human,
        mut update: HistoryPolicy,
    ) -> Result<HistoryPolicy, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        update.capture_collections.sort_unstable();
        update.capture_collections.dedup();
        if update.capture_collections.len() > 128
            || !(1..=90).contains(&update.content_days)
            || update
                .retention_days
                .is_some_and(|v| !(1..=3650).contains(&v))
        {
            return Err(Error::Invalid("history policy"));
        }
        let usable:i64=sqlx::query_scalar("SELECT count(*) FROM knowledge_collections c JOIN knowledge_members m ON c.id=m.collection_id
            WHERE c.id=ANY($1) AND c.origin='published' AND NOT c.paused AND m.principal_id=$2 AND m.can_publish
            AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())").bind(&update.capture_collections)
            .bind(human.id()).fetch_one(&mut *tx).await?;
        if usable != update.capture_collections.len() as i64 {
            return Err(Error::Denied);
        }
        let changed:HistoryPolicy=sqlx::query_as("UPDATE query_history_policy SET revision=revision+1,
            capture_collections=$2,show_identity=$3,operator_content=$4,allow_export=$5,retention_days=$6,content_days=$7
            WHERE singleton AND revision=$1 RETURNING *")
            .bind(update.revision).bind(&update.capture_collections).bind(update.show_identity).bind(update.operator_content)
            .bind(update.allow_export).bind(update.retention_days).bind(update.content_days)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("query history policy changed"))?;
        // A later policy cannot resurrect expired or withdrawn content.
        sqlx::query(
            "DELETE FROM saved_searches c USING knowledge_queries q WHERE q.id=c.query_id
            AND NOT (q.collection_id=ANY($1))",
        )
        .bind(&changed.capture_collections)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE saved_searches c SET expires_at=LEAST(c.expires_at,q.at+make_interval(days=>$1))
            FROM knowledge_queries q WHERE q.id=c.query_id AND c.expires_at>q.at+make_interval(days=>$1)")
            .bind(changed.content_days.min(changed.retention_days.unwrap_or(90))).execute(&mut *tx).await?;
        if let Some(days) = changed.retention_days {
            sqlx::query(
                "UPDATE knowledge_queries SET expires_at=at+make_interval(days=>$1)
                WHERE expires_at IS NULL OR expires_at>at+make_interval(days=>$1)",
            )
            .bind(days)
            .execute(&mut *tx)
            .await?;
        }
        log(
            &mut tx,
            human.id(),
            None,
            "query_history.configured",
            json!({"revision":changed.revision,
            "capture_count":changed.capture_collections.len(),"exports":changed.allow_export}),
        )
        .await?;
        tx.commit().await?;
        Ok(changed)
    }

    pub async fn expire_query_history(&self) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM saved_searches WHERE query_id IN (SELECT query_id FROM saved_searches
            WHERE expires_at<=statement_timestamp() ORDER BY expires_at,query_id FOR UPDATE SKIP LOCKED LIMIT 256)").execute(&mut *tx).await?;
        sqlx::query("DELETE FROM knowledge_queries WHERE id IN (SELECT id FROM knowledge_queries
            WHERE expires_at<=statement_timestamp() ORDER BY expires_at,id FOR UPDATE SKIP LOCKED LIMIT 256)").execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn query_history_report(
        &self,
        human: &Human,
        w: Window,
        export: bool,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let auth = access(&mut tx, human).await?;
        if !auth.permits(Permission::ReadQueryHistory) {
            return Err(Error::Denied);
        }
        let settings = policy(&mut tx).await?;
        if export && (!auth.permits(Permission::ExportQueries) || !settings.allow_export) {
            return Err(Error::Denied);
        }
        let (from, to) = interval(&mut tx, &w).await?;
        let mut rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_strip_nulls(jsonb_build_object(
            'id',q.id,'at',q.at,'hits',q.hits,'elapsed_ms',q.elapsed_ms,'kind',CASE WHEN p.kind='agent' THEN 'worker' ELSE 'human' END,
            'actor_id',CASE WHEN $4 THEN p.id END,'actor',CASE WHEN $4 THEN p.name END,
            'collection_id',m.collection_id,
            'query',CASE WHEN $5 THEN visible_search_text(q.id,$6) END))
            FROM knowledge_queries q JOIN principals p ON p.id=q.principal_id
            LEFT JOIN knowledge_members m ON m.collection_id=q.collection_id AND m.principal_id=$6
              AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
            WHERE q.at>=($1::date::timestamp AT TIME ZONE 'UTC') AND q.at<(($2::date+1)::timestamp AT TIME ZONE 'UTC')
              AND (q.expires_at IS NULL OR q.expires_at>statement_timestamp())
              AND ($3::uuid IS NULL OR (q.at,q.id)<(SELECT at,id FROM knowledge_queries WHERE id=$3
                AND (expires_at IS NULL OR expires_at>statement_timestamp()))) ORDER BY q.at DESC,q.id DESC LIMIT 101")
            .bind(from).bind(to).bind(w.before).bind(settings.show_identity)
            .bind(settings.operator_content && auth.permits(Permission::ReadQueryContent)).bind(human.id())
            .fetch_all(&mut *tx).await?;
        let more = rows.len() > 100;
        rows.truncate(100);
        let next = if more {
            rows.last().map(|v| v["id"].clone())
        } else {
            None
        };
        log(
            &mut tx,
            human.id(),
            None,
            if export {
                "query_history.exported"
            } else {
                "query_history.inspected"
            },
            json!({"from":from,"to":to,"count":rows.len()}),
        )
        .await?;
        tx.commit().await?;
        Ok(
            json!({"from":from,"to":to,"items":rows,"next_before":next,"export_enabled":settings.allow_export && auth.permits(Permission::ExportQueries)}),
        )
    }

    pub async fn query_analytics(&self, human: &Human, w: Window) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        crate::local_access::require(&mut tx, human, Permission::ViewQueryAnalytics).await?;
        if w.before.is_some() {
            return Err(Error::Invalid("analytics cursor"));
        }
        let (from, to) = interval(&mut tx, &w).await?;
        let days:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('day',d.day,
            'queries',count(q.id),'empty',count(q.id) FILTER(WHERE q.hits=0),
            'rated',count(q.feedback),'helpful',count(*) FILTER(WHERE q.feedback='helpful'),
            'incomplete',count(*) FILTER(WHERE q.feedback='incomplete'),
            'irrelevant',count(*) FILTER(WHERE q.feedback='irrelevant'),
            'outdated',count(*) FILTER(WHERE q.feedback='outdated'),
            'hits',COALESCE(sum(q.hits),0),'p95_ms',percentile_disc(0.95) WITHIN GROUP(ORDER BY q.elapsed_ms))
            FROM (SELECT ($1::date+g)::date AS day FROM generate_series(0,$2::date-$1::date) g) d
            LEFT JOIN knowledge_queries q ON q.at>=(d.day::timestamp AT TIME ZONE 'UTC') AND q.at<((d.day+1)::timestamp AT TIME ZONE 'UTC')
                AND (q.expires_at IS NULL OR q.expires_at>statement_timestamp())
            GROUP BY d.day ORDER BY d.day")
            .bind(from).bind(to).fetch_all(&mut *tx).await?;
        log(
            &mut tx,
            human.id(),
            None,
            "query_history.analytics",
            json!({"from":from,"to":to}),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"from":from,"to":to,"days":days}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CollectionGrant, KnowledgeDocument, KnowledgeQuery, KnowledgeRecord, KnowledgeUse,
        local_access::RoleUpdate,
    };
    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn query_capture_needs_explicit_intent_and_live_source_permissions(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Queries", "Admin").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let employee = store.add_employee(&admin, "Analyst").await.unwrap().id;
        let person = store
            .authenticate(&store.employee_session(&admin, employee).await.unwrap())
            .await
            .unwrap();
        let collection = store
            .create_collection(&admin, Uuid::new_v4(), "Shipping")
            .await
            .unwrap();
        let grant = || {
            Some(CollectionGrant {
                principal_id: employee,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            })
        };
        store
            .set_collection_grant(&admin, collection, 1, employee, grant())
            .await
            .unwrap();
        store
            .publish_knowledge(
                &admin,
                collection,
                0,
                KnowledgeDocument {
                    external_id: "POL-6".into(),
                    source_revision: "r1".into(),
                    title: "Courier".into(),
                    url: None,
                    authority: KnowledgeUse::Procedure,
                    effective_from: None,
                    effective_until: None,
                    records: vec![KnowledgeRecord {
                        locator: "Clause 9".into(),
                        text: "Courier payment deadlines".into(),
                    }],
                },
            )
            .await
            .unwrap();
        let query = |q: &str| KnowledgeQuery {
            query: q.into(),
            collection_id: Some(collection),
            limit: Some(5),
        };
        store
            .search_and_save(&person, query("Courier payment"))
            .await
            .unwrap();
        assert!(
            store.knowledge_history(&person, None).await.unwrap()[0]
                .query
                .is_none()
        );
        let mut policy = store.history_policy(&admin).await.unwrap();
        policy.capture_collections.push(collection);
        policy.allow_export = true;
        let saved = store
            .set_history_policy(&admin, policy.clone())
            .await
            .unwrap();
        assert!(matches!(
            store.set_history_policy(&admin, policy).await,
            Err(Error::Conflict(_))
        ));
        store
            .search_knowledge(&person, query("Courier internal"))
            .await
            .unwrap();
        store
            .search_and_save(&person, query("Courier token abc123"))
            .await
            .unwrap();
        store
            .search_and_save(&person, query("Courier payment"))
            .await
            .unwrap();
        let history = store.knowledge_history(&person, None).await.unwrap();
        assert_eq!(history.len(), 4);
        assert_eq!(
            history
                .iter()
                .filter_map(|r| r.query.as_deref())
                .collect::<Vec<_>>(),
            ["Courier payment"]
        );
        let report = store
            .query_history_report(&admin, Window::default(), true)
            .await
            .unwrap();
        assert!(
            !report.to_string().contains("Courier payment")
                && !report.to_string().contains("Analyst")
        );
        assert!(
            store
                .query_history_report(&person, Window::default(), false)
                .await
                .is_err()
        );
        let mut sharing = saved;
        sharing.show_identity = true;
        sharing.operator_content = true;
        sharing.retention_days = Some(60);
        let saved = store.set_history_policy(&admin, sharing).await.unwrap();
        let report = store
            .query_history_report(&admin, Window::default(), true)
            .await
            .unwrap();
        assert!(
            report.to_string().contains("Courier payment")
                && report.to_string().contains("Analyst")
        );
        let role = Uuid::new_v4();
        store
            .set_local_role(
                &admin,
                role,
                RoleUpdate {
                    label: "Usage only".into(),
                    expected_revision: 0,
                    enabled: true,
                    expires_at: None,
                    people: [employee].into(),
                    groups: Default::default(),
                    permissions: [Permission::ReadQueryHistory, Permission::ViewQueryAnalytics]
                        .into(),
                },
            )
            .await
            .unwrap();
        assert!(
            !store
                .query_history_report(&person, Window::default(), false)
                .await
                .unwrap()
                .to_string()
                .contains("Courier payment")
        );
        assert!(matches!(
            store
                .query_history_report(&person, Window::default(), true)
                .await,
            Err(Error::Denied)
        ));
        let analytics = store
            .query_analytics(&person, Window::default())
            .await
            .unwrap();
        assert_eq!(analytics["days"][6]["queries"], 4);
        let generation = store
            .set_collection_grant(&admin, collection, 2, employee, None)
            .await
            .unwrap();
        store
            .set_collection_grant(&admin, collection, generation, employee, grant())
            .await
            .unwrap();
        assert!(
            store
                .knowledge_history(&person, None)
                .await
                .unwrap()
                .iter()
                .all(|r| r.query.is_none())
        );
        assert!(
            !store
                .query_history_report(&admin, Window::default(), true)
                .await
                .unwrap()
                .to_string()
                .contains("Courier payment")
        );
        let mut disable = saved;
        disable.capture_collections.clear();
        store.set_history_policy(&admin, disable).await.unwrap();
        let captures: i64 = sqlx::query_scalar("SELECT count(*) FROM saved_searches")
            .fetch_one(store.postgres())
            .await
            .unwrap();
        assert_eq!(captures, 0);
        sqlx::query("UPDATE knowledge_queries SET expires_at=clock_timestamp()")
            .execute(store.postgres())
            .await
            .unwrap();
        assert!(
            store
                .knowledge_history(&person, None)
                .await
                .unwrap()
                .is_empty()
        );
        store.expire_query_history().await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_queries")
                .fetch_one(store.postgres())
                .await
                .unwrap(),
            0
        );
    }
}
