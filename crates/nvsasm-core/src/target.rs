//! Explicit backend aliases. Recognition does not imply encoder coverage.
use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    Sm80,
    Sm86,
    Sm90,
    Sm100,
    Sm120,
}

impl Backend {
    pub const fn sm(self) -> u16 {
        match self {
            Self::Sm80 => 80,
            Self::Sm86 => 86,
            Self::Sm90 => 90,
            Self::Sm100 => 100,
            Self::Sm120 => 120,
        }
    }

    /// Decode only measured CUDA ELF ABIs. CUDA 12.8 uses ABI 7 for Ampere/
    /// Hopper and ABI 8 for Blackwell: its SM field moved from bits 0..7 to 8..15.
    /// Suffix/feature flags are preserved in the original header, not normalized.
    pub fn from_elf_ident(os_abi: u8, abi_version: u8, flags: u32) -> Result<Self, TargetError> {
        let backend = match (os_abi, abi_version) {
            (0x33, 7) => match flags & 0xff {
                80 => Some(Self::Sm80),
                86 => Some(Self::Sm86),
                90 => Some(Self::Sm90),
                _ => None,
            },
            (0x41, 8) => match (flags >> 8) & 0xff {
                100 => Some(Self::Sm100),
                120 => Some(Self::Sm120),
                _ => None,
            },
            _ => None,
        };
        backend.ok_or_else(|| {
            TargetError(format!(
                "ELF OSABI=0x{os_abi:02x}, ABI={abi_version}, flags=0x{flags:08x}"
            ))
        })
    }

    pub fn from_elf_header(header: &crate::elf::ElfHeader) -> Result<Self, TargetError> {
        Self::from_elf_ident(header.os_abi, header.abi_version, header.flags)
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sm_{}", self.sm())
    }
}

/// The requested spelling is retained for toolchain provenance; `backend` selects
/// shared instruction infrastructure. No unknown generation/suffix is guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    backend: Backend,
    architecture_specific: bool,
}

impl Target {
    pub const fn backend(self) -> Backend {
        self.backend
    }

    pub const fn architecture_specific(self) -> bool {
        self.architecture_specific
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("unsupported target {0}; expected sm80/sm86/sm90/sm90a/sm100/sm100a/sm120/sm120a")]
pub struct TargetError(pub String);

impl FromStr for Target {
    type Err = TargetError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let short = value
            .strip_prefix("sm_")
            .or_else(|| value.strip_prefix("sm"))
            .unwrap_or(value);
        let (backend, architecture_specific) = match short {
            "80" => (Backend::Sm80, false),
            "86" => (Backend::Sm86, false),
            "90" => (Backend::Sm90, false),
            "90a" => (Backend::Sm90, true),
            "100" => (Backend::Sm100, false),
            "100a" => (Backend::Sm100, true),
            "120" => (Backend::Sm120, false),
            "120a" => (Backend::Sm120, true),
            _ => return Err(TargetError(value.to_owned())),
        };
        Ok(Self {
            backend,
            architecture_specific,
        })
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{}",
            self.backend,
            if self.architecture_specific { "a" } else { "" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_variants_alias_the_backend_not_the_recorded_spelling() {
        for (base, alias) in [("sm90", "sm_90a"), ("100", "sm100a"), ("sm120", "sm_120a")] {
            let base: Target = base.parse().unwrap();
            let alias: Target = alias.parse().unwrap();
            assert_eq!(base.backend(), alias.backend());
            assert_ne!(base.to_string(), alias.to_string());
            assert!(alias.architecture_specific());
        }
    }

    #[test]
    fn allowlist_is_explicit() {
        for value in [
            "sm80", "sm_86", "90", "90a", "sm100", "sm_100a", "sm120", "sm_120a",
        ] {
            assert!(value.parse::<Target>().is_ok(), "{value}");
        }
        for value in [
            "sm61", "sm70", "sm75", "sm81", "sm89", "sm90f", "sm100aa", "sm999", "",
        ] {
            assert!(value.parse::<Target>().is_err(), "{value}");
        }
        assert_eq!(
            Backend::from_elf_ident(0x33, 7, 0x0050_0550).unwrap(),
            Backend::Sm80
        );
        assert!(Backend::from_elf_ident(0x33, 7, 75).is_err());
    }

    #[test]
    fn cuda_128_abi7_and_abi8_header_evidence() {
        // Measured ptxas 12.8.93 output, same original IADD3 PTX across targets.
        for (osabi, abi, flags, expected) in [
            (0x33, 7, 0x0050_0550, Backend::Sm80),
            (0x33, 7, 0x0056_0556, Backend::Sm86),
            (0x33, 7, 0x005a_055a, Backend::Sm90),
            (0x33, 7, 0x005a_0d5a, Backend::Sm90),
            (0x41, 8, 0x0600_6402, Backend::Sm100),
            (0x41, 8, 0x0600_640a, Backend::Sm100),
            (0x41, 8, 0x0600_7802, Backend::Sm120),
            (0x41, 8, 0x0600_780a, Backend::Sm120),
        ] {
            assert_eq!(
                Backend::from_elf_ident(osabi, abi, flags).unwrap(),
                expected
            );
        }
        // Unknown layouts must not accidentally interpret a flag byte as an SM.
        for (osabi, abi, flags) in [
            (0x41, 9, 0x0600_7802),
            (0x33, 7, 0x0600_7802),
            (0x41, 8, 0x0050_0550),
            (0, 0, 80),
        ] {
            assert!(Backend::from_elf_ident(osabi, abi, flags).is_err());
        }
    }
}
