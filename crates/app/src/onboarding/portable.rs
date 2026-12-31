//! Explicitly review an exact manifest. A workbook is never a portable pack.
use super::*;
use openemployee_domain::RolePack;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Review {
    revision: i64,
    role_digest: String,
    confirm_portable: bool,
}

pub(super) async fn export(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(review): Json<Review>,
) -> Result<Json<RolePack>, ApiError> {
    let editor = actor(&store, &headers).await?;
    let session = store.onboarding_session(&editor, id).await?;
    let draft = session
        .state
        .draft
        .as_ref()
        .ok_or(Error::Conflict("draft a role first"))?;
    if !review.confirm_portable
        || session.revision != review.revision
        || draft.role.digest() != review.role_digest
    {
        return Err(Error::Conflict("review this exact role before transferring it").into());
    }
    draft.check_handbook_topics()?;
    draft.role.validate().map_err(Error::from)?;
    if private_references(&draft.role) {
        return Err(
            Error::Conflict("remove private references before transferring this role").into(),
        );
    }
    Ok(Json(draft.role.clone()))
}

// Disclosure review still belongs to the teacher. These machine identifiers
// are never appropriate in a proposed reusable role, even amid other prose.
pub(super) fn private_references(role: &RolePack) -> bool {
    let private = |text: &str| {
        let lower = text.to_ascii_lowercase();
        lower.contains("://")
            || lower.contains('@')
            || lower.contains("citation:")
            || lower.match_indices("input:").any(|(offset, _)| {
                lower[offset + 6..]
                    .trim_start()
                    .starts_with(|c: char| c.is_ascii_digit())
            })
            || text
                .split(|c: char| !c.is_ascii_hexdigit() && c != '-')
                .any(|candidate| {
                    matches!(candidate.len(), 32 | 36) && Uuid::try_parse(candidate).is_ok()
                })
    };
    private(&role.role)
        || private(&role.title)
        || private(&role.mission)
        || role.capabilities.iter().any(|part| private(part))
        || role.duties.iter().any(|d| {
            private(&d.id)
                || private(&d.description)
                || d.evidence.iter().any(|check| private(check))
        })
}
