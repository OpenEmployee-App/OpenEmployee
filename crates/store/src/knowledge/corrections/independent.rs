//! A collection owner can choose a second publisher for one exact change.
//! The selection is a stale-view check. It never grants access.
use super::*;
use crate::peer_delegation::authenticated;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Independent {
    pub proposal: Proposal,
    pub reviewer: Uuid,
    pub selection: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize)]
struct Candidate {
    id: Uuid,
    name: String,
    identity_revision: Uuid,
    assignment: Option<Uuid>,
    grant_id: Uuid,
    grant_until: Option<DateTime<Utc>>,
    author_name: String,
    author_identity: Uuid,
    author_assignment: Option<Uuid>,
    author_grant: Uuid,
    session_until: DateTime<Utc>,
    company_revision: Option<i64>,
}

impl Candidate {
    fn selection(&self, scope: &Scope, author: &Human) -> Result<String, Error> {
        hash(&(
            "oe:independent-correction:v1",
            scope,
            author.id(),
            author.session,
            self,
        ))
    }

    fn until(&self) -> DateTime<Utc> {
        self.grant_until
            .map_or(self.session_until, |t| t.min(self.session_until))
    }
}

async fn candidates(
    tx: &mut Tx<'_>,
    scope: &Scope,
    author: &Human,
    query: &str,
    selected: Option<Uuid>,
) -> Result<Vec<Candidate>, Error> {
    authenticated(tx, author).await?;
    owned(tx, author, scope.collection_id).await?;
    // An owner sees only eligible people already visible in their directory.
    // Employee owners can nominate fellow team owners, not hidden admins.
    Ok(sqlx::query_as(
        "SELECT p.id,p.name,p.identity_revision,o.assignment_id AS assignment,
         g.binding AS grant_id,g.expires_at AS grant_until,
         a.name AS author_name,a.identity_revision AS author_identity,
         m.assignment_id AS author_assignment,h.binding AS author_grant,
         least(s.expires_at,h.expires_at) AS session_until,
         (SELECT max(revision) FROM company_control_versions) AS company_revision
         FROM knowledge_members g JOIN principals p ON p.id=g.principal_id AND p.enabled
         JOIN principals a ON a.id=$1 AND a.enabled AND a.id<>p.id
         JOIN sessions s ON s.principal_id=a.id AND s.session_id=$2
         JOIN knowledge_members h ON h.collection_id=g.collection_id AND h.principal_id=a.id
         LEFT JOIN memberships o ON o.team_id=$3 AND o.principal_id=p.id AND o.role='owner'
         LEFT JOIN memberships m ON m.team_id=$3 AND m.principal_id=a.id AND m.role='owner'
         WHERE g.collection_id=$4 AND g.can_publish AND h.can_publish
           AND (g.expires_at IS NULL OR g.expires_at>clock_timestamp())
           AND (h.expires_at IS NULL OR h.expires_at>clock_timestamp())
           AND (a.kind='admin' OR m.assignment_id IS NOT NULL)
           AND ((p.kind='employee' AND o.assignment_id IS NOT NULL)
             OR (a.kind='admin' AND p.kind='admin'))
           AND ($5::uuid IS NULL OR p.id=$5) AND strpos(lower(p.name),lower($6))>0
         ORDER BY lower(p.name),p.id LIMIT 26",
    )
    .bind(author.id())
    .bind(author.session)
    .bind(scope.team_id)
    .bind(scope.collection_id)
    .bind(selected)
    .bind(query)
    .fetch_all(&mut **tx)
    .await?)
}

pub(super) async fn check(
    tx: &mut Tx<'_>,
    scope: &Scope,
    author: &Human,
    reviewer: Uuid,
    selection: &str,
    expires: DateTime<Utc>,
) -> Result<(String, String), Error> {
    if author.id() == reviewer {
        return Err(Error::Denied);
    }
    // Seat and collection are already locked. Lock both appointments as well
    // so a role change cannot race the final check and publication.
    manager(tx, author.id(), scope.team_id).await?;
    manager(tx, reviewer, scope.team_id).await?;
    let row = candidates(tx, scope, author, "", Some(reviewer))
        .await?
        .pop()
        .ok_or(Error::Denied)?;
    if row.selection(scope, author)? != selection || expires > row.until() {
        return Err(Error::Conflict(
            "The reviewer or their access changed. Start a new suggestion.",
        ));
    }
    Ok((row.author_name, row.name))
}

impl Store {
    pub async fn correction_reviewers(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        query: &str,
    ) -> Result<Value, Error> {
        if query.len() > 160 || query.chars().any(char::is_control) {
            return Err(Error::Invalid("reviewer search"));
        }
        let mut tx = self.pool.begin().await?;
        let scope = access(&mut tx, who, collection, seat).await?.scope;
        let mut rows = candidates(&mut tx, &scope, who, query.trim(), None).await?;
        let more = rows.len() > 25;
        rows.truncate(25);
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            items.push(json!({"id":row.id,"name":row.name,"until":row.until(),"selection":row.selection(&scope,who)?}));
        }
        tx.commit().await?;
        Ok(json!({"items":items,"more":more}))
    }
}
