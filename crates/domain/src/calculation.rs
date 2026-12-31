//! Bounded arithmetic over selected evidence. No generated SQL, host code or binary floats.
use crate::Error;
use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{One, Signed, Zero};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_INPUTS: usize = 128;
mod grounding;
pub use grounding::{cell_amount, complete_numbers, source_number};
const MAX_STEPS: usize = 64;
const MAX_BITS: u64 = 4096;
mod grid;
pub use grid::{Cell, column, table_cells, worksheet_address};

fn arabic_digit(c: char) -> bool {
    matches!(c, '\u{0660}'..='\u{0669}' | '\u{06f0}'..='\u{06f9}')
}

// Translate arithmetic syntax only. The evidence, byte positions and
// receipt always use the original spelling. Never infer a comma locale.
fn arabic_decimal(text: &str) -> Option<String> {
    let zero = match text.chars().next()? {
        '\u{0660}'..='\u{0669}' => '\u{0660}',
        '\u{06f0}'..='\u{06f9}' => '\u{06f0}',
        _ => return None,
    };
    let mut ascii = String::with_capacity(text.len());
    for c in text.chars() {
        ascii.push(match c {
            '\u{066b}' => '.',
            '\u{066c}' => ',',
            _ => char::from_digit((c as u32).checked_sub(zero as u32)?, 10)?,
        });
    }
    Some(ascii)
}

// Preserve the original byte span in receipts. Only the exact arithmetic
// parser and the complete-quantity check need the unsigned decimal body.
fn dollar_debit(text: &str) -> Option<&str> {
    const GAP: [char; 3] = [' ', '\u{a0}', '\u{202f}'];
    let inner = text.strip_prefix('(')?.strip_suffix(')')?;
    let marked = inner.strip_prefix(GAP).unwrap_or(inner).strip_prefix('$')?;
    let amount = marked.strip_prefix(GAP).unwrap_or(marked);
    let body = amount.strip_suffix(GAP).unwrap_or(amount);
    body.bytes()
        .all(|b| b.is_ascii_digit() || b == b',' || b == b'.')
        .then_some(body)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Ratio {
    n: BigInt,
    d: BigInt,
}

impl Ratio {
    fn checked(mut n: BigInt, mut d: BigInt) -> Result<Self, Error> {
        if d.is_zero() {
            return Err(Error::Invalid("division by zero"));
        }
        if d.is_negative() {
            n = -n;
            d = -d;
        }
        let common = n.gcd(&d);
        n /= &common;
        d /= common;
        if n.bits() > MAX_BITS || d.bits() > MAX_BITS {
            return Err(Error::Invalid("calculation magnitude"));
        }
        Ok(Self { n, d })
    }

    fn whole(n: i64) -> Self {
        Self {
            n: n.into(),
            d: BigInt::one(),
        }
    }

    fn decimal(text: &str) -> Result<Self, Error> {
        let malformed = Error::Invalid("source decimal");
        if text.is_empty() || text.len() > 96 {
            return Err(malformed);
        }
        let (negative, body) = if let Some(debit) = dollar_debit(text) {
            (true, debit)
        } else if text.starts_with('(') && text.ends_with(')') {
            (true, &text[1..text.len() - 1])
        } else if let Some(rest) = text.strip_prefix('-') {
            (true, rest)
        } else {
            (false, text.strip_prefix('+').unwrap_or(text))
        };
        let body = body.strip_prefix('$').unwrap_or(body);
        let percent = body.ends_with(['%', '\u{066a}']);
        let body = if let Some(amount) = body.strip_suffix('%') {
            amount
                .strip_suffix([' ', '\u{a0}', '\u{202f}'])
                .unwrap_or(amount)
        } else {
            body.strip_suffix('\u{066a}').unwrap_or(body)
        };
        let normalized;
        let body = if body.is_ascii() && !text.contains('\u{066a}') {
            body
        } else {
            normalized = arabic_decimal(body).ok_or(Error::Invalid("source decimal"))?;
            &normalized
        };
        let (units, fraction) = body.split_once('.').unwrap_or((body, ""));
        let groups = units.split(',').collect::<Vec<_>>();
        if (units.is_empty() && fraction.is_empty())
            || (body.contains('.') && fraction.is_empty())
            || (groups.len() > 1
                && (!(1..=3).contains(&groups[0].len())
                    || groups[1..].iter().any(|group| group.len() != 3)))
            || groups
                .iter()
                .any(|s| !s.bytes().all(|c| c.is_ascii_digit()))
            || !fraction.bytes().all(|c| c.is_ascii_digit())
        {
            return Err(malformed);
        }
        let digits = groups.concat() + fraction;
        let n = BigInt::parse_bytes(digits.as_bytes(), 10).ok_or(malformed)?;
        let scale = fraction.len() as u32 + if percent { 2 } else { 0 };
        Self::checked(if negative { -n } else { n }, BigInt::from(10).pow(scale))
    }

    fn compare(&self, other: &Self) -> std::cmp::Ordering {
        (&self.n * &other.d).cmp(&(&other.n * &self.d))
    }

    fn plus(&self, other: &Self) -> Result<Self, Error> {
        Self::checked(&self.n * &other.d + &other.n * &self.d, &self.d * &other.d)
    }

    fn display(&self, places: u8) -> String {
        let scaled = self.n.abs() * BigInt::from(10).pow(places.into());
        let (mut whole, rem) = scaled.div_rem(&self.d);
        let twice = rem * 2u8;
        if twice > self.d || (twice == self.d && whole.is_odd()) {
            whole += 1;
        }
        let mut value = whole.to_string();
        let places = usize::from(places);
        if places > 0 {
            if value.len() <= places {
                value = "0".repeat(places + 1 - value.len()) + &value;
            }
            value.insert(value.len() - places, '.');
        }
        if self.n.is_negative() && !whole.is_zero() {
            value.insert(0, '-')
        }
        value
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Number {
    /// UTF-8 byte offset into the authorized, immutable passage.
    pub offset: usize,
    pub raw: String,
    pub numerator: String,
    pub denominator: String,
}

impl Number {
    pub fn has_unit_mark(&self) -> bool {
        self.raw.contains(['$', '%', '\u{066a}'])
    }
}

pub fn numbers(text: &str) -> Vec<Number> {
    let b = text.as_bytes();
    let mut at = 0;
    let mut values = vec![];
    while at < b.len() {
        let start = at;
        let mut p = at;
        let parens = b[p] == b'(';
        p += usize::from(matches!(b[p], b'(' | b'+' | b'-'));
        if b.get(p) == Some(&b'$') {
            p += 1;
        }
        if b.get(p).is_some_and(u8::is_ascii_digit)
            || (b.get(p) == Some(&b'.') && b.get(p + 1).is_some_and(u8::is_ascii_digit))
        {
            while p < b.len()
                && (b[p].is_ascii_digit()
                    || (matches!(b[p], b'.' | b',')
                        && b.get(p + 1).is_some_and(u8::is_ascii_digit)))
            {
                p += 1;
            }
        } else if let Some(rest) = text.get(p..).filter(|s| s.starts_with(arabic_digit)) {
            let tail = rest
                .trim_start_matches(|c| arabic_digit(c) || matches!(c, '\u{066b}' | '\u{066c}'));
            p += rest.len() - tail.len();
            if tail.starts_with('\u{066a}') {
                p += '\u{066a}'.len_utf8();
            }
        } else {
            at += 1;
            continue;
        }
        if b.get(p) == Some(&b'%') {
            p += 1;
        }
        if parens {
            if b.get(p) != Some(&b')') {
                at += 1;
                continue;
            }
            p += 1;
        }
        at = p;
        if (start > 0
            && (b[start - 1].is_ascii_alphanumeric()
                || matches!(b[start - 1], b'_' | b'+' | b'-' | b'.')))
            || b.get(p)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        {
            continue;
        }
        let raw = &text[start..p];
        if let Ok(value) = Ratio::decimal(raw) {
            values.push(Number {
                offset: start,
                raw: raw.to_string(),
                numerator: value.n.to_string(),
                denominator: value.d.to_string(),
            });
        }
    }
    values
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Constant {
    One,
    Two,
    Three,
    Four,
    Hundred,
    Thousand,
    Million,
    Billion,
}

impl Constant {
    fn number(self) -> Ratio {
        Ratio::whole(match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Three => 3,
            Self::Four => 4,
            Self::Hundred => 100,
            Self::Thousand => 1_000,
            Self::Million => 1_000_000,
            Self::Billion => 1_000_000_000,
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Operand {
    Input(usize),
    Step(usize),
    Constant(Constant),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    Add,
    Subtract,
    Multiply,
    Divide,
    /// The magnitude is derived from the signed source, never a second input.
    Absolute,
    /// Final result in percent units; arguments are ending and starting amounts.
    PercentageChange,
    /// The same signed change per unit of the positive baseline.
    RelativeChange,
    Sum,
    Average,
    Minimum,
    Maximum,
    Count,
    Greater,
    Equal,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub operator: Operator,
    pub arguments: Vec<Operand>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Formula {
    pub steps: Vec<Step>,
    pub places: u8,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResultValue {
    Decimal {
        numerator: String,
        denominator: String,
        display: String,
    },
    Boolean {
        value: bool,
    },
}

impl Formula {
    pub fn evaluate(&self, inputs: &[Number]) -> Result<Vec<ResultValue>, Error> {
        if !(1..=MAX_INPUTS).contains(&inputs.len())
            || !(1..=MAX_STEPS).contains(&self.steps.len())
            || self.places > 18
        {
            return Err(Error::Invalid("calculation limits"));
        }
        let originals = inputs
            .iter()
            .map(|v| Ratio::decimal(&v.raw))
            .collect::<Result<Vec<_>, _>>()?;
        let mut previous: Vec<Ratio> = vec![];
        let mut proof = Vec::new();
        let mut used_inputs = BTreeSet::new();
        let mut used_steps = BTreeSet::new();

        for (index, step) in self.steps.iter().enumerate() {
            use Operator::*;
            let aggregate = matches!(step.operator, Sum | Average | Minimum | Maximum | Count);
            if !(1..=MAX_INPUTS).contains(&step.arguments.len())
                || (!aggregate
                    && step.arguments.len() != if step.operator == Absolute { 1 } else { 2 })
                || (aggregate
                    && (step
                        .arguments
                        .iter()
                        .any(|a| !matches!(a, Operand::Input(_)))
                        || step
                            .arguments
                            .iter()
                            .collect::<std::collections::HashSet<_>>()
                            .len()
                            != step.arguments.len()))
                || step
                    .arguments
                    .iter()
                    .all(|a| matches!(a, Operand::Constant(_)))
            {
                return Err(Error::Invalid("formula arguments"));
            }
            let args = step
                .arguments
                .iter()
                .map(|arg| match *arg {
                    Operand::Constant(c) => Ok(c.number()),
                    Operand::Input(i) => {
                        used_inputs.insert(i);
                        originals
                            .get(i)
                            .cloned()
                            .ok_or(Error::Invalid("input reference"))
                    }
                    Operand::Step(i) => {
                        used_steps.insert(i);
                        previous
                            .get(i)
                            .cloned()
                            .ok_or(Error::Invalid("prior step reference"))
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            let a = &args[0];
            let answer = match step.operator {
                Add => a.plus(&args[1])?,
                Subtract => {
                    Ratio::checked(&a.n * &args[1].d - &args[1].n * &a.d, &a.d * &args[1].d)?
                }
                Multiply => Ratio::checked(&a.n * &args[1].n, &a.d * &args[1].d)?,
                Divide => Ratio::checked(&a.n * &args[1].d, &a.d * &args[1].n)?,
                Absolute => Ratio::checked(a.n.abs(), a.d.clone())?,
                PercentageChange | RelativeChange => {
                    let start = &args[1];
                    if index + 1 != self.steps.len()
                        || !start.n.is_positive()
                        || step
                            .arguments
                            .iter()
                            .any(|v| matches!(v, Operand::Constant(_)))
                    {
                        return Err(Error::Invalid(
                            "percentage change needs two amounts and a positive starting value",
                        ));
                    }
                    let scale = if step.operator == PercentageChange {
                        100u8
                    } else {
                        1
                    };
                    Ratio::checked((&a.n * &start.d - &start.n * &a.d) * scale, &a.d * &start.n)?
                }
                Sum | Average => {
                    let sum = args.iter().try_fold(Ratio::whole(0), |s, x| s.plus(x))?;
                    if step.operator == Average {
                        Ratio::checked(sum.n, sum.d * args.len())?
                    } else {
                        sum
                    }
                }
                Minimum => args.iter().min_by(|x, y| x.compare(y)).unwrap().clone(),
                Maximum => args.iter().max_by(|x, y| x.compare(y)).unwrap().clone(),
                Count => Ratio::whole(args.len() as i64),
                Greater | Equal => {
                    if index + 1 != self.steps.len() {
                        return Err(Error::Invalid("comparison must be final"));
                    }
                    let value = if step.operator == Greater {
                        a.compare(&args[1]).is_gt()
                    } else {
                        a == &args[1]
                    };
                    proof.push(ResultValue::Boolean { value });
                    continue;
                }
            };
            proof.push(ResultValue::Decimal {
                numerator: answer.n.to_string(),
                denominator: answer.d.to_string(),
                display: answer.display(self.places),
            });
            previous.push(answer);
        }
        if used_inputs.len() != inputs.len() || used_steps.len() + 1 != self.steps.len() {
            return Err(Error::Invalid("unused calculation step or input"));
        }
        Ok(proof)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operand::{Input, Step as Prior};
    use Operator::*;

    fn formula(op: Operator, arguments: Vec<Operand>) -> Formula {
        Formula {
            steps: vec![Step {
                operator: op,
                arguments,
            }],
            places: 2,
        }
    }

    #[test]
    fn exact_intermediates_are_not_display_values() {
        let inputs = numbers("A: 1\tB: 3");
        let mut f = formula(Divide, vec![Input(0), Input(1)]);
        f.steps.push(Step {
            operator: Multiply,
            arguments: vec![Prior(0), Input(1)],
        });
        let output = f.evaluate(&inputs).unwrap();
        assert!(
            matches!(&output[0],ResultValue::Decimal{numerator,denominator,display}
            if numerator=="1" && denominator=="3" && display=="0.33")
        );
        assert!(matches!(&output[1],ResultValue::Decimal{display,..} if display=="1.00"));
        for (text, expected) in [
            ("1.005", "1.00"),
            ("1.015", "1.02"),
            ("-1.005", "-1.00"),
            ("-0.004", "0.00"),
        ] {
            assert_eq!(Ratio::decimal(text).unwrap().display(2), expected);
        }
    }

    #[test]
    fn magnitude_uses_one_signed_source_or_exact_intermediate() {
        let mut change = formula(Subtract, vec![Input(0), Input(1)]);
        change.steps.push(Step {
            operator: Absolute,
            arguments: vec![Prior(0)],
        });
        let result = change.evaluate(&numbers("2.125 5.75")).unwrap();
        assert!(matches!(&result[0], ResultValue::Decimal {numerator, ..} if numerator == "-29"));
        assert!(
            matches!(&result[1], ResultValue::Decimal {numerator, denominator, ..}
            if numerator == "29" && denominator == "8")
        );
        for args in [
            vec![],
            vec![Input(0), Input(0)],
            vec![Operand::Constant(super::Constant::One)],
        ] {
            assert!(formula(Absolute, args).evaluate(&numbers("(85)")).is_err());
        }
    }

    #[test]
    fn percentage_change_uses_the_unrounded_positive_start_as_its_base() {
        let mut f = formula(PercentageChange, vec![Input(0), Input(1)]);
        let value = f.evaluate(&numbers("0.0004 0.0003")).unwrap();
        assert!(
            matches!(&value[0], ResultValue::Decimal {numerator,denominator,display}
            if numerator == "100" && denominator == "3" && display == "33.33")
        );
        for (amounts, display) in [
            ("1 8", "-87.50"),
            ("0 3", "-100.00"),
            ("(3) 2", "-250.00"),
            ("5 5", "0.00"),
        ] {
            assert!(matches!(&f.evaluate(&numbers(amounts)).unwrap()[0],
                ResultValue::Decimal {display: shown,..} if shown == display));
        }
        for amounts in ["3 0", "3 -2", "3 (1.25)"] {
            assert!(f.evaluate(&numbers(amounts)).is_err());
        }
        assert!(
            formula(
                PercentageChange,
                vec![Input(0), Operand::Constant(super::Constant::One)]
            )
            .evaluate(&numbers("3"))
            .is_err()
        );
        f.steps.push(Step {
            operator: Add,
            arguments: vec![Prior(0), Input(1)],
        });
        assert!(f.evaluate(&numbers("3 2")).is_err());
    }

    #[test]
    fn numeric_spans_cover_whole_tokens_not_partial_groupings_or_ids() {
        let text = "INV-905: $1,240.50; (40.25) or 5%. Invalid 1,23 and 1.2.3.";
        let v = numbers(text);
        assert_eq!(
            v.iter().map(|n| n.raw.as_str()).collect::<Vec<_>>(),
            ["$1,240.50", "(40.25)", "5%"]
        );
        assert_eq!(v[2].denominator, "20");
        assert!(v.iter().all(|n| text[n.offset..].starts_with(&n.raw)));
        let avg = formula(Average, vec![Input(0), Input(1), Input(2)]);
        assert!(
            matches!(&avg.evaluate(&v).unwrap()[0],ResultValue::Decimal{display,..} if display=="400.10")
        );
    }

    #[test]
    fn reject_nonfinite_duplicated_unused_and_future_operands() {
        let v = numbers("2 0");
        for f in [
            formula(Divide, vec![Input(0), Input(1)]),
            formula(Add, vec![Prior(0), Input(1)]),
            formula(Sum, vec![Input(0), Input(0), Input(1)]),
            formula(Maximum, vec![Input(0)]),
            formula(Equal, vec![Input(1), Input(2)]),
        ] {
            assert!(f.evaluate(&v).is_err())
        }
        let mut f = formula(Multiply, vec![Input(0), Input(0)]);
        for i in 0..15 {
            f.steps.push(Step {
                operator: Multiply,
                arguments: vec![Prior(i), Prior(i)],
            });
        }
        assert!(f.evaluate(&v[..1]).is_err());
    }
}
