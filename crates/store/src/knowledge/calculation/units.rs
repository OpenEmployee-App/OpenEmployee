//! Presentation is part of the approved specification, not a guess based on
//! the result's magnitude or the wording of an earlier question.
use super::{Error, Formula};
use openemployee_domain::calculation::{Constant, Operand, Operator, Step};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputUnit {
    Ratio,
    Percent,
    PercentagePoints,
}

impl OutputUnit {
    pub fn operation(self) -> Operator {
        match self {
            Self::Ratio | Self::Percent => Operator::Divide,
            Self::PercentagePoints => Operator::Subtract,
        }
    }

    pub fn conversion(self, index: usize) -> Option<Step> {
        (self != Self::Ratio).then(|| Step {
            operator: Operator::Multiply,
            arguments: vec![Operand::Step(index), Operand::Constant(Constant::Hundred)],
        })
    }

    pub fn check(self, formula: &Formula) -> Result<(), Error> {
        let invalid = || Error::Invalid("the formula does not match its output unit");
        let tail = if self == Self::Ratio { 1 } else { 2 };
        let index = formula.steps.len().checked_sub(tail).ok_or_else(invalid)?;
        let base = &formula.steps[index];
        if base.operator != self.operation()
            || base.arguments.len() != 2
            || base.arguments.iter().enumerate().any(|(side, arg)| {
                matches!(arg, Operand::Constant(_))
                    && !(side == 1
                        && self != Self::PercentagePoints
                        && *arg == Operand::Constant(Constant::One))
            })
            || self.conversion(index).as_ref() != formula.steps.get(index + 1)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calculation::Specification;
    use openemployee_domain::calculation::{ResultValue, numbers};
    use serde_json::json;

    #[test]
    fn historical_quotients_keep_their_wire_format_and_value() {
        let original = json!({
            "inputs":[
                {"citation_id":"2b573c7d-e12e-4274-8140-d38feca06527","offset":0},
                {"citation_id":"2b573c7d-e12e-4274-8140-d38feca06527","offset":2}
            ],
            "formula":{"places":3,"steps":[{"operator":"divide","arguments":[{"input":0},{"input":1}]}]}
        });
        let mut spec: Specification = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(json!(spec), original);
        let inputs = numbers("1 6");
        let original_steps = spec.formula.evaluate(&inputs).unwrap();
        assert!(matches!(&original_steps[0],ResultValue::Decimal{display,..} if display=="0.167"));
        spec.output_unit = Some(OutputUnit::Ratio);
        assert!(spec.references().is_ok());
        assert_eq!(spec.formula.evaluate(&inputs).unwrap(), original_steps);
        assert_ne!(
            super::super::hash(&spec).unwrap(),
            super::super::hash(&original).unwrap()
        );
        spec.output_unit = Some(OutputUnit::Percent);
        assert!(spec.references().is_err());
        spec.formula.steps.push(Step {
            operator: Operator::Multiply,
            arguments: vec![Operand::Step(0), Operand::Constant(Constant::Hundred)],
        });
        assert!(spec.references().is_ok());
        assert!(matches!(&spec.formula.evaluate(&inputs).unwrap()[1],
            ResultValue::Decimal{display,numerator,denominator} if display=="16.667" && numerator=="50" && denominator=="3"));
        spec.output_unit = Some(OutputUnit::PercentagePoints);
        assert!(spec.references().is_err());
        spec.formula.steps[0].operator = Operator::Subtract;
        assert!(spec.references().is_ok());
        spec.formula.steps[1].arguments[1] = Operand::Constant(Constant::Thousand);
        assert!(spec.references().is_err());
    }
}
