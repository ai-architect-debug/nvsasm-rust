//! Bounded, model-backed encoding of individual SM80/SM86 instructions.
//! No reference-word fallback, hardware-legality claim, or whole-cubin assembly.
use crate::{
    control::{ControlCode, ControlError},
    model::{EncodingModel, ModelDatabase, ModelError, SCHEMA_VERSION},
    syntax::{parse_instruction, ParseError, ParsedInstruction},
    target::Backend,
};
use std::collections::HashMap;
use thiserror::Error;

const PARSER_ABI: &str = "cuassembler-feature-vector-v1";
const SCHEDULING_MASK: u128 = 0x1ffffu128 << 105;
const MAX_MODELS: usize = 16_384;
const MAX_NAME_BYTES: usize = 256;
const MAX_MODIFIERS: usize = 1024;
const MAX_INPUT_BYTES: usize = 16_384;
const MAX_MATRIX_CELLS: usize = 131_072;

#[derive(Debug, Error)]
pub enum EncodeError {
    #[error("instruction encoding is unsupported for {0}; only sm_80/sm_86 are enabled")]
    UnsupportedBackend(Backend),
    #[error("invalid model database: {0}")]
    InvalidDatabase(String),
    #[error("encoder size limit exceeded: {0}")]
    Limit(&'static str),
    #[error("model {key:?} targets {actual}, but encoder requires {expected}")]
    TargetMismatch {
        key: String,
        expected: Backend,
        actual: Backend,
    },
    #[error("duplicate model key: {0}")]
    DuplicateKey(String),
    #[error("no model for instruction key {0:?}; no fallback is available")]
    UnknownKey(String),
    #[error("model {key:?} is quarantined: {conflicts} conflicting records")]
    Quarantined { key: String, conflicts: usize },
    #[error("model {key:?}: {source}")]
    Model {
        key: String,
        #[source]
        source: ModelError,
    },
    #[error("model {0:?} owns scheduling bits [121:105]; refusing poisoned payload")]
    SchedulingCollision(String),
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error(transparent)]
    Control(#[from] ControlError),
}

#[derive(Debug)]
pub struct EncodedInstruction {
    pub parsed: ParsedInstruction,
    /// Model result, with scheduling bits [121:105] required to be zero.
    pub payload: u128,
    /// Payload with the caller's explicit scheduling control inserted.
    pub word: u128,
}

impl EncodedInstruction {
    pub fn bytes(&self) -> [u8; 16] {
        self.word.to_le_bytes()
    }
}

/// Owns compiled arithmetic and quarantine metadata, never records or evidence.
#[derive(Debug)]
pub struct InstructionEncoder {
    backend: Backend,
    models: HashMap<String, EncodingModel>,
    quarantined: HashMap<String, usize>,
}

impl InstructionEncoder {
    pub fn from_database(db: &ModelDatabase, backend: Backend) -> Result<Self, EncodeError> {
        if !matches!(backend, Backend::Sm80 | Backend::Sm86) {
            return Err(EncodeError::UnsupportedBackend(backend));
        }
        if db.schema_version != SCHEMA_VERSION || db.parser_abi != PARSER_ABI {
            return Err(EncodeError::InvalidDatabase(format!(
                "expected schema {SCHEMA_VERSION}, parser ABI {PARSER_ABI:?}; got schema {}, ABI {:?}",
                db.schema_version, db.parser_abi
            )));
        }
        if db.models.is_empty() {
            return Err(EncodeError::InvalidDatabase("empty model list".into()));
        }
        if db.models.len() > MAX_MODELS {
            return Err(EncodeError::Limit("number of models"));
        }
        let mut encoder = Self {
            backend,
            models: HashMap::new(),
            quarantined: HashMap::new(),
        };
        let mut cells = 0usize;
        for record in &db.models {
            let spec = &record.model;
            if spec.backend != backend {
                return Err(EncodeError::TargetMismatch {
                    key: spec.key.clone(),
                    expected: backend,
                    actual: spec.backend,
                });
            }
            if spec.key.is_empty() || spec.key.len() > MAX_NAME_BYTES {
                return Err(EncodeError::InvalidDatabase(
                    "empty or excessive model key".into(),
                ));
            }
            if encoder.models.contains_key(&spec.key) || encoder.quarantined.contains_key(&spec.key)
            {
                return Err(EncodeError::DuplicateKey(spec.key.clone()));
            }
            if spec.conflict_count != 0 {
                encoder
                    .quarantined
                    .insert(spec.key.clone(), spec.conflict_count);
                continue;
            }
            if spec.modifiers.len() > MAX_MODIFIERS
                || spec.modifiers.iter().any(|m| m.len() > MAX_NAME_BYTES)
            {
                return Err(EncodeError::Limit("model modifiers"));
            }
            // Bound aggregate compilation work as well as each model's own limits.
            // Charging for empty rows also bounds their traversal and allocation.
            for row in std::iter::once(&spec.coefficients).chain(&spec.constraints) {
                cells = row
                    .len()
                    .checked_add(1)
                    .and_then(|n| cells.checked_add(n))
                    .filter(|&n| n <= MAX_MATRIX_CELLS)
                    .ok_or(EncodeError::Limit("aggregate model matrix cells"))?;
            }
            let model = EncodingModel::compile(spec).map_err(|source| EncodeError::Model {
                key: spec.key.clone(),
                source,
            })?;
            encoder.models.insert(spec.key.clone(), model);
        }
        Ok(encoder)
    }

    pub fn encode(
        &self,
        text: &str,
        pc: u64,
        control: ControlCode,
    ) -> Result<EncodedInstruction, EncodeError> {
        if text.len() > MAX_INPUT_BYTES {
            return Err(EncodeError::Limit("instruction text"));
        }
        let parsed = parse_instruction(text, self.backend, pc)?;
        if parsed.modifiers.len() > MAX_MODIFIERS {
            return Err(EncodeError::Limit("instruction modifiers"));
        }
        if let Some(&conflicts) = self.quarantined.get(&parsed.key) {
            return Err(EncodeError::Quarantined {
                key: parsed.key,
                conflicts,
            });
        }
        let model = self
            .models
            .get(&parsed.key)
            .ok_or_else(|| EncodeError::UnknownKey(parsed.key.clone()))?;
        let payload = model
            .encode(&parsed.values, &parsed.modifiers)
            .map_err(|source| EncodeError::Model {
                key: parsed.key.clone(),
                source,
            })?;
        // ControlCode::insert replaces this field; never use it to hide a bad model.
        if payload & SCHEDULING_MASK != 0 {
            return Err(EncodeError::SchedulingCollision(parsed.key));
        }
        let word = control.insert(payload, self.backend)?;
        Ok(EncodedInstruction {
            parsed,
            payload,
            word,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelRecord, ModelSpec};

    fn control(bits: u32) -> ControlCode {
        ControlCode::from_bits(bits).unwrap()
    }

    fn database(text: &str, backend: Backend) -> ModelDatabase {
        let parsed = parse_instruction(text, backend, 0).unwrap();
        // Deliberately synthetic arithmetic, not a measured hardware opcode.
        // The high bit probes preservation of the instruction's reuse region.
        let mut coefficients = vec!["0".into(); parsed.modifiers.len()];
        coefficients[0] = ((1u128 << 122) | 0x52).to_string();
        coefficients.extend((0..parsed.values.len()).map(|i| (1u128 << (8 + 8 * i)).to_string()));
        ModelDatabase {
            schema_version: SCHEMA_VERSION,
            parser_abi: PARSER_ABI.into(),
            source_sha256: String::new(),
            models: vec![ModelRecord {
                model: ModelSpec {
                    key: parsed.key,
                    backend,
                    modifiers: parsed.modifiers,
                    value_count: parsed.values.len(),
                    coefficients,
                    denominator: "1".into(),
                    constraints: vec![],
                    conflict_count: 0,
                },
                evidence: vec![],
            }],
        }
    }

    #[test]
    fn register_and_predicate_mutations_need_no_reference_words() {
        for backend in [Backend::Sm80, Backend::Sm86] {
            let mut db = database("@P0 MOV R1, R2;", backend);
            let encoder = InstructionEncoder::from_database(&db, backend).unwrap();
            db.models.clear(); // Runtime owns no database or evidence dependency.
            let encode = |text| encoder.encode(text, 0x120, control(0)).unwrap();
            let base = encode("@P0 MOV R1, R2;");
            let dst = encode("@P0 MOV R3, R2;");
            let src = encode("@P0 MOV R1, R4;");
            let pred = encode("@P1 MOV R1, R2;");
            for changed in [&dst, &src, &pred] {
                assert_ne!(base.word, changed.word);
            }
            assert_ne!(base.word ^ dst.word, base.word ^ src.word);
            assert_ne!(base.word ^ dst.word, base.word ^ pred.word);
            assert_eq!(base.parsed.pc, 0x120);
            assert_eq!(base.parsed.backend, backend);
        }
    }

    #[test]
    fn controls_preserve_payload_reuse_and_little_endian_bytes() {
        let db = database("NOP;", Backend::Sm80);
        let encoder = InstructionEncoder::from_database(&db, Backend::Sm80).unwrap();
        let base = encoder.encode("NOP;", 0, control(0)).unwrap();
        for bits in [0, 0x7e0, 0x1ffff] {
            let encoded = encoder.encode("NOP;", 0, control(bits)).unwrap();
            assert_eq!(encoded.payload, base.payload);
            assert_eq!(encoded.payload & SCHEDULING_MASK, 0);
            assert_ne!(encoded.payload & (1u128 << 122), 0);
            assert_eq!(encoded.word & !SCHEDULING_MASK, base.payload);
            assert_eq!(
                ControlCode::extract(encoded.word, Backend::Sm80).unwrap(),
                control(bits)
            );
            assert_eq!(u128::from_le_bytes(encoded.bytes()), encoded.word);
        }
    }

    #[test]
    fn unsupported_unknown_and_quarantined_are_explicit() {
        let mut db = database("MOV R1, R2;", Backend::Sm80);
        for backend in [Backend::Sm90, Backend::Sm100, Backend::Sm120] {
            assert!(matches!(
                InstructionEncoder::from_database(&db, backend),
                Err(EncodeError::UnsupportedBackend(_))
            ));
        }
        let encoder = InstructionEncoder::from_database(&db, Backend::Sm80).unwrap();
        assert!(matches!(
            encoder.encode("NOP;", 0, control(0)),
            Err(EncodeError::UnknownKey(_))
        ));
        assert!(matches!(
            encoder.encode("MOV.UNKNOWN R1, R2;", 0, control(0)),
            Err(EncodeError::Model {
                source: ModelError::UnknownModifier(_),
                ..
            })
        ));
        db.models[0].model.conflict_count = 3;
        db.models[0].model.coefficients.clear(); // Quarantine, do not compile.
        db.models.extend(database("NOP;", Backend::Sm80).models);
        let encoder = InstructionEncoder::from_database(&db, Backend::Sm80).unwrap();
        assert!(matches!(
            encoder.encode("MOV R3, R4;", 0, control(0)),
            Err(EncodeError::Quarantined { conflicts: 3, .. })
        ));
        assert!(encoder.encode("NOP;", 0, control(0)).is_ok());
    }

    #[test]
    fn reject_schema_abi_target_and_duplicate_keys() {
        let mut db = database("NOP;", Backend::Sm80);
        db.schema_version += 1;
        assert!(matches!(
            InstructionEncoder::from_database(&db, Backend::Sm80),
            Err(EncodeError::InvalidDatabase(_))
        ));
        db.schema_version = SCHEMA_VERSION;
        db.parser_abi = "other-parser".into();
        assert!(matches!(
            InstructionEncoder::from_database(&db, Backend::Sm80),
            Err(EncodeError::InvalidDatabase(_))
        ));
        db.parser_abi = PARSER_ABI.into();
        assert!(matches!(
            InstructionEncoder::from_database(&db, Backend::Sm86),
            Err(EncodeError::TargetMismatch { .. })
        ));
        db.models
            .extend(database("MOV R1, R2;", Backend::Sm86).models);
        assert!(matches!(
            InstructionEncoder::from_database(&db, Backend::Sm80),
            Err(EncodeError::TargetMismatch { .. })
        ));
        db.models.pop();
        db.models.extend(database("NOP;", Backend::Sm80).models);
        for conflicted in [false, true] {
            db.models[0].model.conflict_count = usize::from(conflicted);
            assert!(matches!(
                InstructionEncoder::from_database(&db, Backend::Sm80),
                Err(EncodeError::DuplicateKey(_))
            ));
        }
    }

    #[test]
    fn poisoned_scheduling_bits_are_not_silently_cleared() {
        for bit in [105, 121] {
            let mut db = database("NOP;", Backend::Sm80);
            db.models[0].model.coefficients[0] = (1u128 << bit).to_string();
            let encoder = InstructionEncoder::from_database(&db, Backend::Sm80).unwrap();
            for bits in [0, 0x1ffff] {
                assert!(matches!(
                    encoder.encode("NOP;", 0, control(bits)),
                    Err(EncodeError::SchedulingCollision(_))
                ));
            }
        }
    }

    #[test]
    fn reject_empty_invalid_oversized_and_outside_span() {
        let mut db = database("NOP;", Backend::Sm80);
        let encoder = InstructionEncoder::from_database(&db, Backend::Sm80).unwrap();
        assert!(matches!(
            encoder.encode(&" ".repeat(MAX_INPUT_BYTES + 1), 0, control(0)),
            Err(EncodeError::Limit(_))
        ));
        let spec = &mut db.models[0].model;
        let mut constraint = vec!["0".into(); spec.coefficients.len()];
        constraint[0] = "1".into();
        spec.constraints.push(constraint);
        let encoder = InstructionEncoder::from_database(&db, Backend::Sm80).unwrap();
        assert!(matches!(
            encoder.encode("NOP;", 0, control(0)),
            Err(EncodeError::Model {
                source: ModelError::OutsideSpan,
                ..
            })
        ));
        db.models[0].model.denominator = "0".into();
        assert!(matches!(
            InstructionEncoder::from_database(&db, Backend::Sm80),
            Err(EncodeError::Model { .. })
        ));
        db.models[0]
            .model
            .modifiers
            .push("X".repeat(MAX_NAME_BYTES + 1));
        assert!(matches!(
            InstructionEncoder::from_database(&db, Backend::Sm80),
            Err(EncodeError::Limit(_))
        ));
        db.models.clear();
        assert!(matches!(
            InstructionEncoder::from_database(&db, Backend::Sm80),
            Err(EncodeError::InvalidDatabase(_))
        ));
    }
}
