//! Single-editor corrections to already reviewed guidance. All structural
//! changes, including restores, create a new entry namespace.
use super::*;
use openemployee_domain::{canonical_json, sha256};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const CHANGED: &str = "This handbook or your access changed. Reload and review the entry again.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Correction {
    pub expected_revision: i64,
    pub review: String,
    pub entry_id: String,
    pub guidance: String,
}

impl Edition {
    fn anchor(&self) -> Uuid {
        self.correction_anchor.unwrap_or(self.id)
    }

    fn entry_id(&self, ordinal: usize) -> Option<String> {
        let entry = self.entries.get(ordinal)?;
        // Interview decisions include authority, budget and qualification.
        (!matches!(entry.section, Section::Responsibility | Section::Decision))
            .then(|| format!("{}:{ordinal}", self.anchor()))
    }

    pub(super) fn provenance(&self) -> Value {
        match (self.correction_base, self.correction_entry) {
            (Some(base), Some(index)) => json!({
                "entry_id":self.entry_id(index as usize), "reviewed_revision":base,
                "previous_revision":self.revision-1
            }),
            _ => Value::Null,
        }
    }
}

// Check a live grant each time. The digest is a comparison token, not a
// substitute for the session, membership or source checks.
async fn review(
    tx: &mut Tx<'_>,
    human: &Human,
    id: Uuid,
    seat: &Seat,
    book: &Edition,
    hits: &[KnowledgeHit],
    intervening: i64,
) -> Result<Option<String>, Error> {
    let session = human.session.ok_or(Error::Denied)?;
    let grant: Option<Uuid> = if current_human(tx, human).await? == "admin" {
        None
    } else {
        Some(
            sqlx::query_scalar(
                "SELECT assignment_id FROM memberships
             WHERE principal_id=$1 AND team_id=$2 AND role='owner' FOR SHARE",
            )
            .bind(human.id())
            .bind(seat.team_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?,
        )
    };
    let policy: Option<i64> = sqlx::query_scalar(
        "SELECT policy_revision FROM seats WHERE id=$1 AND NOT release_pending
         AND NOT EXISTS(SELECT 1 FROM knowledge_term_rules WHERE seat_id=$1
                        AND ended_at IS NULL AND expires_at>clock_timestamp())",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(policy) = policy else {
        return Ok(None);
    };
    let evidence: Vec<_> = hits.iter().map(StudySource::from).collect();
    Ok(Some(sha256(&canonical_json(&json!({
        "seat":id,"team":seat.team_id,"worker":seat.principal_id,
        "editor":human.id(),"session":session,"assignment":grant,
        "edition":book.id,"role":seat.role_digest,"sources":evidence,
        "policy":policy.checked_sub(intervening).ok_or(Error::Conflict(CHANGED))?
    })))))
}

pub(super) async fn describe(
    tx: &mut Tx<'_>,
    human: &Human,
    id: Uuid,
    seat: &Seat,
    book: &Edition,
    hits: &[KnowledgeHit],
) -> Result<Value, Error> {
    let entries: Vec<_> = (0..book.entries.len()).map(|i| book.entry_id(i)).collect();
    if entries.iter().all(Option::is_none) {
        return Ok(Value::Null);
    }
    Ok(match review(tx, human, id, seat, book, hits, 0).await? {
        Some(stamp) => json!({"review":stamp,"entry_ids":entries}),
        None => Value::Null,
    })
}

async fn allowed(
    tx: &mut Tx<'_>,
    id: Uuid,
    book: &Edition,
    replacement: &[Entry],
    evidence: &[KnowledgeHit],
    connections: &BTreeMap<Uuid, String>,
) -> Result<(), Error> {
    let mut tags = book.tags().into_iter().collect::<Vec<_>>();
    tags.extend(connections.values().cloned());
    let controls = crate::live::controls(tx).await?;
    if tags.iter().any(|s| !controls.allows_source(s)) {
        return Err(Error::Denied);
    }
    let rules = crate::content::current(tx, id).await?;
    if rules.rules.is_empty() {
        return Ok(());
    }
    let names: Vec<_> = tags.iter().map(String::as_str).collect();
    let check = |original: Value, names: &[&str]| {
        let mut checked = original.clone();
        if !filter_sources(&mut checked, names, &rules.rules, &mut vec![]) || checked != original {
            return Err(Error::Conflict(
                "The handbook needs review under current source rules.",
            ));
        }
        Ok(())
    };
    check(serde_json::to_value(&book.entries)?, &names)?;
    check(serde_json::to_value(replacement)?, &names)?;
    // A collection's own rule can match the cited text even when the
    // handbook paraphrases it. Do not apply that rule to unrelated sources.
    for hit in evidence {
        let mut source = vec![format!("knowledge.collection.{}", hit.collection_id)];
        if let Some(connection) = connections.get(&hit.collection_id) {
            source.push(connection.clone());
        }
        source.extend(["knowledge.search".to_owned(), "role.handbook".to_owned()]);
        if book.interview_id.is_some() {
            source.push("role.onboarding".into());
        }
        if book.from_study {
            source.push("learning.study".into());
        }
        check(
            json!({"title":hit.title,"location":hit.locator,"version":hit.source_revision,
            "text":hit.excerpt,"authority":hit.authority}),
            &source.iter().map(String::as_str).collect::<Vec<_>>(),
        )?;
    }
    Ok(())
}

impl Store {
    pub async fn correct_handbook(
        &self,
        human: &Human,
        id: Uuid,
        input: Correction,
    ) -> Result<Value, Error> {
        if input.expected_revision < 1
            || input.review.len() != 64
            || input.entry_id.len() > 40
            || input.guidance.trim().is_empty()
            || input.guidance.len() > 3200
            || input.guidance.contains('\0')
        {
            return Err(Error::Invalid("handbook correction"));
        }
        let mut tx = self.pool.begin().await?;
        let seat = owner(&mut tx, human, id).await?;
        let current = edition(&mut tx, id, None)
            .await?
            .ok_or(Error::Conflict(CHANGED))?;
        let delta = current.revision - input.expected_revision;
        if !(0..=32).contains(&delta) || current.role_digest != seat.role_digest {
            return Err(Error::Conflict(CHANGED));
        }
        let ordinal = (0..current.entries.len())
            .find(|index| current.entry_id(*index).as_deref() == Some(input.entry_id.as_str()))
            .ok_or(Error::Conflict(CHANGED))?;
        let index = ordinal as i16;
        if !at_checkpoint(&mut tx, id).await? {
            return Err(Error::Conflict(
                "Wait for a safe checkpoint, then review the handbook again.",
            ));
        }
        let base = edition(&mut tx, id, Some(input.expected_revision))
            .await?
            .ok_or(Error::Conflict(CHANGED))?;
        if base.anchor() != current.anchor()
            || base.role_digest != seat.role_digest
            || base.entries.get(ordinal) != current.entries.get(ordinal)
        {
            return Err(Error::Conflict(CHANGED));
        }
        // Compare the trail, not just the final text: changing a line back
        // to its starting value must still invalidate another edit to it.
        if delta > 0 {
            let disjoint: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM seat_handbook_versions
                 WHERE seat_id=$1 AND revision>$2 AND revision<=$3 AND approved_by=$4
                   AND correction_anchor=$5 AND correction_entry<>$6 AND role_digest=$7",
            )
            .bind(id)
            .bind(base.revision)
            .bind(current.revision)
            .bind(human.id())
            .bind(current.anchor())
            .bind(index)
            .bind(&seat.role_digest)
            .fetch_one(&mut *tx)
            .await?;
            if disjoint != delta {
                return Err(Error::Conflict(CHANGED));
            }
        }
        // Keep the existing per-worker source bindings. A local edit must
        // never rebind evidence after a grant was removed and recreated.
        let collections: BTreeSet<_> = current.sources.iter().map(|s| s.collection_id).collect();
        let mut connections = BTreeMap::new();
        if !collections.is_empty() {
            let locked = sqlx::query_as::<_, (Uuid, Option<Uuid>)>(
                "SELECT c.id,c.connection_id FROM knowledge_collections c
                 JOIN knowledge_members h ON h.collection_id=c.id AND h.principal_id=$1
                 JOIN knowledge_members w ON w.collection_id=c.id AND w.principal_id=$2
                 WHERE c.id=ANY($3) ORDER BY c.id FOR SHARE OF c,h,w",
            )
            .bind(human.id())
            .bind(seat.principal_id)
            .bind(collections.iter().copied().collect::<Vec<_>>())
            .fetch_all(&mut *tx)
            .await?;
            if locked.len() != collections.len() {
                return Err(Error::Denied);
            }
            for (collection, connection) in locked {
                if let Some(id) = connection {
                    connections.insert(collection, format!("connection.{}", id.simple()));
                }
            }
        }
        let hits = passages(&mut tx, human.id(), &current.sources, false).await?;
        let evidence = passages(&mut tx, seat.principal_id, &current.sources, true).await?;
        let stamp = review(&mut tx, human, id, &seat, &base, &hits, delta).await?;
        if stamp.as_deref() != Some(input.review.as_str()) {
            return Err(Error::Conflict(CHANGED));
        }
        let mut entries = current.entries.0.clone();
        if entries[ordinal].guidance == input.guidance {
            return Err(Error::Invalid("unchanged handbook guidance"));
        }
        entries[ordinal].guidance = input.guidance;
        validate(&entries)?;
        allowed(&mut tx, id, &current, &entries, &evidence, &connections).await?;
        let revision = current
            .revision
            .checked_add(1)
            .ok_or(Error::Conflict(CHANGED))?;
        let mut touched = current.corrected_entries.clone();
        if !touched.contains(&index) {
            touched.push(index);
        }
        current_human(&mut tx, human).await?;
        sqlx::query(
            "INSERT INTO seat_handbook_versions(
                id,seat_id,revision,role_digest,approved_by,entries,sources,
                interview_id,interview_revision,from_study,
                correction_anchor,correction_entry,correction_base,corrected_entries)
             SELECT $1,seat_id,$2,role_digest,$3,$4,sources,
                    interview_id,interview_revision,from_study,$5,$6,$7,$8
             FROM seat_handbook_versions WHERE id=$9 RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(revision)
        .bind(human.id())
        .bind(Json(entries))
        .bind(current.anchor())
        .bind(index)
        .bind(base.revision)
        .bind(touched)
        .bind(current.id)
        .fetch_one(&mut *tx)
        .await?;
        let change = json!({"entry_id":input.entry_id,"reviewed_revision":base.revision,
            "previous_revision":current.revision});
        // Targeted edits only activate a local edition; they cannot consume
        // or execute a one-time collection publication.
        activate(
            &mut tx,
            human,
            id,
            revision,
            current.interview_id,
            Some(change.clone()),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"revision":revision,"rebased":delta>0,"correction":change}))
    }
}
