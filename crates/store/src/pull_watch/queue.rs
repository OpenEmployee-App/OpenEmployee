use super::*;

pub struct SecurityReviewPermit {
    pub model: ModelAccess,
    pub reservation: Uuid,
}

pub enum SecurityReviewPreparation {
    Ready(Box<SecurityReviewPermit>),
    Existing,
    SourcePolicy,
    Budget,
    Unavailable,
}

pub struct Inspection {
    pub watch_id: Uuid,
    pub seat_id: Uuid,
    pub number: i32,
    pub repository_id: String,
    pub policy: DeliveryPolicy,
    pub announced_head: Option<String>,
    pub pull_id: Option<String>,
    token: Uuid,
    generation: i64,
    revision: i64,
}

pub enum Outcome {
    Unavailable,
    RateLimited(i32),
    Refused,
    Draft,
    Changed,
    Fork,
    WrongTarget,
    Unsupported,
    Closed,
    Pending,
    Evidence(Value),
}

pub struct Reading {
    pub head: Option<String>,
    pub pull_id: Option<String>,
    pub outcome: Outcome,
    pub security: Option<SecurityResult>,
}

pub struct SecurityResult {
    pub head: String,
    pub state: &'static str,
    pub report: Option<Value>,
}

async fn current(tx: &mut Tx<'_>, job: &Inspection) -> Result<Watch, Error> {
    let watch = locked(tx, job.watch_id).await?;
    if watch.paused
        || watch.revision != job.revision
        || watch.seat_id != job.seat_id
        || watch.repository_id != job.repository_id
        || watch.repository != job.policy.repository
    {
        return Err(Error::Denied);
    }
    sqlx::query(
        "SELECT 1 FROM github_pull_reviews WHERE watch_id=$1 AND number=$2
        AND lease=$3 AND generation=$4 AND lease_until>clock_timestamp()
        AND announced_head IS NOT DISTINCT FROM $5 AND pull_id IS NOT DISTINCT FROM $6 FOR SHARE",
    )
    .bind(job.watch_id)
    .bind(job.number)
    .bind(job.token)
    .bind(job.generation)
    .bind(&job.announced_head)
    .bind(&job.pull_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict("pull inspection superseded"))?;
    Ok(watch)
}

impl Store {
    pub async fn claim_pull_review(&self) -> Result<Option<Inspection>, Error> {
        let mut tx = self.postgres().begin().await?;
        let rules = controls(&mut tx).await?;
        let Some(denied) = queue_exclusions(&rules) else {
            return Ok(None);
        };
        let candidate:Option<(Uuid,i32)>=sqlx::query_as(
            "SELECT j.watch_id,j.number FROM github_pull_reviews j
             JOIN github_pull_watches w ON w.id=j.watch_id
             JOIN github_pull_authority a ON a.id=w.id
             JOIN seats s ON s.id=w.seat_id
             WHERE a.authorized AND NOT a.paused AND j.next_check_at<=clock_timestamp()
               AND NOT ('connection.'||replace(w.connection_id::text,'-','')=ANY($1))
               AND NOT EXISTS(SELECT 1 FROM leases l WHERE l.seat_id=w.seat_id)
               AND NOT EXISTS(SELECT 1 FROM meeting_reservations m WHERE m.seat_id=w.seat_id)
               AND NOT EXISTS(SELECT 1 FROM github_pull_watches other JOIN github_pull_reviews busy ON busy.watch_id=other.id
                  WHERE other.seat_id=w.seat_id AND busy.lease IS NOT NULL AND busy.lease_until>clock_timestamp())
             ORDER BY j.next_check_at,j.watch_id,j.number LIMIT 1 FOR UPDATE OF s,w,j SKIP LOCKED")
             .bind(denied).fetch_optional(&mut *tx).await?;
        let Some((id, number)) = candidate else {
            tx.commit().await?;
            return Ok(None);
        };
        let w = locked(&mut tx, id).await?;
        crate::study::interrupt(&mut tx, w.seat_id).await?;
        let token = Uuid::new_v4();
        let (generation, announced_head, pull_id): (i64, Option<String>, Option<String>) =
            sqlx::query_as(
                "UPDATE github_pull_reviews SET state='reading',lease=$3,
                lease_until=statement_timestamp()+interval '2 minutes',
                next_check_at=statement_timestamp()+interval '2 minutes',reason=NULL,evidence=NULL
             WHERE watch_id=$1 AND number=$2 RETURNING generation,announced_head,pull_id",
            )
            .bind(id)
            .bind(number)
            .bind(token)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(Inspection {
            watch_id: id,
            number,
            seat_id: w.seat_id,
            policy: w.policy(number),
            repository_id: w.repository_id,
            announced_head,
            pull_id,
            token,
            generation,
            revision: w.revision,
        }))
    }

    pub async fn pull_review_access(&self, job: &Inspection) -> Result<OperationAccess, Error> {
        let mut tx = self.postgres().begin().await?;
        let w = current(&mut tx, job).await?;
        let (conn, repo) = endpoint(&mut tx, w.connection_id, w.team_id).await?;
        if repo != w.repository {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(conn)
    }

    pub async fn prepare_security_review(
        &self,
        job: &Inspection,
        head: &str,
    ) -> Result<SecurityReviewPreparation, Error> {
        if head.len() != 40 || !git_object(head) {
            return Err(Error::Invalid("security review head"));
        }
        let mut tx = self.begin_reservation().await?;
        let watch = current(&mut tx, job).await?;
        let completed: bool = sqlx::query_scalar(
            "SELECT security_state IN ('complete','manual') AND security_head=$3
             FROM github_pull_reviews WHERE watch_id=$1 AND number=$2",
        )
        .bind(job.watch_id)
        .bind(job.number)
        .bind(head)
        .fetch_one(&mut *tx)
        .await?;
        if completed {
            tx.commit().await?;
            return Ok(SecurityReviewPreparation::Existing);
        }

        let seat: Option<(Uuid, Uuid, Option<Uuid>)> = sqlx::query_as(
            "SELECT principal_id,team_id,primary_model FROM seats WHERE id=$1 AND primary_model IS NOT NULL
             AND NOT paused AND mode IN ('supervised','autonomous')",
        )
        .bind(job.seat_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((worker, team, Some(model_id))) = seat else {
            tx.commit().await?;
            return Ok(SecurityReviewPreparation::Unavailable);
        };
        let rules = controls(&mut tx).await?;
        let source = format!("connection.{}", watch.connection_id.simple());
        let sources = ["github.pull.diff", source.as_str()];
        let Some(model) = crate::live::profile(&mut tx, model_id).await? else {
            tx.commit().await?;
            return Ok(SecurityReviewPreparation::Unavailable);
        };
        if !model.profile.available_to(team, job.seat_id)
            || !rules.allows_effect("model.security_review")
            || rules.require_review.contains("model.security_review")
            || sources
                .iter()
                .any(|tag| !rules.allows_source(tag) || !model.profile.data.permits(tag))
        {
            tx.commit().await?;
            return Ok(SecurityReviewPreparation::SourcePolicy);
        }
        let Some(cost) = model.profile.max_call_micros else {
            tx.commit().await?;
            return Ok(SecurityReviewPreparation::Budget);
        };
        let Some(company): Option<i64> = sqlx::query_scalar(
            "SELECT daily_ceiling FROM company_spend WHERE singleton FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            tx.commit().await?;
            return Ok(SecurityReviewPreparation::Budget);
        };
        let Some(seat_limit): Option<i64> =
            sqlx::query_scalar("SELECT daily_ceiling FROM seat_spend WHERE seat_id=$1 FOR SHARE")
                .bind(job.seat_id)
                .fetch_optional(&mut *tx)
                .await?
        else {
            tx.commit().await?;
            return Ok(SecurityReviewPreparation::Budget);
        };
        let day: chrono::NaiveDate =
            sqlx::query_scalar("SELECT (clock_timestamp() AT TIME ZONE 'UTC')::date")
                .fetch_one(&mut *tx)
                .await?;
        let seat_used: i64 = sqlx::query_scalar(
            "SELECT coalesce(sum(ceiling_micros),0)::bigint FROM worker_model_reservations
             WHERE seat_id=$1 AND day=$2",
        )
        .bind(job.seat_id)
        .bind(day)
        .fetch_one(&mut *tx)
        .await?;
        if seat_used.saturating_add(cost) > seat_limit
            || crate::spend::company_reserved(&mut tx, day)
                .await?
                .saturating_add(cost)
                > company
        {
            tx.commit().await?;
            return Ok(SecurityReviewPreparation::Budget);
        }

        let reservation = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO processing_reservations
             (id,profile_id,operator_id,team_id,seat_id,request_id,purpose,sources,day,ceiling_micros,
              review_watch_id,review_number,review_head,review_generation,review_lease)
             VALUES($1,$2,$3,$4,$5,$6,'security_review',$7,$8,$9,$10,$11,$12,$13,$14)",
        )
        .bind(reservation)
        .bind(model.id)
        .bind(worker)
        .bind(team)
        .bind(job.seat_id)
        .bind(job.token)
        .bind(vec![sources[0].to_string(), sources[1].to_string()])
        .bind(day)
        .bind(cost)
        .bind(job.watch_id)
        .bind(job.number)
        .bind(head)
        .bind(job.generation)
        .bind(job.token)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(SecurityReviewPreparation::Ready(Box::new(
            SecurityReviewPermit { model, reservation },
        )))
    }

    pub async fn security_review_due(&self, job: &Inspection, head: &str) -> Result<bool, Error> {
        let mut tx = self.postgres().begin().await?;
        current(&mut tx, job).await?;
        let due: bool = sqlx::query_scalar(
            "SELECT NOT (security_state IN ('complete','manual') AND security_head=$3)
             FROM github_pull_reviews WHERE watch_id=$1 AND number=$2",
        )
        .bind(job.watch_id)
        .bind(job.number)
        .bind(head)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(due)
    }

    pub(crate) async fn dispatch_security_review(
        tx: &mut Tx<'_>,
        reservation: Uuid,
        profile: Uuid,
    ) -> Result<(), Error> {
        #[derive(FromRow)]
        struct ReviewCall {
            operator_id: Uuid,
            team_id: Uuid,
            seat_id: Uuid,
            sources: Vec<String>,
            connection_id: Uuid,
            head: String,
        }
        let call: ReviewCall = sqlx::query_as(
            "SELECT r.operator_id,r.team_id,r.seat_id,r.sources,r.review_head AS head,w.connection_id
             FROM processing_reservations r
             JOIN github_pull_watches w ON w.id=r.review_watch_id AND w.seat_id=r.seat_id AND w.team_id=r.team_id
             JOIN github_pull_reviews j ON j.watch_id=r.review_watch_id AND j.number=r.review_number
             JOIN github_pull_authority a ON a.id=w.id
             JOIN seats s ON s.id=r.seat_id AND s.principal_id=r.operator_id AND s.team_id=r.team_id
             WHERE r.id=$1 AND r.profile_id=$2 AND r.purpose='security_review'
               AND r.day=(clock_timestamp() AT TIME ZONE 'UTC')::date
               AND r.reserved_at>clock_timestamp()-interval '2 minutes'
               AND r.review_generation=j.generation AND r.review_lease=j.lease
               AND (r.review_head=j.announced_head OR j.announced_head IS NULL)
               AND j.lease_until>clock_timestamp() AND s.primary_model=r.profile_id
               AND NOT s.paused AND s.mode IN ('supervised','autonomous')
               AND a.authorized AND NOT a.paused
             FOR SHARE OF r,w,j,s",
        )
        .bind(reservation)
        .bind(profile)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        let rules = controls(tx).await?;
        let connection_source = format!("connection.{}", call.connection_id.simple());
        if call.sources.len() != 2
            || call.sources[0] != "github.pull.diff"
            || call.sources[1] != connection_source
            || !rules.allows_effect("model.security_review")
            || rules.require_review.contains("model.security_review")
            || call
                .sources
                .iter()
                .any(|source| !rules.allows_source(source))
        {
            return Err(Error::Denied);
        }
        let model = crate::live::profile(tx, profile)
            .await?
            .ok_or(Error::Denied)?;
        if !model.profile.available_to(call.team_id, call.seat_id)
            || call
                .sources
                .iter()
                .any(|source| !model.profile.data.permits(source))
            || call.operator_id.is_nil()
            || call.head.len() != 40
            || !git_object(&call.head)
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub async fn finish_pull_review(&self, job: &Inspection, read: Reading) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        let watch = current(&mut tx, job).await?;
        let mut evidence = None;
        if read
            .head
            .as_deref()
            .is_some_and(|h| h.len() != 40 || !git_object(h))
            || read.pull_id.as_deref().is_some_and(|id| {
                !github::node_id(id) || job.pull_id.as_deref().is_some_and(|prior| prior != id)
            })
        {
            return Err(Error::Invalid("pull identity"));
        }
        let (state, reason, delay): (&str, Option<&str>, Option<i32>) = match read.outcome {
            Outcome::Unavailable => ("unavailable", Some("provider_unavailable"), Some(60)),
            Outcome::RateLimited(wait) => (
                "unavailable",
                Some("provider_throttled"),
                Some(wait.clamp(60, 86_400)),
            ),
            Outcome::Refused => ("unavailable", Some("provider_refused"), None),
            Outcome::Draft => ("pending", Some("draft"), Some(120)),
            Outcome::Changed => ("pending", Some("head_changed"), Some(30)),
            Outcome::Unsupported => ("unsupported", Some("incomplete_evidence"), Some(900)),
            Outcome::WrongTarget => ("unsupported", Some("target_changed"), Some(900)),
            Outcome::Fork => ("fork", Some("different_head_repository"), Some(900)),
            Outcome::Closed => ("closed", None, None),
            Outcome::Pending => ("pending", Some("checks_pending"), Some(120)),
            Outcome::Evidence(value) => {
                if read.pull_id.is_none()
                    || read.head.is_none()
                    || value["head"] != json!(read.head)
                    || job.announced_head.is_some() && read.head != job.announced_head
                {
                    return Err(Error::Conflict("pull head changed"));
                }
                let blockers = crate::workspace::delivery::github_policy_checks(
                    &watch.policy(job.number),
                    &value,
                )?;
                let status = if blockers.is_empty() {
                    ("passed", None, Some(240))
                } else if value["github"]["checks"].as_array().is_some_and(|rows| {
                    rows.iter()
                        .any(|c| matches!(c["state"].as_str(), Some("pending" | "missing")))
                }) {
                    ("pending", Some("checks_pending"), Some(120))
                } else {
                    ("blocked", Some(blockers[0]), Some(240))
                };
                evidence = Some(value);
                status
            }
        };
        // Synchronize notices can arrive in reverse order. The first
        // contradictory REST read never passes: it pins a new candidate
        // which needs a second, independent REST/GraphQL/REST inspection.
        let security = read.security.filter(|result| {
            !matches!(reason, Some("head_changed" | "provider_refused"))
                && read.head.as_ref() == Some(&result.head)
        });
        if security.as_ref().is_some_and(|result| {
            !matches!(result.state, "complete" | "manual" | "unavailable")
                || result.head.len() != 40
                || !git_object(&result.head)
                || result.state == "complete" && result.report.is_none()
        }) {
            return Err(Error::Invalid("security review result"));
        }
        sqlx::query("UPDATE github_pull_reviews SET state=$5,reason=$6,evidence=$7,head=coalesce($8,head),
             security_state=CASE WHEN $11 THEN $12 WHEN $6 IN ('head_changed','provider_refused') THEN 'pending' ELSE security_state END,
             security_head=CASE WHEN $11 THEN $13 WHEN $6 IN ('head_changed','provider_refused') THEN NULL ELSE security_head END,
             security_report=CASE WHEN $11 THEN $14 WHEN $6 IN ('head_changed','provider_refused') THEN NULL ELSE security_report END,
             security_checked_at=CASE WHEN $11 THEN clock_timestamp() WHEN $6 IN ('head_changed','provider_refused') THEN NULL ELSE security_checked_at END,
             pull_id=coalesce(pull_id,$9),announced_head=CASE WHEN $6='head_changed' THEN $8
                 WHEN $8 IS NOT NULL AND $5<>'unavailable' THEN NULL ELSE announced_head END,
             checked_at=clock_timestamp(),lease=NULL,lease_until=NULL,
             failures=CASE WHEN $5='unavailable' THEN failures+1 ELSE 0 END,
             next_check_at=CASE WHEN $5='unavailable' AND (failures>=5 OR $6='provider_refused') THEN NULL
                 WHEN $5='unavailable' THEN clock_timestamp()+make_interval(secs=>greatest($10::int,60*(1<<least(failures,5))))
                 WHEN $10::int IS NOT NULL THEN clock_timestamp()+make_interval(secs=>$10) END
             WHERE watch_id=$1 AND number=$2 AND lease=$3 AND generation=$4 AND lease_until>clock_timestamp() RETURNING number")
            .bind(job.watch_id).bind(job.number).bind(job.token).bind(job.generation)
            .bind(state).bind(reason).bind(evidence).bind(read.head).bind(read.pull_id).bind(delay)
            .bind(security.is_some()).bind(security.as_ref().map_or("unavailable",|r|r.state))
            .bind(security.as_ref().map(|r|r.head.as_str())).bind(security.and_then(|r|r.report))
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("pull inspection superseded"))?;
        tx.commit().await?;
        Ok(())
    }
}
