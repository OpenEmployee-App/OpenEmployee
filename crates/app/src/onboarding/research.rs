use super::*;
use openemployee_store::onboarding::TeachingKind;

// Keep the interview a bounded local search. An explicit record number
// needs its own lookup: it may never occur in the title or passage text.
fn queries(w: &Workbook) -> Vec<(String, u32)> {
    let answers = w.decisions.iter().rev().filter_map(|(topic, decision)| {
        (decision.confirmed && !HUMAN_DECISIONS.contains(topic)).then_some(decision.answer.as_str())
    });
    let inputs = w
        .setup
        .brief
        .inputs
        .iter()
        .filter(|item| item.kind != TeachingKind::Recommendation)
        .map(|item| item.text.as_str());
    let preset = w.setup.preset.iter().flat_map(|role| {
        [role.title.as_str(), role.mission.as_str()]
            .into_iter()
            .chain(role.duties.iter().map(|d| d.description.as_str()))
    });
    let mut codes = Vec::new();
    let mut terms = Vec::new();
    for note in answers.chain(inputs).chain(preset) {
        let mut found_code = false;
        let mut words = Vec::new();
        for part in note.split_whitespace() {
            let word = part.trim_matches(|c: char| !c.is_alphanumeric());
            if word.len() > 64 || word.is_empty() {
                continue;
            }
            if word.chars().all(char::is_alphabetic) {
                if word.chars().count() >= 4 {
                    words.push(word);
                }
            } else if !found_code
                && codes.len() < 2
                && word.chars().any(char::is_alphabetic)
                && word.chars().any(|c| c.is_ascii_digit())
                && word
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-_./".contains(c))
                && !codes.iter().any(|s: &String| s.eq_ignore_ascii_case(word))
            {
                codes.push(word.to_owned());
                found_code = true;
            }
        }
        // A long pasted procedure must not crowd out all later inputs.
        words.sort_by_key(|s| std::cmp::Reverse(s.chars().count()));
        for word in words.into_iter().take(3) {
            if terms.len() < 7 && !terms.contains(&word) {
                terms.push(word);
            }
        }
    }
    let title = w
        .setup
        .brief
        .title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // Keep room for two distinct named procedures before wider matches.
    let mut probes: Vec<_> = codes.into_iter().map(|code| (code, 1)).collect();
    probes.push((title, 2));
    if !terms.is_empty() {
        probes.push((terms.join(" "), 2));
    }
    let mut fallback: Vec<_> = w
        .setup
        .brief
        .title
        .split_whitespace()
        .filter(|word| word.chars().count() >= 4)
        .collect();
    fallback.sort_by_key(|word| std::cmp::Reverse(word.len()));
    probes.extend(
        fallback
            .into_iter()
            .take(2)
            .map(|term| (term.to_owned(), 2)),
    );
    let mut seen = BTreeSet::new();
    probes.retain(|(term, _)| seen.insert(term.to_lowercase()));
    probes
}

pub(super) async fn research(
    store: &Store,
    person: &Human,
    w: &Workbook,
) -> Result<Vec<KnowledgeHit>, Error> {
    let mut hits = resolve(store, person, &w.sources).await?;
    let mut seen: BTreeSet<_> = hits.iter().map(|h| h.citation_id).collect();
    let probes = queries(w);
    for collection in &w.setup.collections {
        let mut added = 0;
        for (query, limit) in &probes {
            if hits.len() == 24 || added == 2 {
                break;
            }
            let results = store
                .search_knowledge(
                    person,
                    KnowledgeQuery {
                        query: query.clone(),
                        collection_id: Some(*collection),
                        limit: Some(*limit),
                    },
                )
                .await?;
            // A literal search may rank a retired record first. This is
            // guidance for a new job, not a historical document request.
            for hit in store.governing_context(person, results).await? {
                if hits.len() == 24 || added == 2 {
                    break;
                }
                if hit
                    .precedence
                    .as_ref()
                    .is_some_and(|p| p.status == openemployee_store::precedence::Status::Superseded)
                {
                    continue;
                }
                if seen.insert(hit.citation_id) {
                    hits.push(hit);
                    added += 1;
                }
            }
        }
    }
    Ok(hits)
}
