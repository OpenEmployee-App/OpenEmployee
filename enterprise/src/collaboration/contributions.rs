//! Topic-limited editing keeps the rest of a live interview intact.
use super::*;
use std::collections::BTreeSet;

pub(super) fn validate(permission: Permission, topics: Option<&[Topic]>) -> Result<()> {
    match (permission, topics) {
        (Permission::SubjectExpert | Permission::QuestionExpert, Some(values))
            if !values.is_empty()
                && values.iter().collect::<BTreeSet<_>>().len() == values.len()
                && !values.iter().any(|t| {
                    matches!(t, Topic::Authority | Topic::Budget | Topic::Qualification)
                }) =>
        {
            Ok(())
        }
        (Permission::SubjectExpert | Permission::QuestionExpert, _) | (_, Some(_)) => {
            Err(StatusCode::UNPROCESSABLE_ENTITY)
        }
        _ => Ok(()),
    }
}

pub(super) fn questions(book: &Workbook, access: &Access) -> Result<Value> {
    let topics = access.topics.as_ref().ok_or(StatusCode::FORBIDDEN)?;
    validate(Permission::QuestionExpert, Some(topics))?;
    // Model questions, suggestions and references can quote other topics.
    // Only the stable question and a confirmed answer cross this boundary.
    let rows: Vec<_> = topics
        .iter()
        .map(|&topic| {
            let pending = book.pending.iter().any(|r| r.topic == topic);
            let answer = book
                .decisions
                .get(&topic)
                .filter(|d| d.confirmed)
                .map(|d| &d.answer);
            json!({"topic":topic,"question":topic.editor_question(),"answer":answer,
               "pending":pending,"correctable":answer.is_some() && book.isolated_correction(topic)})
        })
        .collect();
    Ok(json!({"visibility":"selected_questions","questions":rows}))
}

pub(super) fn correctable(book: &Workbook, access: &Access) -> Vec<Topic> {
    access
        .topics
        .as_ref()
        .map(|scope| {
            scope
                .iter()
                .copied()
                .filter(|t| book.isolated_correction(*t))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn answer(
    book: &mut Workbook,
    access: &Access,
    answers: Vec<InterviewAnswer>,
    correct: bool,
) -> Result<()> {
    let mut remaining = vec![];
    if matches!(
        access.permission.as_str(),
        "subject_expert" | "question_expert"
    ) {
        let scope = access.topics.as_ref().ok_or(StatusCode::FORBIDDEN)?;
        if answers.iter().any(|a| !scope.contains(&a.topic)) {
            return Err(StatusCode::FORBIDDEN);
        }
        if correct {
            if answers.len() != 1
                || !book.isolated_correction(answers[0].topic)
                || (access.permission == "question_expert"
                    && !book
                        .decisions
                        .get(&answers[0].topic)
                        .is_some_and(|d| d.confirmed))
            {
                return Err(StatusCode::FORBIDDEN);
            }
        } else {
            // Apply the ordinary complete-round validator to the invited
            // subset. Leave every other pending offer and citation untouched.
            (book.pending, remaining) = std::mem::take(&mut book.pending)
                .into_iter()
                .partition(|offer| scope.contains(&offer.topic));
        }
    }
    book.answer(answers, correct)
        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    book.pending = remaining;
    Ok(())
}

pub(super) fn check_guidance(book: &Workbook, access: &Access, entry: usize) -> Result<()> {
    if access.permission == "subject_expert" {
        let scope = access.topics.as_ref().ok_or(StatusCode::FORBIDDEN)?;
        let line = book
            .draft
            .as_ref()
            .and_then(|d| d.handbook.get(entry))
            .ok_or(StatusCode::FORBIDDEN)?;
        if !scope.contains(&line.topic) {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(())
}
