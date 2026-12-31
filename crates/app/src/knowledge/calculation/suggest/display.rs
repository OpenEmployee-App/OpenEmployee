//! Explicitly requested display units for additive amounts in financial notes.
use super::*;

pub(super) struct Display {
    power: i16,
    pub(super) subject: String,
    amounts: BTreeMap<(Uuid, usize), Option<i16>>,
}

fn unit(word: &str) -> Option<i16> {
    match word {
        "thousand" | "thousands" => Some(3),
        "million" | "millions" => Some(6),
        "billion" | "billions" => Some(9),
        _ => None,
    }
}

fn requested(question: &str) -> Option<(String, i16)> {
    let lower = question.to_ascii_lowercase();
    let query = lower.trim_end_matches([' ', '?', '.', ')']);
    let (subject, amount) = query.rsplit_once(" in ")?;
    let subject = subject.trim_end_matches([' ', ',']);
    if ![
        "what was ",
        "what is ",
        "what were ",
        "how much ",
        "calculate ",
    ]
    .iter()
    .any(|start| subject.starts_with(start))
        || !amount.ends_with('s')
        || subject.contains(['%', '/', '?', ';', '\''])
        || subject.split(|c: char| !c.is_alphanumeric()).any(|s| {
            unit(s).is_some()
                || matches!(
                    s,
                    "not"
                        | "never"
                        | "without"
                        | "except"
                        | "instead"
                        | "percent"
                        | "percentage"
                        | "ratio"
                        | "rate"
                        | "per"
                        | "times"
                        | "margin"
                        | "fraction"
                        | "multiple"
                        | "shares"
                        | "workforce"
                        | "people"
                        | "headcount"
                        | "employees"
                        | "units"
                )
        })
    {
        return None;
    }
    Some((subject.to_owned(), unit(amount)?))
}

pub(super) fn printed(text: &str, n: &openemployee_domain::calculation::Number) -> Option<i16> {
    // A lone dollar sign does not establish the scale of other amounts in a list.
    let left = text[..n.offset].trim_end_matches(' ');
    let prefix = if n.raw.trim_start_matches(['-', '+', '(']).starts_with('$') {
        text.get(..n.offset)?
    } else {
        left.strip_suffix('$')?
    };
    if prefix.ends_with(|c: char| !c.is_whitespace() && !matches!(c, ':' | '=')) {
        return None;
    }
    let right = text[n.offset + n.raw.len()..].strip_prefix(' ')?;
    let end = right
        .find(|c: char| !c.is_alphabetic())
        .unwrap_or(right.len());
    let suffix = &right[end..];
    if !suffix.is_empty() && !suffix.starts_with([' ', ',', '.', ';', '\n', '\r', '\t']) {
        return None;
    }
    let qualifier = suffix
        .split_ascii_whitespace()
        .next()
        .unwrap_or_default()
        .trim_end_matches(|c: char| !c.is_alphabetic())
        .to_ascii_lowercase();
    if suffix.trim_start().starts_with('/')
        || matches!(qualifier.as_str(), "per" | "or" | "to")
        || unit(&qualifier).is_some()
    {
        return None;
    }
    let scale = right[..end].to_ascii_lowercase();
    if scale.ends_with('s') {
        return None;
    }
    unit(&scale)
}

pub(super) fn qualified(row: &KnowledgeHit) -> bool {
    row.title
        .split(|c: char| !c.is_alphabetic())
        .chain(row.excerpt.split(|c: char| !c.is_alphabetic()))
        .any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "usd"
                    | "cad"
                    | "aud"
                    | "nzd"
                    | "hkd"
                    | "sgd"
                    | "twd"
                    | "mxn"
                    | "jmd"
                    | "canadian"
                    | "australian"
                    | "singapore"
                    | "zealand"
                    | "kong"
            )
        })
}

impl Display {
    pub(super) fn for_request(question: &str, rows: &[KnowledgeHit]) -> Option<Self> {
        let (subject, power) = requested(question)?;
        let mut amounts = BTreeMap::new();
        for row in rows {
            if crate::documents::files::table_cells(&row.locator, &row.excerpt).is_some() {
                continue;
            }
            // A dollar symbol is not an exchange rate. Scope the feature to
            // one unqualified denomination; never mix explicitly named ones.
            let qualified = qualified(row);
            for n in complete_numbers(&row.excerpt) {
                if let Some(p) = printed(&row.excerpt, &n) {
                    amounts.insert((row.citation_id, n.offset), (!qualified).then_some(p));
                }
            }
        }
        (!amounts.is_empty()).then_some(Self {
            power,
            subject,
            amounts,
        })
    }

    pub(super) fn guide(&self, choices: &Choices) -> String {
        let mut groups: BTreeMap<i16, Vec<&str>> = BTreeMap::new();
        for (name, s) in choices {
            if let Some(Some(p)) = self.amounts.get(&(s.citation_id, s.offset)) {
                groups.entry(*p).or_default().push(name);
            }
        }
        if groups.is_empty() {
            return String::new();
        }
        format!(
            "\nThe question requests a displayed amount. For a total, difference, average or direct lookup using only references from one of these same-scale groups, select the raw amounts and write the operation WITHOUT any scale multiplier or divisor. The application converts the result to the requested display unit. A single lookup is SUM of one reference. Use only individual source references inside SUM and AVERAGE. Do not combine different reporting scales without conversion. A count or Boolean comparison cannot answer an amount question. These groups describe printed units only, not which evidence answers the question: {:?}.",
            groups.values().collect::<Vec<_>>()
        )
    }

    pub(super) fn convert(&self, program: &mut Specification) -> bool {
        if program.inputs.is_empty() {
            return true;
        }
        let selected: Vec<_> = program
            .inputs
            .iter()
            .map(|s| self.amounts.get(&(s.citation_id, s.offset)))
            .collect();
        if selected.iter().all(|v| v.is_none()) {
            return true;
        }
        if program.formula.steps.last().is_some_and(|step| {
            matches!(
                step.operator,
                Operator::Greater
                    | Operator::Equal
                    | Operator::Count
                    | Operator::PercentageChange
                    | Operator::RelativeChange
            )
        }) {
            return false;
        }
        let Some(powers) = selected
            .into_iter()
            .map(|s| s.copied().flatten())
            .collect::<Option<Vec<_>>>()
        else {
            return !program.formula.steps.iter().any(|step| {
                matches!(
                    step.operator,
                    Operator::Add
                        | Operator::Subtract
                        | Operator::Sum
                        | Operator::Average
                        | Operator::Minimum
                        | Operator::Maximum
                )
            });
        };
        // Every selected operand is a monetary amount. A rate, a product
        // of two amounts or a unitless quotient cannot be displayed as one.
        if program.output_unit.is_some() {
            return false;
        }
        // Track the unit through every step, including explicit conversions.
        // Scaling the result cannot repair an addition of mismatched amounts.
        let power = match scales::dollar_power(program, powers) {
            Ok(Some(power)) => power,
            Ok(None) | Err(()) => return false,
        };
        let steps = &mut program.formula.steps;
        if power == self.power {
            return true;
        }
        // Do not silently reverse a model's explicit but incorrect conversion.
        if steps.iter().any(|step| {
            step.arguments.iter().any(|a| {
                matches!(
                    a,
                    Operand::Constant(
                        Constant::Hundred
                            | Constant::Thousand
                            | Constant::Million
                            | Constant::Billion
                    )
                )
            })
        }) {
            return false;
        }
        let difference = power - self.power;
        if steps.len() >= 64 {
            return false;
        }
        steps.push(Step {
            operator: if difference > 0 {
                Operator::Multiply
            } else {
                Operator::Divide
            },
            arguments: vec![
                Operand::Step(steps.len() - 1),
                Operand::Constant(if difference.abs() == 3 {
                    Constant::Thousand
                } else {
                    Constant::Million
                }),
            ],
        });
        true
    }
}
