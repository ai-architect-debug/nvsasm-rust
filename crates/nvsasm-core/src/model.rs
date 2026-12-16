//! Exact evaluation of CuAssembler-style models, independent of SASS parsing.
//! Runtime inputs are feature values and modifiers, never reference opcodes.
use crate::target::Backend;
use num_bigint::BigInt;
use num_traits::{ToPrimitive, Zero};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use thiserror::Error;

pub const SCHEMA_VERSION: u32 = 1;
const MAX_FEATURES: usize = 1024;
const MAX_CONSTRAINTS: usize = 1024;
const MAX_INTEGER_DIGITS: usize = 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSpec {
    pub key: String,
    pub backend: Backend,
    pub modifiers: Vec<String>,
    pub value_count: usize,
    pub coefficients: Vec<String>,
    pub denominator: String,
    pub constraints: Vec<Vec<String>>,
    /// A contradictory model is quarantined, not silently trusted.
    pub conflict_count: usize,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub values: Vec<String>,
    pub modifiers: Vec<String>,
    pub expected: String,
    /// Optional paired SASS evidence, consumed by verifiers only.
    #[serde(default)]
    pub instruction: Option<String>,
    #[serde(default)]
    pub pc: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRecord {
    pub model: ModelSpec,
    pub evidence: Vec<Evidence>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDatabase {
    pub schema_version: u32,
    pub parser_abi: String,
    pub source_sha256: String,
    pub models: Vec<ModelRecord>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ModelError {
    #[error("invalid model: {0}")]
    Invalid(String),
    #[error("model is quarantined: {0} conflicting records")]
    Conflicted(usize),
    #[error("unknown modifier: {0}")]
    UnknownModifier(String),
    #[error("expected {expected} values, received {actual}")]
    ValueCount { expected: usize, actual: usize },
    #[error("feature vector is outside the learned admissible subspace")]
    OutsideSpan,
    #[error("model result is not an exact integer")]
    NonIntegral,
    #[error("model result does not fit an unsigned 128-bit instruction")]
    OutOfRange,
}

pub fn parse_integer(s: &str) -> Result<BigInt, ModelError> {
    if s.is_empty() || s.len() > MAX_INTEGER_DIGITS {
        return Err(ModelError::Invalid("empty or excessive integer".into()));
    }
    let (negative, unsigned) = s.strip_prefix('-').map_or((false, s), |v| (true, v));
    let (radix, digits) = unsigned
        .strip_prefix("0x")
        .map_or((10, unsigned), |v| (16, v));
    if digits.is_empty()
        || !digits.bytes().all(|b| {
            if radix == 16 {
                b.is_ascii_hexdigit()
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return Err(ModelError::Invalid(format!("invalid integer {s:?}")));
    }
    let value = BigInt::parse_bytes(digits.as_bytes(), radix)
        .ok_or_else(|| ModelError::Invalid("invalid integer".into()))?;
    Ok(if negative { -value } else { value })
}

#[derive(Debug)]
pub struct EncodingModel {
    key: String,
    backend: Backend,
    modifiers: Vec<String>,
    value_count: usize,
    coefficients: Vec<BigInt>,
    denominator: BigInt,
    constraints: Vec<Vec<BigInt>>,
}

impl EncodingModel {
    pub fn compile(spec: &ModelSpec) -> Result<Self, ModelError> {
        if spec.conflict_count != 0 {
            return Err(ModelError::Conflicted(spec.conflict_count));
        }
        let count = spec
            .modifiers
            .len()
            .checked_add(spec.value_count)
            .ok_or_else(|| ModelError::Invalid("feature count overflow".into()))?;
        if count == 0
            || count > MAX_FEATURES
            || spec.coefficients.len() != count
            || spec.constraints.len() > MAX_CONSTRAINTS
        {
            return Err(ModelError::Invalid(
                "invalid feature/coefficient/constraint dimensions".into(),
            ));
        }
        let unique: HashSet<_> = spec.modifiers.iter().collect();
        if unique.len() != spec.modifiers.len()
            || spec.modifiers.iter().any(|m| m.is_empty())
            || spec.key.is_empty()
        {
            return Err(ModelError::Invalid(
                "empty key/modifier or duplicate modifiers".into(),
            ));
        }
        let denominator = parse_integer(&spec.denominator)?;
        if denominator <= BigInt::zero() {
            return Err(ModelError::Invalid("denominator must be positive".into()));
        }
        let parse_row = |r: &[String]| -> Result<Vec<BigInt>, ModelError> {
            if r.len() != count {
                return Err(ModelError::Invalid("ragged constraint matrix".into()));
            }
            r.iter().map(|s| parse_integer(s)).collect()
        };
        Ok(Self {
            key: spec.key.clone(),
            backend: spec.backend,
            modifiers: spec.modifiers.clone(),
            value_count: spec.value_count,
            coefficients: parse_row(&spec.coefficients)?,
            denominator,
            constraints: spec
                .constraints
                .iter()
                .map(|r| parse_row(r))
                .collect::<Result<_, _>>()?,
        })
    }

    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn backend(&self) -> Backend {
        self.backend
    }

    pub fn encode(&self, values: &[BigInt], modifiers: &[String]) -> Result<u128, ModelError> {
        if values.len() != self.value_count {
            return Err(ModelError::ValueCount {
                expected: self.value_count,
                actual: values.len(),
            });
        }
        if values.iter().any(|v| v.bits() > 4096) {
            return Err(ModelError::Invalid("input integer too large".into()));
        }
        for modifier in modifiers {
            if !self.modifiers.contains(modifier) {
                return Err(ModelError::UnknownModifier(modifier.clone()));
            }
        }
        let mut features: Vec<_> = self
            .modifiers
            .iter()
            .map(|m| BigInt::from(u8::from(modifiers.contains(m))))
            .collect();
        features.extend_from_slice(values);
        let dot = |row: &[BigInt]| {
            row.iter()
                .zip(&features)
                .map(|(a, b)| a * b)
                .sum::<BigInt>()
        };
        if self.constraints.iter().any(|r| !dot(r).is_zero()) {
            return Err(ModelError::OutsideSpan);
        }
        let numerator = dot(&self.coefficients);
        if &numerator % &self.denominator != BigInt::zero() {
            return Err(ModelError::NonIntegral);
        }
        (numerator / &self.denominator)
            .to_u128()
            .ok_or(ModelError::OutOfRange)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> ModelSpec {
        ModelSpec {
            key: "TEST_R".into(),
            backend: Backend::Sm80,
            modifiers: vec!["0_TEST".into()],
            value_count: 1,
            coefficients: vec!["0x100".into(), "2".into()],
            denominator: "1".into(),
            constraints: vec![],
            conflict_count: 0,
        }
    }
    fn encode(spec: &ModelSpec, value: i32) -> Result<u128, ModelError> {
        EncodingModel::compile(spec)?.encode(&[BigInt::from(value)], &["0_TEST".into()])
    }

    #[test]
    fn encodes_and_mutates_features_without_reference_words() {
        assert_eq!(encode(&spec(), 3).unwrap(), 262);
        assert_eq!(encode(&spec(), 4).unwrap(), 264);
        let model = EncodingModel::compile(&spec()).unwrap();
        assert!(matches!(
            model.encode(&[0.into()], &["0_OTHER".into()]),
            Err(ModelError::UnknownModifier(_))
        ));
    }

    #[test]
    fn arbitrary_precision_cancellation_exceeds_128_bits() {
        let mut s = spec();
        s.coefficients = vec![
            "0x10000000000000000000000000000000000".into(),
            "-0x10000000000000000000000000000000000".into(),
        ];
        assert_eq!(encode(&s, 1).unwrap(), 0);
        assert_eq!(encode(&s, 0), Err(ModelError::OutOfRange));
        assert_eq!(encode(&s, 2), Err(ModelError::OutOfRange));
    }

    #[test]
    fn rank_deficient_model_is_safe_only_inside_span() {
        let mut s = spec();
        s.constraints = vec![vec!["-7".into(), "1".into()]];
        assert_eq!(encode(&s, 7).unwrap(), 270);
        assert_eq!(encode(&s, 6), Err(ModelError::OutsideSpan));
    }

    #[test]
    fn exact_division_and_input_validation() {
        let mut s = spec();
        s.denominator = "3".into();
        assert_eq!(encode(&s, 1).unwrap(), 86);
        assert_eq!(encode(&s, 2), Err(ModelError::NonIntegral));
        s.denominator = "0".into();
        assert!(EncodingModel::compile(&s).is_err());
        s = spec();
        s.conflict_count = 1;
        assert_eq!(encode(&s, 1), Err(ModelError::Conflicted(1)));
        s = spec();
        s.constraints = vec![vec!["1".into()]];
        assert!(EncodingModel::compile(&s).is_err());
        for bad in ["1+2", "0x", "", " 1", "+1", "--1", "0x-1"] {
            assert!(parse_integer(bad).is_err());
        }
    }
}
