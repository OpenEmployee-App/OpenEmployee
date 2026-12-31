use super::*;
use serde_json::json;

// Company and operator-set seat ceilings are still checked by spend::reserve.
// Serialize against other swarm consumers before writing the ordinary meter.
pub(crate) async fn model(
    tx: &mut Tx<'_>,
    task: Uuid,
    profile: Uuid,
    charge: Option<i64>,
) -> Result<(), Error> {
    let Some(b) = authority::bound(tx, task).await? else {
        return Ok(());
    };
    let allowed = &b.plan.policy.allowed_models;
    if !allowed.is_empty()
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM model_profiles WHERE id=$1 AND enabled
         AND (id::text=ANY($2) OR profile->>'model'=ANY($2)))",
        )
        .bind(profile)
        .bind(allowed)
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::Denied);
    }
    if let Some(amount) = charge
        && (amount < 0
            || sqlx::query(
                "UPDATE swarm_runs SET model_held_micros=model_held_micros+$2
            WHERE id=$1 AND status='running' AND deadline>clock_timestamp()
            AND spent_micros+model_held_micros+reserved_provider_micros+$2<=$3",
            )
            .bind(b.run_id)
            .bind(amount)
            .bind(b.plan.budget.provider_budget_micros as i64)
            .execute(&mut **tx)
            .await?
            .rows_affected()
                != 1)
    {
        return Err(Error::Conflict("swarm model allowance exhausted"));
    }
    Ok(())
}

impl SwarmSettlement {
    fn validate(&self) -> Result<(), Error> {
        if self.provider_micros > 1_000_000_000_000
            || self.tool_calls > 65_536
            || self.messages > 1_000_000
            || self.storage_bytes > 64 * 1024 * 1024 * 1024
            || self.input_tokens > 100_000_000
            || self.output_tokens > 100_000_000
        {
            return Err(Error::Invalid("swarm accounting units"));
        }
        Ok(())
    }
    fn covers(&self, other: &Self) -> bool {
        self.provider_micros >= other.provider_micros
            && self.input_tokens >= other.input_tokens
            && self.output_tokens >= other.output_tokens
            && self.tool_calls >= other.tool_calls
            && self.messages >= other.messages
            && self.storage_bytes >= other.storage_bytes
    }
}

impl Store {
    pub async fn reserve_swarm_budget(
        &self,
        human: &Human,
        run: Uuid,
        key: Uuid,
        estimate: SwarmSettlement,
    ) -> Result<(), Error> {
        estimate.validate()?;
        if key.is_nil() || estimate == SwarmSettlement::default() {
            return Err(Error::Invalid("swarm reservation"));
        }
        let mut tx = self.begin_reservation().await?;
        let plan = active_plan(&mut tx, human, run, true).await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let inserted = sqlx::query(
            "INSERT INTO swarm_reservations(id,run_id,estimate)
            VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
        )
        .bind(key)
        .bind(run)
        .bind(Json(estimate))
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            return if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM swarm_reservations
                WHERE id=$1 AND run_id=$2 AND estimate=$3)",
            )
            .bind(key)
            .bind(run)
            .bind(Json(estimate))
            .fetch_one(&mut *tx)
            .await?
            {
                Ok(())
            } else {
                Err(Error::Conflict("reservation identifier already used"))
            };
        }
        let result = sqlx::query(
            "UPDATE swarm_runs SET
                reserved_provider_micros=reserved_provider_micros+$2,
                reserved_tool_calls=reserved_tool_calls+$3,
                reserved_messages=reserved_messages+$4,
                reserved_storage_bytes=reserved_storage_bytes+$5,
                reserved_tokens=reserved_tokens+$10
            WHERE id=$1 AND status='running' AND deadline>clock_timestamp()
                AND model_held_micros+reserved_provider_micros+spent_micros+$2<=$6
                AND used_tool_calls+reserved_tool_calls+$3<=$7
                AND used_messages+reserved_messages+$4<=$8
                AND used_storage_bytes+reserved_storage_bytes+$5<=$9
                AND input_tokens+output_tokens+reserved_tokens+$10<=$11",
        )
        .bind(run)
        .bind(estimate.provider_micros as i64)
        .bind(estimate.tool_calls as i32)
        .bind(estimate.messages as i32)
        .bind(estimate.storage_bytes as i64)
        .bind(plan.budget.provider_budget_micros as i64)
        .bind(i64::from(plan.budget.max_tool_calls))
        .bind(i64::from(plan.budget.max_messages))
        .bind(plan.budget.storage_bytes as i64)
        .bind((estimate.input_tokens + estimate.output_tokens) as i64)
        .bind(plan.budget.token_ceiling() as i64)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(Error::Conflict(
                "swarm reservation exceeds available budget",
            ));
        }
        log(
            &mut tx,
            human.id(),
            plan.task_id,
            "swarm.budget_reserved",
            json!({"run":run,"id":key,"estimate":estimate}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn settle_swarm_budget(
        &self,
        human: &Human,
        run: Uuid,
        key: Uuid,
        actual: SwarmSettlement,
    ) -> Result<(), Error> {
        actual.validate()?;
        let mut tx = self.begin_reservation().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        // A delayed receipt still counts against a stopped run. It may only
        // settle its own identified hold and cannot authorize further work.
        let (Json(held),prior):(Json<SwarmSettlement>,Option<Json<SwarmSettlement>>)=
            sqlx::query_as("SELECT h.estimate,h.actual FROM swarm_runs r JOIN swarm_reservations h ON h.run_id=r.id
               WHERE r.id=$1 AND h.id=$2 FOR UPDATE OF r,h")
            .bind(run).bind(key).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        if let Some(Json(recorded)) = prior {
            return if recorded == actual {
                Ok(())
            } else {
                Err(Error::Conflict("settlement already recorded"))
            };
        }
        if !held.covers(&actual) {
            return Err(Error::Conflict("swarm settlement exceeds reservation"));
        }
        sqlx::query("UPDATE swarm_runs SET reserved_provider_micros=reserved_provider_micros-$2,
                reserved_tool_calls=reserved_tool_calls-$3,reserved_messages=reserved_messages-$4,
                reserved_storage_bytes=reserved_storage_bytes-$5,spent_micros=spent_micros+$6,
                input_tokens=input_tokens+$7,output_tokens=output_tokens+$8,
                used_tool_calls=used_tool_calls+$9,used_messages=used_messages+$10,used_storage_bytes=used_storage_bytes+$11,
                reserved_tokens=reserved_tokens-$12
                WHERE id=$1")
            .bind(run).bind(held.provider_micros as i64).bind(held.tool_calls as i32)
            .bind(held.messages as i32).bind(held.storage_bytes as i64)
            .bind(actual.provider_micros as i64).bind(actual.input_tokens as i64).bind(actual.output_tokens as i64)
            .bind(i64::from(actual.tool_calls)).bind(i64::from(actual.messages)).bind(actual.storage_bytes as i64)
            .bind((held.input_tokens + held.output_tokens) as i64)
            .execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE swarm_reservations SET actual=$2,settled_at=clock_timestamp() WHERE id=$1",
        )
        .bind(key)
        .bind(Json(actual))
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id(),
            None,
            "swarm.budget_settled",
            json!({"run":run,"id":key,"actual":actual}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

// Artifact revisions consume cumulative capacity; replacing a file does not
// let a worker recycle a previous revision's storage allowance.
pub(crate) async fn storage(tx: &mut Tx<'_>, task: Uuid, bytes: i64) -> Result<(), Error> {
    let Some(b) = authority::bound(tx, task).await? else {
        return Ok(());
    };
    if bytes < 0
        || sqlx::query(
            "UPDATE swarm_runs SET used_storage_bytes=used_storage_bytes+$2
            WHERE id=$1 AND used_storage_bytes+reserved_storage_bytes+$2<=$3",
        )
        .bind(b.run_id)
        .bind(bytes)
        .bind(b.plan.budget.storage_bytes as i64)
        .execute(&mut **tx)
        .await?
        .rows_affected()
            != 1
    {
        return Err(Error::Conflict("swarm storage allowance exhausted"));
    }
    Ok(())
}

pub(crate) async fn workspace(tx: &mut Tx<'_>, task: Uuid, lease: Uuid) -> Result<(), Error> {
    let Some(b) = authority::bound(tx, task).await? else {
        return Ok(());
    };
    let budget = &b.plan.budget;
    let (purpose,seconds):(String,i32)=sqlx::query_as(
        "UPDATE workspace_leases l SET expires_at=least(l.expires_at,r.deadline,c.expires_at)
         FROM swarm_runs r JOIN swarm_children c ON c.run_id=r.id
         WHERE l.id=$1 AND r.id=$2 AND c.execution_id=$3 AND c.seat_id=l.seat_id
           AND c.expires_at>clock_timestamp() AND r.deadline>clock_timestamp()
         RETURNING l.purpose,greatest(1,ceil(extract(epoch from (l.expires_at-l.requested_at)))::int)")
        .bind(lease).bind(b.run_id).bind(b.execution_id).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let limit = budget
        .max_workspaces
        .unwrap_or(budget.max_parallel)
        .min(budget.max_parallel);
    let kind_limit = match purpose.as_str() {
        "code" => budget.max_code_sessions.unwrap_or(limit),
        "browser" => budget.max_browser_sessions.unwrap_or(limit),
        "desktop" => limit,
        _ => return Err(Error::Denied),
    };
    let (total, same): (i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER(WHERE l.purpose=$2)
        FROM swarm_workspaces s JOIN workspace_leases l ON l.id=s.lease_id
        WHERE s.run_id=$1 AND l.closed_at IS NULL AND l.expires_at>clock_timestamp()",
    )
    .bind(b.run_id)
    .bind(&purpose)
    .fetch_one(&mut **tx)
    .await?;
    if total >= i64::from(limit)
        || same >= i64::from(kind_limit)
        || sqlx::query(
            "UPDATE swarm_runs SET workspace_seconds=workspace_seconds+$2
             WHERE id=$1 AND workspace_seconds+$2<=$3",
        )
        .bind(b.run_id)
        .bind(i64::from(seconds))
        .bind(i64::from(budget.workspace_seconds()))
        .execute(&mut **tx)
        .await?
        .rows_affected()
            != 1
    {
        return Err(Error::Conflict("swarm workspace allowance exhausted"));
    }
    sqlx::query(
        "INSERT INTO swarm_workspaces(lease_id,run_id,execution_id,requested_seconds)
        VALUES($1,$2,$3,$4)",
    )
    .bind(lease)
    .bind(b.run_id)
    .bind(b.execution_id)
    .bind(seconds)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
