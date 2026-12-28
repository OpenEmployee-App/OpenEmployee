use std::collections::BTreeSet;

use openemployee_domain::content::{Detection, SourceRule};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};

#[derive(Serialize, FromRow)]
pub struct SourceRules {
    pub revision: i64,
    pub rules: Json<Vec<SourceRule>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateSources {
    pub expected_revision: i64,
    pub rules: Vec<SourceRule>,
}

pub(crate) async fn current(tx: &mut Tx<'_>, seat: Uuid) -> Result<SourceRules, Error> {
    Ok(
        sqlx::query_as("SELECT revision,rules FROM source_rule_sets WHERE seat_id=$1")
            .bind(seat)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_else(|| SourceRules {
                revision: 0,
                rules: Json(Vec::new()),
            }),
    )
}

async fn authorize(tx: &mut Tx<'_>, human: &Human, seat: Uuid) -> Result<(), Error> {
    let kind = current_human(tx, human).await?;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(seat)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
    let owner:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2 AND role='owner')")
        .bind(team).bind(human.id).fetch_one(&mut **tx).await?;
    if kind != "admin" && !owner {
        return Err(Error::NotFound);
    }
    Ok(())
}

pub(crate) async fn log_detections(
    tx: &mut Tx<'_>,
    actor: Uuid,
    task: Uuid,
    matches: &[Detection],
) -> Result<(), Error> {
    if !matches.is_empty() {
        let bounded = &matches[..matches.len().min(64)];
        log(
            tx,
            actor,
            Some(task),
            "content.detected",
            json!({"detections":bounded,"total":matches.len()}),
        )
        .await?;
    }
    Ok(())
}

impl Store {
    pub async fn source_rules(&self, human: &Human, seat: Uuid) -> Result<SourceRules, Error> {
        let mut tx = self.pool.begin().await?;
        authorize(&mut tx, human, seat).await?;
        let rules = current(&mut tx, seat).await?;
        tx.commit().await?;
        Ok(rules)
    }

    pub async fn set_source_rules(
        &self,
        human: &Human,
        seat: Uuid,
        input: UpdateSources,
    ) -> Result<SourceRules, Error> {
        if input.rules.len() > 32
            || input
                .rules
                .iter()
                .map(|r| &r.id)
                .collect::<BTreeSet<_>>()
                .len()
                != input.rules.len()
        {
            return Err(Error::Invalid("source rule set"));
        }
        for rule in &input.rules {
            rule.validate()?;
        }
        let mut tx = self.pool.begin().await?;
        authorize(&mut tx, human, seat).await?;
        let current = current(&mut tx, seat).await?;
        if current.revision != input.expected_revision {
            return Err(Error::Conflict("source rules changed"));
        }
        let new = current
            .revision
            .checked_add(1)
            .ok_or(Error::Conflict("source revision exhausted"))?;
        sqlx::query(
            "INSERT INTO source_rule_sets VALUES($1,$2,$3)
            ON CONFLICT(seat_id) DO UPDATE SET revision=excluded.revision,rules=excluded.rules",
        )
        .bind(seat)
        .bind(new)
        .bind(Json(&input.rules))
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            None,
            "content.rules_changed",
            json!({"seat":seat,"revision":new}),
        )
        .await?;
        tx.commit().await?;
        Ok(SourceRules {
            revision: new,
            rules: Json(input.rules),
        })
    }
}
