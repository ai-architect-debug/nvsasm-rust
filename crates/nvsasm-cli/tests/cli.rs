use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

fn u16_at(b: &mut [u8], at: usize, n: u16) {
    b[at..at + 2].copy_from_slice(&n.to_le_bytes());
}
fn u32_at(b: &mut [u8], at: usize, n: u32) {
    b[at..at + 4].copy_from_slice(&n.to_le_bytes());
}
fn u64_at(b: &mut [u8], at: usize, n: u64) {
    b[at..at + 8].copy_from_slice(&n.to_le_bytes());
}

/// Authored structural fixture: the .text bytes are arbitrary, NOT claimed SASS.
fn fixture(sm: u32) -> Vec<u8> {
    let mut b = vec![0xa5; 444];
    b[..64].fill(0);
    b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    b[7] = if sm >= 100 { 0x41 } else { 0x33 };
    b[8] = if sm >= 100 { 8 } else { 7 };
    u16_at(&mut b, 16, 2);
    u16_at(&mut b, 18, 190);
    u32_at(&mut b, 20, 111);
    u64_at(&mut b, 32, 384);
    u64_at(&mut b, 40, 192);
    u32_at(
        &mut b,
        48,
        if sm >= 100 {
            0x0600_0002 | (sm << 8)
        } else {
            sm | (sm << 16) | 0x500
        },
    );
    u16_at(&mut b, 52, 64);
    u16_at(&mut b, 54, 56);
    u16_at(&mut b, 56, 1);
    u16_at(&mut b, 58, 64);
    u16_at(&mut b, 60, 3);
    u16_at(&mut b, 62, 1);
    let names = b"\0.shstrtab\0.text.test\0";
    b[64..64 + names.len()].copy_from_slice(names);
    b[128..144].fill(0x5a);
    b[192..440].fill(0);
    let string = 256;
    u32_at(&mut b, string, 1);
    u32_at(&mut b, string + 4, 3);
    u64_at(&mut b, string + 24, 64);
    u64_at(&mut b, string + 32, names.len() as u64);
    u64_at(&mut b, string + 48, 1);
    let text = 320;
    u32_at(&mut b, text, 11);
    u32_at(&mut b, text + 4, 1);
    u64_at(&mut b, text + 8, 6);
    u64_at(&mut b, text + 24, 128);
    u64_at(&mut b, text + 32, 16);
    u64_at(&mut b, text + 48, 16);
    u32_at(&mut b, 384, 1);
    u32_at(&mut b, 388, 5);
    u64_at(&mut b, 384 + 32, 440);
    u64_at(&mut b, 384 + 40, 440);
    u64_at(&mut b, 384 + 48, 8);
    b[440..].copy_from_slice(b"TAIL");
    b
}

fn run(args: &[&str], cwd: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nvsasm"))
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap()
}

#[test]
fn inspect_replay_compare_and_no_clobber() {
    let dir = tempdir().unwrap();
    let original = fixture(80);
    fs::write(dir.path().join("v1.cubin"), &original).unwrap();
    let output = run(&["inspect", "v1.cubin"], dir.path());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("sm_80"));
    let output = run(&["replay", "v1.cubin", "-o", "v2.cubin"], dir.path());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("REPLAY ONLY"));
    assert_eq!(fs::read(dir.path().join("v2.cubin")).unwrap(), original);
    let output = run(
        &["compare", "v1.cubin", "v2.cubin", "--report", "report.json"],
        dir.path(),
    );
    assert!(output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join("report.json")).unwrap()).unwrap();
    assert_eq!(report["equal"], true);
    for destination in ["v1.cubin", "v2.cubin"] {
        assert_eq!(
            run(&["replay", "v1.cubin", "-o", destination], dir.path())
                .status
                .code(),
            Some(2)
        );
        assert_eq!(fs::read(dir.path().join(destination)).unwrap(), original);
    }
    assert_eq!(
        run(
            &["compare", "v1.cubin", "v2.cubin", "--report", "report.json"],
            dir.path()
        )
        .status
        .code(),
        Some(2)
    );
}

#[test]
fn comparison_fails_for_text_gap_header_and_tail_changes() {
    let dir = tempdir().unwrap();
    let original = fixture(86);
    fs::write(dir.path().join("v1"), &original).unwrap();
    for offset in [20, 100, 128, 443] {
        let mut changed = original.clone();
        changed[offset] ^= 1;
        fs::write(dir.path().join("v2"), changed).unwrap();
        assert_eq!(
            run(&["compare", "v1", "v2"], dir.path()).status.code(),
            Some(1)
        );
    }
    fs::write(dir.path().join("v2"), &original[..443]).unwrap();
    assert_eq!(
        run(&["compare", "v1", "v2"], dir.path()).status.code(),
        Some(1)
    );
}

#[test]
fn targets_alias_but_do_not_invent_encoding_support() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("v1"), fixture(90)).unwrap();
    assert!(run(
        &["replay", "v1", "-o", "v2", "--target", "sm90a"],
        dir.path()
    )
    .status
    .success());
    assert_eq!(
        run(
            &["replay", "v1", "-o", "wrong", "--target", "sm100a"],
            dir.path()
        )
        .status
        .code(),
        Some(2)
    );
    assert!(!dir.path().join("wrong").exists());
    assert_eq!(
        run(
            &["control", "B------:R-:W-:Y:S00", "--target", "sm90a"],
            dir.path()
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(run(&["assemble", "v1"], dir.path()).status.code(), Some(2));
    fs::write(dir.path().join("old"), fixture(75)).unwrap();
    assert_eq!(run(&["inspect", "old"], dir.path()).status.code(), Some(2));
}

#[test]
fn sm120a_replays_through_sm120_backend_but_control_remains_unvalidated() {
    let dir = tempdir().unwrap();
    // Architecture-specific flags are retained, not rewritten to the base target.
    let mut bytes = fixture(120);
    u32_at(&mut bytes, 48, 0x0600_780a);
    fs::write(dir.path().join("v1"), &bytes).unwrap();
    for (target, output) in [("sm120", "base"), ("sm_120a", "alias")] {
        let result = run(
            &["replay", "v1", "-o", output, "--target", target],
            dir.path(),
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read(dir.path().join(output)).unwrap(), bytes);
    }
    assert_eq!(
        run(
            &["control", "B------:R-:W-:Y:S00", "--target", "sm120a"],
            dir.path()
        )
        .status
        .code(),
        Some(2)
    );
}

#[test]
fn invalid_input_never_leaves_an_output() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("bad"), b"not an ELF").unwrap();
    assert_eq!(
        run(&["replay", "bad", "-o", "output"], dir.path())
            .status
            .code(),
        Some(2)
    );
    assert!(!dir.path().join("output").exists());
}
