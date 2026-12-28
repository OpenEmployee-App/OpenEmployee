use super::*;
use crate::{
    Keyring, Lease, ModelAccess,
    work::{Context, context, release, set_state},
};
use openemployee_domain::content::filter_sources;
use serde_json::Value;
use zeroize::Zeroizing;

#[cfg(test)]
mod upgrade;

impl Lease {
    pub(crate) fn private_review(&self) -> bool {
        self.input.get("personal_research").is_some()
    }
}

/// The grant contains the item and the approved purpose. Legacy requests
/// can also carry an ignored note, never a second research or tool request.
pub(crate) fn private_grant(input: &Value) -> Result<Uuid, Error> {
    if !input.as_object().is_some_and(|object| {
        object
            .keys()
            .all(|key| matches!(key.as_str(), "personal_research" | "request"))
            && object.get("request").is_none_or(Value::is_string)
    }) {
        return Err(Error::Invalid("submit a private source review separately"));
    }
    serde_json::from_value(input["personal_research"].clone())
        .map_err(|_| Error::Invalid("personal research"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delegate {
    pub id: Uuid,
    pub collection: Uuid,
    pub seat: Uuid,
    pub item: String,
    pub purpose: String,
    pub duty: String,
    pub standing: bool,
    pub expires_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub struct Delegation {
    pub id: Uuid,
    pub collection_id: Uuid,
    pub seat_id: Uuid,
    pub purpose: String,
    pub duty: String,
    pub item: String,
    pub standing: bool,
    pub expires_at: DateTime<Utc>,
    pub active: bool,
    pub uses: i64,
    pub tasks: Value,
}

#[derive(FromRow, PartialEq, Eq)]
pub struct DelegatedRead {
    pub task_id: Uuid,
    pub id: Uuid,
    pub connection_id: Uuid,
    pub collection_id: Uuid,
    pub endpoint: String,
    pub provider: String,
    pub external_id: String,
    pub item: String,
    pub purpose: String,
    pub duty: String,
    pub source_revision: Option<String>,
    employee_id: Uuid,
    identity_id: Uuid,
    secret: Vec<u8>,
    report: Option<Vec<u8>>,
}

impl DelegatedRead {
    pub fn credential(&self, key: &Keyring) -> Result<Zeroizing<String>, Error> {
        key.open_extension("knowledge.identity", self.identity_id, &self.secret)
    }
    fn sources(&self) -> [String; 5] {
        [
            "human.request".into(),
            "knowledge.search".into(),
            "knowledge.delegated".into(),
            format!("knowledge.collection.{}", self.collection_id),
            format!("connection.{}", self.connection_id.simple()),
        ]
    }
}

impl Store {
    pub async fn reject_delegated_imap_login(&self, access: &DelegatedRead) -> Result<(), Error> {
        self.reject_mail_credential(access.connection_id, access.identity_id, &access.secret)
            .await
    }

    pub async fn delegation_choices(
        &self,
        human: &Human,
        collection: Uuid,
    ) -> Result<Vec<Value>, Error> {
        let mut tx = self.pool.begin().await?;
        sources::verified(&mut tx, human).await?;
        let rows=sqlx::query_scalar("SELECT jsonb_build_object('seat',s.id,'name',s.name,'duty',r.policy->>'duty',
              'expires_at',least(m.expires_at,g.expires_at,i.expires_at)) FROM knowledge_collections c
            JOIN knowledge_members m ON m.collection_id=c.id AND m.principal_id=$1 AND m.can_delegate
            JOIN knowledge_identities i ON i.principal_id=$1 AND i.connection_id=c.connection_id AND i.revoked_at IS NULL
            JOIN connections k ON k.id=i.connection_id AND k.enabled
            JOIN knowledge_members g ON g.collection_id=c.id
            JOIN principals p ON p.id=$1 AND p.enabled
            JOIN principals w ON w.id=g.principal_id AND w.enabled
            JOIN seats s ON s.principal_id=w.id AND NOT s.paused AND s.mode<>'replay'
            JOIN seat_research r ON r.seat_id=s.id AND r.role_digest=s.role_digest AND (r.policy->'collections') ? c.id::text
            WHERE c.id=$2 AND NOT c.paused AND NOT c.refresh_required AND least(m.expires_at,g.expires_at,i.expires_at)>clock_timestamp()
            AND (p.kind='admin' OR s.company_requests OR seat_request_granted(s.id,p.id))
            AND (p.kind='admin' OR s.public_profile OR EXISTS(SELECT 1 FROM memberships x
                WHERE x.team_id=s.team_id AND x.principal_id=$1))
            ORDER BY s.name,s.id LIMIT 1000")
            .bind(human.id).bind(collection).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn delegate_source(&self, human: &Human, input: Delegate) -> Result<Uuid, Error> {
        if input.id.is_nil()
            || !valid(&input.item, 512)
            || !valid(&input.purpose, 1024)
            || !openemployee_domain::valid_id(&input.duty)
            || input.expires_at <= Utc::now()
        {
            return Err(Error::Invalid("delegation"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        sources::verified(&mut tx, human).await?;
        // Serialize issuance with account disconnection. Either the new
        // grant is included in withdrawal or it cannot be issued.
        let id:Uuid=sqlx::query_scalar("INSERT INTO knowledge_delegations(id,employee_id,identity_id,seat_id,
            collection_id,role_digest,duty,purpose,item,employee_binding,worker_binding,generation,policy_revision,standing,expires_at)
            SELECT $1,$2,i.id,s.id,c.id,s.role_digest,$5,$6,$7,h.binding,w.delegation_binding,c.generation,s.policy_revision,$8,$9
            FROM knowledge_collections c JOIN knowledge_identities i ON i.connection_id=c.connection_id AND i.principal_id=$2
            JOIN knowledge_members h ON h.principal_id=$2 AND h.collection_id=c.id AND h.can_delegate
            JOIN seats s ON s.id=$4 JOIN knowledge_members w ON w.collection_id=c.id AND w.principal_id=s.principal_id
            WHERE c.id=$3 AND i.revoked_at IS NULL AND i.expires_at>=$9 AND $9>clock_timestamp()
            AND NOT c.paused AND NOT c.refresh_required AND NOT s.paused AND s.mode<>'replay'
            AND (h.expires_at IS NULL OR h.expires_at>=$9) AND (w.expires_at IS NULL OR w.expires_at>=$9)
            FOR SHARE OF i
            ON CONFLICT(id) DO UPDATE SET id=excluded.id WHERE knowledge_delegations.employee_id=excluded.employee_id
            AND knowledge_delegations.identity_id=excluded.identity_id AND knowledge_delegations.seat_id=excluded.seat_id
            AND knowledge_delegations.collection_id=excluded.collection_id AND knowledge_delegations.item=excluded.item
            AND knowledge_delegations.purpose=excluded.purpose AND knowledge_delegations.duty=excluded.duty
            AND knowledge_delegations.standing=excluded.standing AND knowledge_delegations.expires_at=excluded.expires_at
            RETURNING id")
            .bind(input.id).bind(human.id).bind(input.collection).bind(input.seat).bind(&input.duty)
            .bind(&input.purpose).bind(&input.item).bind(input.standing).bind(input.expires_at)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let connection: Uuid = sqlx::query_scalar(
            "SELECT connection_id FROM active_delegations WHERE id=$1 AND employee_id=$2",
        )
        .bind(id)
        .bind(human.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        sources::check_policy(&mut tx, connection, Some(input.collection)).await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.delegated",
            json!({"grant":id,"standing":input.standing}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn delegated_sources(&self, human: &Human) -> Result<Vec<Delegation>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        sources::verified(&mut tx, human).await?;
        let rows=sqlx::query_as("SELECT d.id,d.collection_id,d.seat_id,d.purpose,d.duty,d.item,d.standing,d.expires_at,
            EXISTS(SELECT 1 FROM active_delegations a WHERE a.id=d.id) active,
            (SELECT count(*) FROM task_delegations t WHERE t.grant_id=d.id) uses,
            coalesce((SELECT jsonb_agg(jsonb_build_object('id',z.task_id,'ready',z.report IS NOT NULL,
                'expires_at',z.valid_until) ORDER BY z.valid_until DESC)
                FROM (SELECT task_id,report,valid_until FROM active_task_delegations a
                    WHERE a.id=d.id ORDER BY valid_until DESC LIMIT 20) z),'[]'::jsonb) tasks
            FROM knowledge_delegations d
            WHERE d.employee_id=$1 AND d.revoked_at IS NULL ORDER BY created_at DESC,id LIMIT 100")
            .bind(human.id).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn revoke_delegation(&self, human: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        sqlx::query(
            "UPDATE knowledge_delegations SET revoked_at=coalesce(revoked_at,clock_timestamp())
            WHERE id=$1 AND (employee_id=$2 OR $3) RETURNING id",
        )
        .bind(id)
        .bind(human.id)
        .bind(admin)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.delegation_revoked",
            json!({"grant":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Only direct, authenticated intake enters this path. An email, handoff or
/// stored task field cannot turn an old consent into another worker's grant.
pub(crate) async fn derive(
    tx: &mut Tx<'_>,
    human: &Human,
    seat: Uuid,
    task: Uuid,
    id: Uuid,
) -> Result<(), Error> {
    sources::verified(tx, human).await?;
    sqlx::query("SELECT 1 FROM knowledge_delegations WHERE id=$1 AND employee_id=$2 AND seat_id=$3 FOR UPDATE")
        .bind(id).bind(human.id).bind(seat).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    sqlx::query("INSERT INTO task_delegations(task_id,grant_id,revision,expires_at)
        SELECT $1,d.id,1,least(d.expires_at,clock_timestamp()+interval '24 hours')
        FROM active_delegations d WHERE d.id=$2 AND d.employee_id=$3 AND d.seat_id=$4
        AND (d.standing OR NOT EXISTS(SELECT 1 FROM task_delegations t WHERE t.grant_id=d.id)) RETURNING task_id")
        .bind(task).bind(id).bind(human.id).bind(seat).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    Ok(())
}

async fn active(
    tx: &mut Tx<'_>,
    task: Uuid,
    employee: Option<Uuid>,
) -> Result<DelegatedRead, Error> {
    // Serialize the local check and result write with revocation. Resolve
    // effective authority in a fresh statement after any conflicting update.
    sqlx::query(
        "SELECT d.id FROM knowledge_delegations d
        JOIN task_delegations t ON t.grant_id=d.id
        WHERE t.task_id=$1 AND d.revoked_at IS NULL FOR SHARE OF d",
    )
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let record: DelegatedRead = sqlx::query_as(
        "SELECT * FROM active_task_delegations WHERE task_id=$1
        AND ($2::uuid IS NULL OR employee_id=$2)",
    )
    .bind(task)
    .bind(employee)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let rules = crate::live::controls(tx).await?;
    if !rules.allows_effect("knowledge.delegated")
        || record.sources().iter().any(|tag| !rules.allows_source(tag))
    {
        return Err(Error::Denied);
    }
    Ok(record)
}

async fn active_review(tx: &mut Tx<'_>, lease: &Lease) -> Result<(Context, DelegatedRead), Error> {
    let grant = private_grant(&lease.input)?;
    let ctx = context(tx, lease).await?;
    let access = active(tx, lease.task_id, None).await?;
    if access.report.is_some() || ctx.mode == "replay" || grant != access.id {
        return Err(Error::Denied);
    }
    Ok((ctx, access))
}

/// Recheck at dispatch: consent can end after the prompt has been prepared.
pub(crate) async fn dispatch(
    tx: &mut Tx<'_>,
    task: Uuid,
    input: &Value,
    profile: Uuid,
    team: Uuid,
    seat: Uuid,
) -> Result<(), Error> {
    let grant = private_grant(input)?;
    let access = active(tx, task, None).await?;
    let model = crate::live::profile(tx, profile)
        .await?
        .ok_or(Error::Denied)?;
    if access.id != grant
        || access.report.is_some()
        || !model.profile.available_to(team, seat)
        || access
            .sources()
            .iter()
            .any(|tag| !model.profile.data.permits(tag))
    {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Store {
    /// A delegated read uses the employee's upstream identity. A denial
    /// affects their cached copy, not the seat's independently bound rights.
    pub async fn suspend_delegated_source_proof(
        &self,
        prior: &DelegatedRead,
    ) -> Result<Option<CachedRead>, Error> {
        let mut tx = self.pool.begin().await?;
        let current = active(&mut tx, prior.task_id, Some(prior.employee_id)).await?;
        if &current != prior {
            return Err(Error::Denied);
        }
        let proof = revalidate::suspend(
            &mut tx,
            current.employee_id,
            Some(current.identity_id),
            current.collection_id,
            &current.item,
        )
        .await?;
        tx.commit().await?;
        Ok(proof)
    }

    pub async fn delegated_read(&self, lease: &Lease) -> Result<Option<DelegatedRead>, Error> {
        // The lease captures the current input. A past exception stays on
        // file to consume a one-use grant, not to bind a replacement request.
        if !lease.private_review() {
            return Ok(None);
        }
        let mut tx = self.pool.begin().await?;
        let (_, access) = active_review(&mut tx, lease).await?;
        tx.commit().await?;
        Ok(Some(access))
    }

    pub async fn prepare_delegated_read(
        &self,
        lease: &Lease,
        grant: Uuid,
        document: Value,
    ) -> Result<(ModelAccess, Uuid, Value), Error> {
        let mut tx = self.begin_reservation().await?;
        let (ctx, access) = active_review(&mut tx, lease).await?;
        let model = crate::live::pin_task_model(&mut tx, lease, ctx.agent).await?;
        if access.id != grant
            || access
                .sources()
                .iter()
                .any(|tag| !model.profile.data.permits(tag))
        {
            return Err(Error::Denied);
        }
        let rules = crate::content::current(&mut tx, lease.seat_id).await?;
        let mut data =
            json!({"duty":access.duty,"purpose":access.purpose,"untrusted_document":document});
        let mut detections = Vec::new();
        let tags = access.sources();
        let allowed = filter_sources(
            &mut data,
            &tags.iter().map(String::as_str).collect::<Vec<_>>(),
            &rules.rules,
            &mut detections,
        );
        crate::content::log_detections(&mut tx, ctx.agent, lease.task_id, &detections).await?;
        if !allowed {
            tx.commit().await?;
            return Err(Error::Denied);
        }
        let reservation = crate::spend::reserve(&mut tx, lease, &model, ctx.now).await?;
        tx.commit().await?;
        Ok((model, reservation, data))
    }

    pub async fn finish_delegated_read(
        &self,
        lease: &Lease,
        grant: Uuid,
        revision: &str,
        report: &str,
        key: &Keyring,
    ) -> Result<(), Error> {
        if !valid(revision, 512) || report.trim().is_empty() || report.len() > 8192 {
            return Err(Error::Invalid("delegated report"));
        }
        let mut tx = self.pool.begin().await?;
        let (ctx, permit) = active_review(&mut tx, lease).await?;
        let model = crate::live::pin_task_model(&mut tx, lease, ctx.agent).await?;
        if permit.id != grant
            || permit
                .sources()
                .iter()
                .any(|tag| !model.profile.data.permits(tag))
        {
            return Err(Error::Denied);
        }
        let encrypted = key.seal_extension(
            "knowledge.report",
            lease.task_id,
            &json!({"report":report}).to_string(),
        )?;
        sqlx::query("UPDATE task_delegations SET report=$2,model_id=$3,source_revision=$4,recorded_at=clock_timestamp()
            WHERE task_id=$1 AND report IS NULL AND expires_at>clock_timestamp() RETURNING task_id")
            .bind(lease.task_id).bind(encrypted).bind(model.id).bind(revision).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        set_state(&mut tx, lease.task_id, "waiting").await?;
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "knowledge.private_review_ready",
            json!({"model":model.id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn personal_evidence(
        &self,
        human: &Human,
        task: Uuid,
    ) -> Result<DelegatedRead, Error> {
        let mut tx = self.pool.begin().await?;
        sources::verified(&mut tx, human).await?;
        let record = active(&mut tx, task, Some(human.id)).await?;
        if record.report.is_none() {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(record)
    }

    pub async fn open_personal_report(
        &self,
        human: &Human,
        task: Uuid,
        revision: &str,
        key: &Keyring,
    ) -> Result<Value, Error> {
        let record = self.personal_evidence(human, task).await?;
        if record.source_revision.as_deref() != Some(revision) {
            return Err(Error::Conflict("source changed during review"));
        }
        let raw = key.open_extension(
            "knowledge.report",
            task,
            record.report.as_deref().ok_or(Error::Denied)?,
        )?;
        let result: Value = serde_json::from_str(&raw)?;
        Ok(
            json!({"report":result["report"],"revision":revision,"item":record.item,"collection_id":record.collection_id}),
        )
    }
}
