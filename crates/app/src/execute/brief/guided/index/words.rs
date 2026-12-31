//! Optional spelling hints derived solely from the passage on this call.
//! Never rewrite the source, the submitted value, or a citation.
use super::*;

fn classify(word: &str, rest: &str) -> &'static str {
    // A capitalized article can belong to a name. Never suggest discarding
    // it when the next word on this line also looks like a name.
    if matches!(word, "The" | "An" | "A")
        && rest.starts_with([' ', '\t'])
        && rest
            .trim_start_matches([' ', '\t'])
            .split(|c: char| !c.is_alphabetic())
            .next()
            .is_some_and(|next| {
                next.starts_with(char::is_uppercase) && next.chars().any(char::is_lowercase)
            })
    {
        "name_or_label"
    } else if word.chars().count() <= 4
        && word.chars().any(char::is_uppercase)
        && !word.chars().any(char::is_lowercase)
    {
        "code"
    } else if word.chars().any(char::is_numeric) {
        "numeric"
    } else if matches!(word.to_ascii_lowercase().as_str(), "the" | "an" | "a") {
        "article"
    } else if word.chars().any(char::is_lowercase) && !word.chars().any(char::is_uppercase) {
        "word"
    } else {
        "name_or_label"
    }
}

fn units(text: &str) -> Option<Value> {
    let mut tags = Vec::new();
    let mut start = 0;
    for (pos, c) in text.char_indices().chain([(text.len(), ' ')]) {
        if c.is_alphanumeric() || matches!(c, '-' | '_' | '\'' | '\u{2019}') {
            continue;
        }
        if c == ':'
            && text[..pos].ends_with(char::is_numeric)
            && text[pos + 1..].starts_with(char::is_numeric)
        {
            continue;
        }
        let word = text[start..pos].trim_matches(['\'', '\u{2019}']);
        start = pos + c.len_utf8();
        if word.is_empty()
            || word.contains('_')
            || word.split(['-', '\'', '\u{2019}']).any(str::is_empty)
            || word.contains('-') && word.chars().any(char::is_numeric)
        {
            continue;
        }
        if tags.len() == 75 {
            return None;
        }
        tags.push(json!([word, classify(word, &text[pos..])]));
    }
    (!tags.is_empty()).then_some(Value::Array(tags))
}

pub(super) fn annotate(request: &mut Value) -> bool {
    if !request["request"]["research_brief"]["field_specs"]
        .as_object()
        .is_some_and(|specs| specs.values().any(|spec| spec["kind"] == "text"))
    {
        return false;
    }
    let Some(passages) = request["knowledge"]["passages"].as_array_mut() else {
        return false;
    };
    let mut added = false;
    let mut remaining = 8192usize;
    for row in passages {
        if row.get("lexical_units").is_some() {
            continue;
        }
        if let Some(tags) = row["text"].as_str().and_then(units) {
            let Some(left) = remaining.checked_sub(tags.to_string().len()) else {
                break;
            };
            row["lexical_units"] = tags;
            remaining = left;
            added = true;
        }
    }
    added
}

#[test]
fn a_possible_title_keeps_its_leading_word_without_joining_labels_across_lines() {
    let hints =
        units("The Northern Society; the coordinator. An Open Book. The\nDirector. A Portrait.")
            .unwrap();
    assert_eq!(hints[0], json!(["The", "name_or_label"]));
    assert_eq!(hints[3], json!(["the", "article"]));
    assert_eq!(hints[5], json!(["An", "name_or_label"]));
    assert_eq!(hints[8], json!(["The", "article"]));
    assert_eq!(hints[10], json!(["A", "name_or_label"]));
}

#[test]
fn hints_preserve_visible_words_and_have_no_access_to_other_fields() {
    let row = json!({"citation":"P3","title":"Secret","text":"The AU on-site caf\u{e9}: 08:30."});
    let mut request = json!({"knowledge":{"passages":[row]},
        "request":{"research_brief":{"field_specs":{"result":{"kind":"date"}}}}});
    assert!(!annotate(&mut request));
    assert_eq!(request["knowledge"]["passages"][0], row);
    request["request"]["research_brief"]["field_specs"]["result"]["kind"] = json!("text");
    assert!(annotate(&mut request));
    let result = &mut request["knowledge"]["passages"][0];
    assert_eq!(
        result.as_object_mut().unwrap().remove("lexical_units"),
        Some(json!([
            ["The", "article"],
            ["AU", "code"],
            ["on-site", "word"],
            ["caf\u{e9}", "word"],
            ["08:30", "numeric"]
        ]))
    );
    assert_eq!(*result, row);
    assert!(units(&"queue ".repeat(76)).is_none());
    assert!(units("2028-01-13 X-5").is_none());
}
