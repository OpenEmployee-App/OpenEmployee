use openemployee_store::{CardAction, CardEvent, CardInbox, ChatActor};
use serde_json::{Value, json};

use crate::api::ApiError;

mod round_status;
pub(crate) use round_status::round_status;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
pub(crate) mod round_fixture;

pub fn callback(
    actor: ChatActor,
    event_id: String,
    verb: &str,
    id: &str,
    evidence: Option<&str>,
) -> Result<CardEvent, ApiError> {
    let action = match verb {
        "oe_accept" => CardAction::Accept,
        "oe_complete" => CardAction::Complete,
        "oe_approve" => CardAction::Approve,
        _ => return Err(ApiError::BadInput("Invalid card action.")),
    };
    Ok(CardEvent {
        actor,
        event_id,
        action_ref: id
            .parse()
            .map_err(|_| ApiError::BadInput("Invalid card."))?,
        action,
        evidence: evidence.map(str::to_owned),
    })
}

fn presentation(card: &CardInbox) -> (&'static str, &'static str, String) {
    if card.desk_only {
        return (
            "oe_details",
            "Review in Work Desk",
            "Open the Work Desk to review this action and complete any required verification."
                .into(),
        );
    }
    if let Some(effect) = &card.effect {
        (
            "oe_approve",
            "Approve this effect",
            format!(
                "{}\n{}",
                card.instruction,
                serde_json::to_string_pretty(effect).expect("JSON value")
            ),
        )
    } else if card.state == "accepted" {
        (
            "oe_complete",
            "Complete with evidence",
            card.instruction.clone(),
        )
    } else {
        ("oe_accept", "Accept", card.instruction.clone())
    }
}

pub fn slack(card: Option<CardInbox>) -> Value {
    let Some(card) = card else {
        return json!({"response_type":"ephemeral","text":"No work is waiting for you."});
    };
    let (action, label, text) = presentation(&card);
    let mut blocks =
        vec![json!({"type":"section","text":{"type":"plain_text","text":text,"emoji":false}})];
    if action == "oe_complete" {
        blocks.push(json!({"type":"input","block_id":"proof","label":{"type":"plain_text","text":"Evidence"},
            "element":{"type":"plain_text_input","action_id":"note","multiline":true,"max_length":2000}}));
    }
    let mut elements = Vec::new();
    if !card.desk_only {
        elements.push(json!({"type":"button","text":{"type":"plain_text","text":label},"action_id":action,"value":card.action_ref}));
    }
    let details = if card.desk_only { label } else { "Details" };
    elements.push(json!({"type":"button","text":{"type":"plain_text","text":details},"action_id":"oe_details","url":format!("{}?task={}",card.desk_url,card.task_id)}));
    blocks.push(json!({"type":"actions","elements":elements}));
    json!({"response_type":"ephemeral","text":"OpenEmployee: action requested","blocks":blocks})
}

pub fn teams(card: Option<CardInbox>) -> Value {
    let Some(card) = card else {
        return json!({"task":{"type":"message","value":"No work is waiting for you."}});
    };
    let (action, label, text) = presentation(&card);
    let mut body = vec![json!({"type":"RichTextBlock","inlines":[{"type":"TextRun","text":text}]})];
    if action == "oe_complete" {
        body.push(json!({"type":"Input.Text","id":"evidence","label":"Evidence","isMultiline":true,"isRequired":true,"maxLength":2000}));
    }
    let mut actions = Vec::new();
    if !card.desk_only {
        actions.push(json!({"type":"Action.Submit","title":label,"data":{"oe_action":action,"card":card.action_ref}}));
    }
    let details = if card.desk_only { label } else { "Details" };
    actions.push(json!({"type":"Action.OpenUrl","title":details,"url":format!("{}?task={}",card.desk_url,card.task_id)}));
    json!({"task":{"type":"continue","value":{"title":"OpenEmployee","card":{
        "contentType":"application/vnd.microsoft.card.adaptive","content":{
            "type":"AdaptiveCard","version":"1.4","body":body,"actions":actions
        }
    }}}})
}
