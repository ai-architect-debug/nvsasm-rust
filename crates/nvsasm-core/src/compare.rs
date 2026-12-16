//! Whole-file comparison. Hashes are provenance, never the equality oracle.
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ByteDifference {
    pub offset: usize,
    pub expected: Option<u8>,
    pub actual: Option<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    pub equal: bool,
    pub expected_length: usize,
    pub actual_length: usize,
    pub expected_sha256: String,
    pub actual_sha256: String,
    /// Number of differing byte positions, including any added/deleted tail.
    pub differing_bytes: usize,
    pub first_difference: Option<ByteDifference>,
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn compare(expected: &[u8], actual: &[u8]) -> Comparison {
    let mut differing_bytes = expected.len().abs_diff(actual.len());
    let mut first_difference = None;
    for (offset, (&a, &b)) in expected.iter().zip(actual).enumerate() {
        if a != b {
            differing_bytes += 1;
            first_difference.get_or_insert(ByteDifference {
                offset,
                expected: Some(a),
                actual: Some(b),
            });
        }
    }
    if first_difference.is_none() && expected.len() != actual.len() {
        let offset = expected.len().min(actual.len());
        first_difference = Some(ByteDifference {
            offset,
            expected: expected.get(offset).copied(),
            actual: actual.get(offset).copied(),
        });
    }
    Comparison {
        equal: differing_bytes == 0,
        expected_length: expected.len(),
        actual_length: actual.len(),
        expected_sha256: sha256(expected),
        actual_sha256: sha256(actual),
        differing_bytes,
        first_difference,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_known_vectors() {
        assert_eq!(
            sha256(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn compares_every_byte_and_length() {
        assert!(compare(b"", b"").equal);
        assert!(compare(b"abc", b"abc").equal);
        let report = compare(b"abc", b"axcd");
        assert!(!report.equal);
        assert_eq!(report.differing_bytes, 2);
        assert_eq!(report.first_difference.unwrap().offset, 1);
        let report = compare(b"abc", b"ab");
        assert_eq!(
            report.first_difference.unwrap(),
            ByteDifference {
                offset: 2,
                expected: Some(b'c'),
                actual: None
            }
        );
    }

    #[test]
    fn every_position_matters_including_padding_and_trailer() {
        let bytes = vec![0x55; 512];
        for offset in 0..bytes.len() {
            let mut changed = bytes.clone();
            changed[offset] ^= 0x80;
            let report = compare(&bytes, &changed);
            assert_eq!(report.differing_bytes, 1);
            assert_eq!(report.first_difference.unwrap().offset, offset);
        }
    }
}
