//! A calculation signs off identified source spans, not numbers supplied by a model.
use super::*;
use openemployee_domain::{
    calculation::{
        Formula, MAX_INPUTS, Number, ResultValue, complete_numbers, numbers, table_cells,
    },
    canonical_json, sha256,
};
use sqlx::types::Json;
use std::collections::{BTreeMap, BTreeSet};

mod columns;
pub(crate) mod handoff;
mod units;
pub use units::OutputUnit;
#[cfg(test)]
mod notation;
pub use columns::Column;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub citation_id: Uuid,
    pub offset: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Specification {
    pub inputs: Vec<Selection>,
    pub formula: Formula,
    /// A declared unit describes the explicit arithmetic; it never scales it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_unit: Option<OutputUnit>,
    /// Every passage a processor saw, including context not used as an operand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manifests: Vec<Uuid>,
    /// First rows deliberately included for column context, not arithmetic.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub column_rows: Vec<Uuid>,
}

#[derive(Serialize)]
pub struct EvidenceRow {
    pub passage: KnowledgeHit,
    pub numbers: Vec<Number>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub cells: BTreeMap<usize, String>,
}

impl EvidenceRow {
    fn new(passage: KnowledgeHit) -> Self {
        let complete: Vec<_> = complete_numbers(&passage.excerpt).collect();
        let incomplete = complete.len() != numbers(&passage.excerpt).len();
        let numbers = complete;
        let mut cells = BTreeMap::new();
        if let Some(grid) = table_cells(&passage.locator, &passage.excerpt) {
            for (i, number) in numbers.iter().enumerate() {
                if let Some(cell) = grid.iter().find(|c| c.contains(number)) {
                    cells.insert(i, cell.address.clone());
                }
            }
        }
        Self {
            passage,
            numbers,
            incomplete,
            cells,
        }
    }
}

#[derive(Serialize)]
pub struct Selected {
    pub passage: KnowledgeHit,
    pub number: Number,
}

#[derive(Serialize)]
pub struct Review {
    pub id: Uuid,
    pub principal_id: Uuid,
    pub expires_at: DateTime<Utc>,
    pub specification: Specification,
    pub evidence: Vec<Selected>,
    // Derived from the verified source; keeping labels out of Selected
    // preserves existing review and receipt digests.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub cells: BTreeMap<usize, String>,
    pub digest: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub columns: BTreeMap<usize, Column>,
    /// Recomputed from current operands. Receipts use their own verified steps.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub preview_steps: Vec<ResultValue>,
}

#[derive(Serialize)]
pub struct Proof {
    pub review: Review,
    pub approved_at: DateTime<Utc>,
    pub steps: Vec<ResultValue>,
    pub digest: String,
}

#[derive(FromRow)]
struct Saved {
    specification: Json<Specification>,
    proposal_digest: String,
    expires_at: DateTime<Utc>,
    approved_at: Option<DateTime<Utc>>,
    receipt_digest: Option<String>,
}

fn hash(input: &impl Serialize) -> Result<String, Error> {
    Ok(sha256(&canonical_json(&serde_json::to_value(input)?)))
}

impl Specification {
    fn references(&self) -> Result<Vec<Uuid>, Error> {
        if let Some(unit) = self.output_unit {
            unit.check(&self.formula)?;
        }
        if !(1..=MAX_INPUTS).contains(&self.inputs.len())
            || self.inputs.iter().collect::<BTreeSet<_>>().len() != self.inputs.len()
            || self.column_rows.len() > self.inputs.len()
            || self.column_rows.iter().collect::<BTreeSet<_>>().len() != self.column_rows.len()
        {
            return Err(Error::Invalid("calculation inputs"));
        }
        Ok(self
            .inputs
            .iter()
            .map(|s| s.citation_id)
            .chain(self.column_rows.iter().copied())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect())
    }

    fn select(&self, rows: Vec<KnowledgeHit>, historical: bool) -> Result<Vec<Selected>, Error> {
        let values = rows
            .into_iter()
            .map(|p| {
                let mut tokens = numbers(&p.excerpt)
                    .into_iter()
                    .map(|n| (n.offset, n))
                    .collect::<BTreeMap<_, _>>();
                if !historical && p.excerpt.contains(['%', '(']) {
                    // A complete rate can replace the bare value at the same
                    // offset. A debit can start earlier, at its opening bracket.
                    // Preserve old offsets only for signed receipt verification;
                    // check_quantities rejects fragments on new work.
                    tokens.extend(complete_numbers(&p.excerpt).map(|n| (n.offset, n)));
                }
                (p.citation_id, (tokens, p))
            })
            .collect::<BTreeMap<_, _>>();
        self.inputs
            .iter()
            .map(|selection| {
                let (tokens, passage) =
                    values.get(&selection.citation_id).ok_or(Error::NotFound)?;
                let number = tokens
                    .get(&selection.offset)
                    .ok_or(Error::Invalid("the selected value is not a source number"))?
                    .clone();
                Ok(Selected {
                    passage: passage.clone(),
                    number,
                })
            })
            .collect()
    }
}

impl Review {
    // A historical receipt must still reopen, including its original digest.
    // No new sign-off or worker assignment may rely on a fragment.
    fn check_quantities(&self) -> Result<(), Error> {
        for entry in &self.evidence {
            if !complete_numbers(&entry.passage.excerpt).any(|n| n == entry.number) {
                return Err(Error::Invalid("select a complete source quantity"));
            }
        }
        Ok(())
    }

    fn compute(&self) -> Result<Vec<ResultValue>, Error> {
        let operands = self
            .evidence
            .iter()
            .map(|s| s.number.clone())
            .collect::<Vec<_>>();
        Ok(self.specification.formula.evaluate(&operands)?)
    }

    fn proof(self, approved_at: DateTime<Utc>) -> Result<Proof, Error> {
        let steps = self.compute()?;
        let digest = hash(&(
            "openemployee.calculation.receipt.v1",
            &self.digest,
            approved_at,
            &steps,
        ))?;
        Ok(Proof {
            review: self,
            approved_at,
            steps,
            digest,
        })
    }
}

async fn resolve(
    tx: &mut Tx<'_>,
    human: &Human,
    id: Uuid,
    specification: Specification,
    expires_at: DateTime<Utc>,
) -> Result<Review, Error> {
    resolve_spans(tx, human, id, specification, expires_at, false).await
}

async fn resolve_spans(
    tx: &mut Tx<'_>,
    human: &Human,
    id: Uuid,
    specification: Specification,
    expires_at: DateTime<Utc>,
    historical: bool,
) -> Result<Review, Error> {
    let ids = specification.references()?;
    if !specification.manifests.is_empty() {
        if specification.manifests.len() > 3 {
            return Err(Error::Invalid("calculation context"));
        }
        let count: i64 = sqlx::query_scalar(
            "WITH allowed AS (
                SELECT e.id, e.count, k.citation_id
                FROM knowledge_evidence e JOIN knowledge_dependencies k ON e.id=k.evidence_id
                JOIN readable_passages p ON p.citation_id=k.citation_id AND p.principal_id=e.principal_id
                    AND p.binding=k.binding AND p.generation=k.generation AND p.digest=k.digest
                    AND (p.precedence->>'decision_id')::uuid IS NOT DISTINCT FROM k.precedence_id
                WHERE e.id=ANY($1) AND e.principal_id=$2
            ), complete AS (SELECT id FROM allowed GROUP BY id,count HAVING count(*)=count)
            SELECT count(*) FROM complete WHERE NOT EXISTS(
                SELECT 1 FROM unnest($3::uuid[]) selected(id)
                WHERE NOT EXISTS(SELECT 1 FROM allowed WHERE citation_id=selected.id)
            )"
        ).bind(&specification.manifests).bind(human.id).bind(&ids).fetch_one(&mut **tx).await?;
        if count as usize != specification.manifests.len() {
            return Err(Error::NotFound);
        }
    }
    let rows: Vec<KnowledgeHit> = sqlx::query_as(
        "SELECT *,content excerpt FROM readable_passages
        WHERE principal_id=$1 AND citation_id=ANY($2)",
    )
    .bind(human.id)
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() != ids.len() {
        return Err(Error::NotFound);
    }
    let columns = columns::resolve(&specification, &rows)?;
    let evidence = specification.select(rows, historical)?;
    let digest = hash(&(
        "openemployee.calculation.review.v1",
        id,
        human.id,
        expires_at,
        &specification,
        &evidence,
    ))?;
    let digest = if columns.is_empty() {
        digest
    } else {
        hash(&("openemployee.calculation.columns.v1", &digest, &columns))?
    };
    let cells = evidence
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| {
            let row = table_cells(&entry.passage.locator, &entry.passage.excerpt)?;
            Some((
                i,
                row.into_iter().find(|c| c.contains(&entry.number))?.address,
            ))
        })
        .collect();
    Ok(Review {
        id,
        principal_id: human.id,
        expires_at,
        specification,
        evidence,
        cells,
        columns,
        digest,
        preview_steps: Vec::new(),
    })
}

impl Store {
    /// Expand only the authorized current object containing the supplied citation.
    pub async fn calculation_rows(
        &self,
        human: &Human,
        citation: Uuid,
        after: Option<i32>,
        exact: bool,
    ) -> Result<serde_json::Value, Error> {
        let (passages, next) = self
            .calculation_passages(human, citation, after, exact)
            .await?;
        let rows = passages
            .into_iter()
            .map(EvidenceRow::new)
            .collect::<Vec<_>>();
        Ok(json!({"rows":rows,"next":next}))
    }

    /// Local table questions and the manual picker use the same page of
    /// readable evidence. A truncated page cannot prove a unique match.
    pub async fn calculation_passages(
        &self,
        human: &Human,
        citation: Uuid,
        after: Option<i32>,
        exact: bool,
    ) -> Result<(Vec<KnowledgeHit>, Option<i32>), Error> {
        let mut tx = self.pool.begin().await?;
        session(&mut tx, human).await?;
        let anchor = search::resolve(&mut tx, human.id, citation).await?;
        if exact {
            if after.is_some() {
                return Err(Error::Invalid("exact passage has no page offset"));
            }
            tx.commit().await?;
            return Ok((vec![anchor], None));
        }
        let rows: Vec<KnowledgeHit> = sqlx::query_as(
            "SELECT *,content excerpt FROM readable_passages
            WHERE principal_id=$1 AND object_id=$2 AND revision=$3 AND binding=$4
            AND generation=$5 AND ordinal>$6 ORDER BY ordinal LIMIT 65",
        )
        .bind(human.id)
        .bind(anchor.object_id)
        .bind(anchor.revision)
        .bind(anchor.binding)
        .bind(anchor.generation)
        .bind(after.unwrap_or(-1))
        .fetch_all(&mut *tx)
        .await?;
        let next = (rows.len() == 65).then(|| after.unwrap_or(-1) + 64);
        tx.commit().await?;
        Ok((rows.into_iter().take(64).collect(), next))
    }

    pub async fn preview_calculation(
        &self,
        human: &Human,
        id: Uuid,
        specification: Specification,
    ) -> Result<Review, Error> {
        if id.is_nil() {
            return Err(Error::Invalid("request ID"));
        }
        let mut tx = self.pool.begin().await?;
        session(&mut tx, human).await?;
        let expires_at = sqlx::query_scalar(
            "SELECT coalesce((SELECT expires_at FROM knowledge_calculations
            WHERE id=$1 AND principal_id=$2),clock_timestamp()+interval '15 minutes')",
        )
        .bind(id)
        .bind(human.id)
        .fetch_one(&mut *tx)
        .await?;
        let mut review = resolve(&mut tx, human, id, specification, expires_at).await?;
        review.check_quantities()?;
        review.preview_steps = review.compute()?;
        sqlx::query("INSERT INTO knowledge_calculations AS k(id,principal_id,specification,proposal_digest,expires_at)
            VALUES ($1,$2,$3,$4,$5) ON CONFLICT(id) DO UPDATE SET id=k.id
            WHERE k.principal_id=$2 AND k.proposal_digest=$4 AND k.approved_at IS NULL AND k.expires_at>clock_timestamp()
            RETURNING id")
            .bind(id).bind(human.id).bind(Json(&review.specification)).bind(&review.digest).bind(expires_at)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("calculation request changed or expired"))?;
        tx.commit().await?;
        Ok(review)
    }

    pub async fn approve_calculation(
        &self,
        human: &Human,
        id: Uuid,
        digest: &str,
    ) -> Result<Proof, Error> {
        self.checked_calculation(human, id, Some(digest)).await
    }

    pub async fn calculation_proof(&self, human: &Human, id: Uuid) -> Result<Proof, Error> {
        self.checked_calculation(human, id, None).await
    }

    async fn checked_calculation(
        &self,
        human: &Human,
        id: Uuid,
        confirmation: Option<&str>,
    ) -> Result<Proof, Error> {
        let mut tx = self.pool.begin().await?;
        session(&mut tx, human).await?;
        let saved: Saved = sqlx::query_as(
            "SELECT * FROM knowledge_calculations
            WHERE id=$1 AND principal_id=$2 FOR UPDATE",
        )
        .bind(id)
        .bind(human.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if confirmation.is_some_and(|d| d != saved.proposal_digest) {
            return Err(Error::Conflict("calculation confirmation changed"));
        }
        let mut review =
            resolve(&mut tx, human, id, saved.specification.0, saved.expires_at).await?;
        // A receipt predating complete spaced rates may have used the bare
        // number. Reopen only an already signed digest; never approve or
        // hand off that old interpretation as a fresh calculation.
        let historical = saved.approved_at.is_some() && review.digest != saved.proposal_digest;
        if historical {
            review = resolve_spans(
                &mut tx,
                human,
                id,
                review.specification,
                saved.expires_at,
                true,
            )
            .await?;
        }
        if review.digest != saved.proposal_digest {
            return Err(Error::Conflict(
                "evidence changed; review the current sources",
            ));
        }
        let proof = if let Some(at) = saved.approved_at {
            let proof = review.proof(at)?;
            if saved.receipt_digest.as_ref() != Some(&proof.digest) {
                return Err(Error::Conflict("calculation integrity check failed"));
            }
            proof
        } else {
            confirmation.ok_or(Error::NotFound)?;
            review.check_quantities()?;
            let at = sqlx::query_scalar("SELECT clock_timestamp() WHERE clock_timestamp()<$1")
                .bind(review.expires_at)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::Conflict("calculation review expired"))?;
            let proof = review.proof(at)?;
            sqlx::query(
                "UPDATE knowledge_calculations SET approved_at=$2,receipt_digest=$3 WHERE id=$1",
            )
            .bind(id)
            .bind(at)
            .bind(&proof.digest)
            .execute(&mut *tx)
            .await?;
            log(
                &mut tx,
                human.id,
                None,
                "knowledge.calculation_confirmed",
                json!({"id":id,"digest":proof.digest}),
            )
            .await?;
            proof
        };
        // Calculation can outlast a short-lived source grant. Check the
        // full projection again, including binding, generation and expiry.
        let final_review = resolve_spans(
            &mut tx,
            human,
            id,
            proof.review.specification.clone(),
            saved.expires_at,
            historical,
        )
        .await?;
        if final_review.digest != proof.review.digest {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(proof)
    }

    pub async fn recent_calculations(&self, human: &Human) -> Result<serde_json::Value, Error> {
        let mut tx = self.pool.begin().await?;
        session(&mut tx, human).await?;
        let records:Vec<(Uuid,DateTime<Utc>)>=sqlx::query_as("SELECT id,approved_at FROM knowledge_calculations
             WHERE principal_id=$1 AND approved_at IS NOT NULL ORDER BY approved_at DESC,id LIMIT 25")
             .bind(human.id).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(
            json!({"items":records.iter().map(|(id,at)|json!({"id":id,"approved_at":at})).collect::<Vec<_>>()}),
        )
    }
}
