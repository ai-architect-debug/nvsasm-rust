//! CuAssembler-compatible 17-bit scheduling controls for SM80/SM86.
//! Reuse bits belong to instruction encoding and are deliberately untouched.
use crate::target::Backend;
use std::{fmt, str::FromStr};
use thiserror::Error;

const MASK: u32 = 0x1ffff;
const SHIFT: u32 = 105;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlCode(u32);

#[derive(Debug, Error, PartialEq, Eq)]
#[error("invalid or unsupported scheduling control: {0}")]
pub struct ControlError(pub String);

impl ControlCode {
    pub fn from_bits(bits: u32) -> Result<Self, ControlError> {
        if bits > MASK {
            return Err(ControlError("more than 17 bits".into()));
        }
        Ok(Self(bits))
    }

    pub const fn bits(self) -> u32 {
        self.0
    }
    pub const fn stall(self) -> u8 {
        (self.0 & 15) as u8
    }
    pub const fn yields(self) -> bool {
        self.0 & 16 == 0
    }
    pub const fn read_barrier(self) -> u8 {
        ((self.0 >> 8) & 7) as u8
    }
    pub const fn write_barrier(self) -> u8 {
        ((self.0 >> 5) & 7) as u8
    }
    pub const fn wait_mask(self) -> u8 {
        ((self.0 >> 11) & 63) as u8
    }

    /// This operation is not enabled for Hopper/Blackwell without validation.
    pub fn extract(word: u128, backend: Backend) -> Result<Self, ControlError> {
        check_backend(backend)?;
        Self::from_bits(((word >> SHIFT) & u128::from(MASK)) as u32)
    }

    pub fn insert(self, word: u128, backend: Backend) -> Result<u128, ControlError> {
        check_backend(backend)?;
        Ok((word & !(u128::from(MASK) << SHIFT)) | (u128::from(self.0) << SHIFT))
    }
}

fn check_backend(backend: Backend) -> Result<(), ControlError> {
    if matches!(backend, Backend::Sm80 | Backend::Sm86) {
        Ok(())
    } else {
        Err(ControlError(format!(
            "{backend} control packing is not validated"
        )))
    }
}

impl fmt::Display for ControlCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "B")?;
        for bit in 0..6 {
            write!(
                f,
                "{}",
                if self.wait_mask() & (1 << bit) != 0 {
                    char::from(b'0' + bit)
                } else {
                    '-'
                }
            )?;
        }
        let barrier = |b: u8| if b == 7 { '-' } else { char::from(b'0' + b) };
        write!(
            f,
            ":R{}:W{}:{}:S{:02}",
            barrier(self.read_barrier()),
            barrier(self.write_barrier()),
            if self.yields() { 'Y' } else { '-' },
            self.stall()
        )
    }
}

impl FromStr for ControlCode {
    type Err = ControlError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let b = text.as_bytes();
        let bad = || ControlError(format!("expected B------:R-:W-:Y:S00, got {text:?}"));
        if b.len() != 19
            || b[0] != b'B'
            || &b[7..9] != b":R"
            || &b[10..12] != b":W"
            || b[13] != b':'
            || &b[15..17] != b":S"
        {
            return Err(bad());
        }
        let mut wait = 0;
        for (i, &v) in b[1..7].iter().enumerate() {
            if v == b'0' + i as u8 {
                wait |= 1 << i;
            } else if v != b'-' {
                return Err(bad());
            }
        }
        // Barrier 6 has a representable bit pattern: preserve it when decoding.
        // This is a bit-level codec, not a hardware-legality validator.
        let bar = |c| match c {
            b'-' => Ok(7u32),
            b'0'..=b'6' => Ok(u32::from(c - b'0')),
            _ => Err(bad()),
        };
        let yield_bit = match b[14] {
            b'Y' => 0,
            b'-' => 1,
            _ => return Err(bad()),
        };
        if !b[17].is_ascii_digit() || !b[18].is_ascii_digit() {
            return Err(bad());
        }
        let stall = u32::from(b[17] - b'0') * 10 + u32::from(b[18] - b'0');
        if stall > 15 {
            return Err(ControlError("stall must be between 00 and 15".into()));
        }
        Self::from_bits(
            (wait << 11) | (bar(b[9])? << 8) | (bar(b[12])? << 5) | (yield_bit << 4) | stall,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_17_bit_patterns_roundtrip_through_text_and_words() {
        for bits in 0..=MASK {
            let c = ControlCode::from_bits(bits).unwrap();
            assert_eq!(c.to_string().parse::<ControlCode>().unwrap(), c);
            let word = c.insert(u128::MAX, Backend::Sm80).unwrap();
            assert_eq!(ControlCode::extract(word, Backend::Sm80).unwrap(), c);
            assert_eq!(
                word & !(u128::from(MASK) << SHIFT),
                u128::MAX & !(u128::from(MASK) << SHIFT)
            );
        }
    }

    #[test]
    fn reject_invalid_text_and_unvalidated_backends() {
        for s in [
            "B------:R-:W-:Y:S16",
            "B------:R7:W-:Y:S00",
            "B------:R-:W-:Y:S00junk",
            "B1-----:R-:W-:Y:S00",
            "",
            "☃",
        ] {
            assert!(s.parse::<ControlCode>().is_err(), "{s}");
        }
        assert!(ControlCode::from_bits(1 << 17).is_err());
        assert!(ControlCode::extract(0, Backend::Sm90).is_err());
        assert_eq!(
            "B------:R-:W-:Y:S00".parse::<ControlCode>().unwrap().bits(),
            0x7e0
        );
    }
}
