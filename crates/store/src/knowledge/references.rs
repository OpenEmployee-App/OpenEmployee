//! A question can name a document whose identifier is absent from its text.
use super::*;

// Only these native projections use the provider's issue key as the
// record locator. A published heading or a mention is never an alias.
pub(super) const TRACKERS: &[&str] = &["jira.cloud", "jira.data_center", "linear", "youtrack"];

fn identifiers(question: &str) -> impl Iterator<Item = &str> {
    // Quotation marks can delimit a reference without whitespace on either
    // side. Do not mine substrings of ordinary words, paths or URLs.
    question
        .split_whitespace()
        .filter(|word| !word.contains("://"))
        .flat_map(|word| word.split(|c| "「」『』《》〈〉【】（）［］«»“”‘’、，,؛،;".contains(c)))
        .map(|token| token.trim_matches(|c: char| "()[]{}<>.,:;!?\"'。！？、，؛،؟।".contains(c)))
        .filter(|id| {
            id.contains(['-', '_'])
                && (id.contains(char::is_alphabetic)
                    || (id.len() == 36 && Uuid::try_parse(id).is_ok()))
                && id.contains(|c: char| c.is_ascii_digit())
                && id
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
                && id.starts_with(char::is_alphanumeric)
                && id.ends_with(char::is_alphanumeric)
        })
}

pub(super) fn reference(question: &str) -> Option<&str> {
    let mut ids = identifiers(question);
    // A comparison has no single target, even if only one is readable.
    let first = ids.next()?;
    ids.all(|id| id.eq_ignore_ascii_case(first))
        .then_some(first)
}

// Only a source class attached to the quoted name narrows the lookup.
// A word in the indexed heading or body cannot do this.
fn procedure_prefix(prefix: &str) -> bool {
    let prefix = prefix.trim_end().trim_end_matches([':', '：']);
    let Some(last) = prefix.split_whitespace().next_back() else {
        return false;
    };
    // A Han or kana qualifier need not be separated by spaces.
    last.ends_with("规程")
        || last.ends_with("手順書")
        || matches!(
            last.to_lowercase().as_str(),
            "procedure"
                | "procedimiento"
                | "procédure"
                | "verfahrensanweisung"
                | "procedimento"
                | "절차서"
                | "إجراء"
                | "الإجراء"
                | "प्रक्रिया"
        )
}

// A pair of quoted phrases can name a source and section (in either
// order). Do not choose from comparisons or incomplete quotations.
fn quoted(question: &str) -> Option<(Vec<&str>, Option<&str>)> {
    const PAIRS: &[(char, char)] = &[
        ('"', '"'),
        ('“', '”'),
        ('„', '“'),
        ('«', '»'),
        ('「', '」'),
        ('『', '』'),
        ('《', '》'),
        ('【', '】'),
    ];
    let mut fields = vec![];
    let mut opened = None;
    let mut procedure = None;
    for (i, c) in question.char_indices() {
        if let Some((start, close, typed)) = opened {
            if c == close {
                let value = question.get(start..i)?.trim();
                if value.is_empty()
                    || fields.len() == 2
                    || (typed && procedure.replace(value).is_some())
                {
                    return None;
                }
                fields.push(value);
                opened = None;
            } else if PAIRS.iter().any(|&(a, b)| c == a || c == b) {
                return None;
            }
        } else if let Some(&(_, end)) = PAIRS.iter().find(|&&(left, _)| left == c) {
            opened = Some((i + c.len_utf8(), end, procedure_prefix(&question[..i])));
        } else if PAIRS.iter().any(|&(_, right)| right == c) {
            return None;
        }
    }
    (opened.is_none() && !fields.is_empty()).then_some((fields, procedure))
}

async fn by_title(
    tx: &mut Tx<'_>,
    principal: Uuid,
    query: &str,
    collection: Option<Uuid>,
    scopes: Option<&[Uuid]>,
) -> Result<Option<KnowledgeHit>, Error> {
    let Some((phrases, procedure)) = quoted(query) else {
        return Ok(None);
    };
    // A second manual is ambiguous unless all matching passages are
    // exactly one readable owner pair. A third object or passage is a
    // sentinel: a decision about two sections cannot cover anything else.
    Ok(sqlx::query_as(
        "WITH allowed AS NOT MATERIALIZED (
             SELECT * FROM readable_passages WHERE principal_id=$1
               AND ($3::uuid IS NULL OR collection_id=$3)
               AND ($4::uuid[] IS NULL OR collection_id=ANY($4))
         ), names AS MATERIALIZED (
             SELECT DISTINCT lower(phrase) AS name FROM unnest($2::text[]) phrase
         ), named AS MATERIALIZED (
             SELECT DISTINCT object_id FROM allowed WHERE lower(title) IN (SELECT name FROM names)
               AND ($6::text IS NULL OR lower(title)<>lower($6) OR authority='procedure')
             LIMIT 3
         ), matching AS MATERIALIZED (
             SELECT p.*,p.content AS excerpt,
                    ts_rank_cd(p.lexemes,knowledge_disjunction(knowledge_query_terms($5)),32) AS score
             FROM allowed p JOIN named USING(object_id)
             WHERE (SELECT count(*) FROM named)<=2 AND p.authority='procedure'
               AND ($6::text IS NULL OR lower(p.title)=lower($6))
               AND NOT EXISTS(SELECT FROM allowed WHERE lower(external_id)=lower($5))
               AND NOT EXISTS(SELECT FROM names WHERE name<>lower(p.title) AND name<>lower(p.locator))
             ORDER BY score DESC NULLS LAST,p.ordinal LIMIT 3
         )
         SELECT p.* FROM matching p
         WHERE (SELECT count(*) FROM named)=1 OR (
             (SELECT count(*) FROM names)=2 AND (SELECT count(*) FROM matching)=2
             AND p.precedence->>'status'='governing'
             AND EXISTS(SELECT FROM matching a WHERE a.object_id<>p.object_id
                 AND lower(a.title)=lower(p.title) AND lower(a.locator)=lower(p.locator)
                 AND a.precedence->>'status'='superseded'
                 AND a.precedence->>'decision_id'=p.precedence->>'decision_id'
                 AND (a.precedence->>'peer')::uuid=p.citation_id
                 AND (p.precedence->>'peer')::uuid=a.citation_id))
         ORDER BY p.score DESC NULLS LAST,p.ordinal LIMIT 1",
    )
    .bind(principal)
    .bind(phrases)
    .bind(collection)
    .bind(scopes)
    .bind(query)
    .bind(procedure)
    .fetch_optional(&mut **tx)
    .await?)
}

pub(super) async fn section(
    tx: &mut Tx<'_>,
    principal: Uuid,
    query: &str,
    collection: Option<Uuid>,
    scopes: Option<&[Uuid]>,
) -> Result<Option<KnowledgeHit>, Error> {
    let Some(id) = reference(query) else {
        if identifiers(query).next().is_some() {
            return Ok(None);
        }
        return by_title(tx, principal, query, collection, scopes).await;
    };
    // A user checking whether one section's wording applies to another
    // may quote the destination heading. Comparisons keep ordinary ranking.
    let heading = quoted(query).and_then(|(fields, _)| {
        let mut fields = fields.into_iter().filter(|s| !s.eq_ignore_ascii_case(id));
        let first = fields.next()?;
        fields.next().is_none().then_some(first)
    });
    // Count distinct visible objects, not sections. An exact lookup of the
    // entire query still outranks any identifier contained inside it.
    // Without an exact heading, prefer coverage of the question. A single
    // heading lexeme otherwise outweighs three distinct body matches.
    Ok(sqlx::query_as(
        "WITH allowed AS NOT MATERIALIZED (
             SELECT * FROM readable_passages WHERE principal_id=$1
               AND ($3::uuid IS NULL OR collection_id=$3)
               AND ($4::uuid[] IS NULL OR collection_id=ANY($4))
         ), targets AS (
             SELECT object_id FROM allowed WHERE lower(external_id)=lower($2)
             UNION ALL
             SELECT p.object_id FROM allowed p JOIN connections k ON k.id=p.connection_id
             WHERE p.origin='synchronized' AND k.provider=ANY($6) AND k.enabled
               AND p.lexemes @@ plainto_tsquery('simple',$2) AND lower(p.locator)=lower($2)
         ), named AS MATERIALIZED (
             SELECT DISTINCT object_id FROM targets LIMIT 2
         )
         SELECT p.*,p.content AS excerpt FROM allowed p JOIN named USING(object_id)
         WHERE (SELECT count(*) FROM named)=1
           AND NOT EXISTS(SELECT FROM allowed WHERE lower(external_id)=lower($5))
         ORDER BY (p.authority='procedure' AND lower(p.locator)=lower($7)) DESC NULLS LAST,
             (SELECT count(*) FROM unnest(knowledge_query_terms($5)) term
              WHERE term=ANY(tsvector_to_array(p.lexemes))) DESC,
             ts_rank_cd(p.lexemes,knowledge_disjunction(knowledge_query_terms($5)),32)
             DESC NULLS LAST,p.ordinal LIMIT 1",
    )
    .bind(principal)
    .bind(id)
    .bind(collection)
    .bind(scopes)
    .bind(query)
    .bind(TRACKERS)
    .bind(heading)
    .fetch_optional(&mut **tx)
    .await?)
}

pub(super) fn governing(hit: &KnowledgeHit) -> Uuid {
    hit.precedence
        .as_ref()
        .filter(|marker| marker.status == precedence::Status::Superseded)
        .map_or(hit.citation_id, |marker| marker.peer)
}

pub(super) fn include(rows: &mut Vec<KnowledgeHit>, hit: &KnowledgeHit) {
    // A named section still counts against the two slots per document.
    let mut seen = false;
    rows.retain(|row| {
        row.object_id != hit.object_id
            || (row.citation_id != hit.citation_id && !std::mem::replace(&mut seen, true))
    });
    rows.insert(0, hit.clone());
}
