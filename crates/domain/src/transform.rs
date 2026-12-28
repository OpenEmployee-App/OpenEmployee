use serde::{Deserialize, Serialize};

use crate::Error;

pub const MAX_MODULE_BYTES: usize = 1_048_576;
pub const MAX_MEMORY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_TABLE_ELEMENTS: usize = 1024;
pub const FUEL: u64 = 100_000;
pub const MAX_LEDGER_ROWS: usize = 256;
pub const MAX_LEDGER_BYTES: i64 = 8192;

#[derive(Debug, Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransformKind {
    #[default]
    Integer,
    LedgerSumV1,
}

impl TransformKind {
    pub fn is_integer(&self) -> bool {
        *self == Self::Integer
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged, deny_unknown_fields)]
pub enum TransformInput {
    Integer(i64),
    Ledger { amounts_minor: Vec<i64> },
}

impl TransformInput {
    /// Keep the scalar wire format. A one-line ledger is still a different
    /// contract and must not inherit a scalar release's approval.
    pub fn values_for(&self, kind: TransformKind) -> Result<&[i64], Error> {
        match (kind, self) {
            (TransformKind::Integer, Self::Integer(value)) => Ok(std::slice::from_ref(value)),
            (TransformKind::LedgerSumV1, Self::Ledger { amounts_minor })
                if (1..=MAX_LEDGER_ROWS).contains(&amounts_minor.len()) =>
            {
                Ok(amounts_minor)
            }
            _ => Err(Error::Invalid(
                "input does not match the reviewed transform",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    #[test]
    fn scalar_approval_does_not_include_a_ledger_even_when_the_value_is_the_same() {
        let scalar = from_value::<TransformInput>(json!(42)).unwrap();
        let ledger = from_value::<TransformInput>(json!({"amounts_minor":[42]})).unwrap();
        assert!(scalar.values_for(TransformKind::LedgerSumV1).is_err());
        assert!(ledger.values_for(TransformKind::Integer).is_err());
        assert_eq!(scalar.values_for(TransformKind::Integer).unwrap(), &[42]);
        for (count, valid) in [(0, false), (1, true), (256, true), (257, false)] {
            let case = TransformInput::Ledger {
                amounts_minor: vec![i64::MIN; count],
            };
            assert_eq!(case.values_for(TransformKind::LedgerSumV1).is_ok(), valid);
        }
        for invalid in [
            json!([1, 2]),
            json!({"amounts_minor":[1.5]}),
            json!({"amounts_minor":[u64::MAX]}),
            json!({"amounts_minor":["12"]}),
            json!({"amounts_minor":[1], "path":"not-an-input"}),
        ] {
            assert!(from_value::<TransformInput>(invalid).is_err());
        }
    }
}
