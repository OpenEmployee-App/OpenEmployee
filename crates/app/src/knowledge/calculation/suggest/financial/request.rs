//! Recognize whole questions. Never classify by finding a trigger in source text.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Direction {
    Signed,
    Up,
    Down,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Operation {
    Amount(Direction),
    Relative(Direction),
    Points(Direction),
    Share(OutputUnit),
    GrossMargin,
}

pub(super) struct Field<'a> {
    pub names: Vec<&'a str>,
    pub year: &'a str,
}
pub(super) struct Request<'a> {
    pub first: Field<'a>,
    pub second: Field<'a>,
    pub operation: Operation,
}

fn field<'a>(name: &'a str, year: &'a str) -> Option<Field<'a>> {
    if name.trim() != name
        || name.is_empty()
        || name.len() > 96
        || annual::proposed(name)
        || !name
            .chars()
            .all(|ch| ch.is_alphabetic() || matches!(ch, ' ' | '-'))
        || name.split_whitespace().any(|w| {
            matches!(
                w,
                "and"
                    | "or"
                    | "per"
                    | "excluding"
                    | "except"
                    | "less"
                    | "versus"
                    | "before"
                    | "after"
                    | "from"
                    | "to"
                    | "between"
                    | "in"
                    | "for"
                    | "minus"
                    | "plus"
                    | "without"
                    | "including"
                    | "not"
                    | "by"
            )
        })
    {
        return None;
    }
    Some(Field {
        names: vec![name],
        year,
    })
}

fn year(value: &str) -> bool {
    matches!(table::annual_heading(value), Some((_, None)))
}

fn direction(word: &str) -> Option<Direction> {
    match word {
        "change" | "net change" => Some(Direction::Signed),
        "increase" | "rise" | "grow" | "gain" => Some(Direction::Up),
        "decrease" | "decline" | "drop" | "fall" => Some(Direction::Down),
        _ => None,
    }
}

fn movement(subject: &str) -> Option<(&str, Operation)> {
    if let Some(tail) = [
        "how much did ",
        "by how much did ",
        "how did ",
        "by what percent did ",
        "by what percentage did ",
        "how many percentage points did ",
        "by how many percentage points did ",
    ]
    .into_iter()
    .find_map(|prefix| subject.strip_prefix(prefix).map(|body| (prefix, body)))
    {
        let (prefix, mut body) = tail;
        let percent = if let Some(s) = body
            .strip_suffix(" in percentage terms")
            .or_else(|| body.strip_suffix(" in percent"))
        {
            if !matches!(prefix, "how did " | "how much did ") {
                return None;
            }
            body = s;
            true
        } else {
            prefix.contains("percent")
        };
        let (name, verb) = body.rsplit_once(' ')?;
        let dir = direction(verb)?;
        if prefix == "how did " && dir != Direction::Signed {
            return None;
        }
        let operation = if prefix.contains("points") {
            Operation::Points(dir)
        } else if percent {
            Operation::Relative(dir)
        } else {
            Operation::Amount(dir)
        };
        return Some((name, operation));
    }
    let (kind, name) = if let Some(body) = ["what was ", "what is ", "calculate "]
        .into_iter()
        .find_map(|p| subject.strip_prefix(p))
    {
        let body = body.strip_prefix("the ").unwrap_or(body);
        if let Some(name) = body.strip_prefix("growth rate of ") {
            return Some((name, Operation::Relative(Direction::Signed)));
        }
        body.split_once(" in ")?
    } else {
        let body = subject.strip_prefix("what ")?;
        [" was there in ", " was recorded in ", " occurred in "]
            .into_iter()
            .find_map(|join| body.split_once(join))?
    };
    if let Some(name) = name.strip_suffix(" in percentage points") {
        return Some((name, Operation::Points(direction(kind)?)));
    }
    let op = if let Some(word) = kind
        .strip_prefix("percentage point ")
        .or_else(|| kind.strip_prefix("percentage-point "))
    {
        Operation::Points(direction(word)?)
    } else if kind == "growth rate" {
        Operation::Relative(Direction::Signed)
    } else if let Some(word) = kind
        .strip_prefix("percentage ")
        .or_else(|| kind.strip_prefix("percent "))
        .or_else(|| kind.strip_prefix("relative "))
    {
        Operation::Relative(direction(word)?)
    } else {
        Operation::Amount(direction(kind)?)
    };
    Some((name, op))
}

pub(super) fn parse(question: &str) -> Option<Request<'_>> {
    let text = question.trim();
    let text = text.strip_suffix(['?', '.']).unwrap_or(text);
    for (initial, sep) in [(" from ", " to "), (" between ", " and ")] {
        if let Some((subject, dates)) = text.rsplit_once(initial)
            && let Some((a, b)) = dates.split_once(sep)
            && year(a)
            && year(b)
            && a != b
        {
            let (metric, operation) = movement(subject)?;
            return Some(Request {
                first: field(metric, a)?,
                second: field(metric, b)?,
                operation,
            });
        }
    }
    let (body, period) = text
        .rsplit_once(" in ")
        .or_else(|| text.rsplit_once(" for "))?;
    if !year(period) {
        return None;
    }
    if let Some(query) = ["what was ", "what is ", "calculate "]
        .into_iter()
        .find_map(|s| body.strip_prefix(s))
    {
        let subject = query.strip_prefix("the ").unwrap_or(query);
        let noun = subject.strip_suffix(" as a percentage").unwrap_or(subject);
        let kind = noun
            .strip_suffix(" profit margin")
            .or_else(|| noun.strip_suffix(" margin"))?;
        let names = match kind {
            "gross" => vec!["gross profit", "cost of sales", "cost of goods sold"],
            "operating" => vec!["operating income", "operating profit"],
            "net" => vec!["net income", "net profit"],
            _ => return None,
        };
        return Some(Request {
            first: Field {
                names,
                year: period,
            },
            second: Field {
                names: vec![
                    "revenue",
                    "total revenue",
                    "sales",
                    "net sales",
                    "sales revenue",
                ],
                year: period,
            },
            operation: Operation::Share(OutputUnit::Percent),
        });
    }
    share(body, period)
}

pub(super) fn stages(question: &str) -> Option<Request<'_>> {
    let q = question.trim().trim_end_matches(['?', '.']);
    if let Some((subject, labels)) = q.rsplit_once(" from ")
        && let Some((start, end)) = labels.split_once(" to ")
    {
        let start = start.strip_suffix(" back").unwrap_or(start);
        field(start, "")?;
        field(end, "")?;
        let (metric, operation) = movement(subject)?;
        return (start != end).then_some(Request {
            first: field(metric, start)?,
            second: field(metric, end)?,
            operation,
        });
    }
    let (body, stage) = q.rsplit_once(" at ")?;
    field(stage, "")?;
    share(body, stage)
}

fn share<'a>(body: &'a str, period: &'a str) -> Option<Request<'a>> {
    let (unit, pair) = body.strip_prefix("what ")?.split_once(" of ")?;
    let unit = match unit {
        "percentage" | "percent" => OutputUnit::Percent,
        "fraction" | "share" | "proportion" => OutputUnit::Ratio,
        _ => return None,
    };
    let (base, part) = if let Some((base, verb)) = pair.split_once(" did ") {
        (
            base,
            verb.strip_suffix(" represent")
                .or_else(|| verb.strip_suffix(" account for"))?,
        )
    } else {
        [
            " came from ",
            " was attributable to ",
            " was generated by ",
            " was ",
        ]
        .into_iter()
        .find_map(|s| pair.split_once(s))?
    };
    if base == part {
        return None;
    }
    Some(Request {
        first: field(part, period)?,
        second: field(base, period)?,
        operation: Operation::Share(unit),
    })
}
