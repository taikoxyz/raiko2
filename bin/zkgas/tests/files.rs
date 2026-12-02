use std::{fs, os::unix::fs::symlink};
use tempfile::tempdir;
use zkgas::{read_bounded_file, validate_new_file_destination, write_new_file};

#[test]
fn reads_and_publication_enforce_bounds_and_regular_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("report");
    validate_new_file_destination(&path).unwrap();
    assert!(!path.exists());
    assert!(write_new_file(&path, b"large", 4).is_err());
    assert!(!path.exists());
    write_new_file(&path, b"pass", 4).unwrap();
    assert!(write_new_file(&path, b"next", 4).is_err());
    assert_eq!(read_bounded_file(&path, 4).unwrap(), b"pass");
    assert!(read_bounded_file(&path, 3).is_err());
    let link = dir.path().join("link");
    symlink(&path, &link).unwrap();
    assert!(read_bounded_file(&link, 4).is_err());
    assert!(write_new_file(&link, b"next", 4).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"pass");
    assert!(read_bounded_file(dir.path(), 4).is_err());
}

#[test]
fn input_identity_requires_exact_canonical_bytes() {
    use raiko2_primitives_shasta::GuestInput;
    use zkgas::{decode_canonical_guest_input, sha256_hex};

    let mut input = GuestInput::default();
    let node = serde_json::from_str("\"0xc0\"").unwrap();
    input.proposal_state_nodes = vec![node];
    let canonical = bincode::serialize(&input).unwrap();
    let accepted = decode_canonical_guest_input(&canonical).unwrap();
    assert_eq!(bincode::serialize(&accepted).unwrap(), canonical);
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let mut trailing = canonical.clone();
    trailing.push(0);
    assert!(decode_canonical_guest_input(&trailing).is_err());
    assert!(decode_canonical_guest_input(&canonical[..canonical.len() - 1]).is_err());

    // The ordinary decoder collapses duplicate unreferenced pool entries.
    // Such a stream cannot be assigned the digest of its canonical serialization.
    input
        .proposal_state_nodes
        .push(input.proposal_state_nodes[0].clone());
    let wire = bincode::serialize(&(
        input.witnesses,
        input.taiko,
        input.proposal_ancestor_headers,
        input.proposal_state_nodes,
        input.proof_carry_data,
    ))
    .unwrap();
    assert_eq!(
        bincode::serialize(&bincode::deserialize::<GuestInput>(&wire).unwrap()).unwrap(),
        canonical
    );
    assert!(
        decode_canonical_guest_input(&wire)
            .unwrap_err()
            .to_string()
            .contains("noncanonical")
    );
}

#[test]
fn cli_requires_an_explicit_profile_and_rejects_full_shadow() {
    use std::process::Command;
    let cli = env!("CARGO_BIN_EXE_zkgas-unzen-guard-native");
    for (args, expected) in [
        (
            vec![
                "--collector",
                "full-shadow",
                "--execution-profile",
                "legacy-unzen",
            ],
            "full-shadow",
        ),
        (vec!["--collector", "reserves-only"], "--execution-profile"),
    ] {
        let output = Command::new(cli)
            .args(["--input-bincode", "input.bin", "--output", "output.json"])
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8(output.stderr).unwrap().contains(expected));
    }
}

#[test]
fn cli_report_binds_proposal_and_executable_bytes() {
    use raiko2_primitives_shasta::GuestInput;
    use std::{path::Path, process::Command};
    use zkgas::sha256_hex;

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json",
    );
    let input: GuestInput = serde_json::from_slice(&fs::read(fixture).unwrap()).unwrap();
    let bytes = bincode::serialize(&input).unwrap();
    let dir = tempdir().unwrap();
    let path = dir.path().join("input.bin");
    let output = dir.path().join("report.json");
    fs::write(&path, &bytes).unwrap();
    let cli = env!("CARGO_BIN_EXE_zkgas-unzen-guard-native");
    let result = Command::new(cli)
        .arg("--input-bincode")
        .arg(path)
        .args([
            "--collector",
            "reserves-only",
            "--execution-profile",
            "legacy-unzen",
            "--output",
        ])
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
    assert_eq!(report["scope"], "node_committed");
    assert_eq!(report["unit"], "sp1_pgu_equivalent");
    assert_eq!(
        report["executable"]["sha256"],
        sha256_hex(&fs::read(cli).unwrap())
    );
    assert_eq!(report["canonical_guest_input_bytes"], bytes.len());
    assert_eq!(report["guest_input_sha256"], sha256_hex(&bytes));
    assert_eq!(report["observations"]["collector"], "reserves-only");
    assert_eq!(report["observations"]["execution_profile"], "legacy-unzen");
    assert_eq!(
        report["observations"]["blocks"].as_array().unwrap().len(),
        192
    );
    assert_eq!(report["profiles"][0]["profile"], "linear-key");
    assert_eq!(report["profiles"][1]["profile"], "pair-aware");
}

#[test]
fn cli_rejects_invalid_output_destinations_before_loading_or_replaying_input() {
    use std::process::Command;

    let dir = tempdir().unwrap();
    let existing = dir.path().join("existing.json");
    fs::write(&existing, b"original").unwrap();
    let dangling = dir.path().join("dangling.json");
    symlink(dir.path().join("absent-target"), &dangling).unwrap();
    for path in [
        existing.clone(),
        dangling,
        dir.path().join("missing-parent/report.json"),
        existing.join("report.json"),
        dir.path().to_path_buf(),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_zkgas-unzen-guard-native"))
            .arg("--input-bincode")
            .arg(dir.path().join("missing-input.bin"))
            .args([
                "--collector",
                "reserves-only",
                "--execution-profile",
                "legacy-unzen",
                "--output",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("output destination"), "{error}");
        assert!(!error.contains("missing-input.bin"), "{error}");
    }
    assert_eq!(fs::read(existing).unwrap(), b"original");
}
