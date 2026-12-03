use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const INPUT: &[u8] = include_bytes!("fixtures/signed-transfer.bin");
const HASH: &str = "0x52297d786f4abe535aed64be1829206fc594b677e7e9cd074bdf84b0798322ea";
const DIGEST: &str = "698d96c9cfad53ae3388b2e91799acfb9a1e3d762ef8b4dc29d111604425e5a0";

fn native(path: &Path, out: &Path, digest: &str, block_hash: &str, collector: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ethereum-block-native"))
        .arg("--input-bincode")
        .arg(path)
        .args([
            "--input-sha256",
            digest,
            "--expected-block-hash",
            block_hash,
            "--collector",
            collector,
        ])
        .arg("--output")
        .arg(out)
        .output()
        .unwrap()
}

#[test]
fn signed_transfer_has_identical_consensus_results_with_the_collector_enabled_and_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.bin");
    fs::write(&path, INPUT).unwrap();
    let mut reports = Vec::new();
    for mode in ["reserves-only", "disabled"] {
        let output = dir.path().join(mode);
        let run = native(&path, &output, DIGEST, HASH, mode);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let report: Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
        assert_eq!(report["input"]["sha256"], DIGEST);
        let obs = &report["observations"];
        assert_eq!(obs["result"]["block_hash"], HASH);
        assert_eq!(obs["result"]["gas_used"], 21000);
        assert_eq!(obs["result"]["transaction_count"], 1);
        assert!(obs["execution_elapsed_ns"].as_u64().unwrap() > 0);
        assert!(obs["native_elapsed_ns"].as_u64() >= obs["execution_elapsed_ns"].as_u64());
        reports.push(report);
    }
    let [observed, plain]: [Value; 2] = reports.try_into().unwrap();
    for field in ["result", "public_values"] {
        assert_eq!(
            observed["observations"][field],
            plain["observations"][field]
        );
    }
    assert_eq!(
        observed["observations"]["public_values"]
            .as_str()
            .unwrap()
            .len(),
        226
    );
    assert!(
        observed["observations"]["blocks"][0]["raw_unzen"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(observed["profiles"].as_array().unwrap().len(), 2);
    assert!(plain["profiles"].as_array().unwrap().is_empty());
}

#[test]
fn native_refuses_wrong_input_hash_block_pin_and_noncanonical_bytes_without_publishing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.bin");
    let out = dir.path().join("report.json");
    fs::write(&path, INPUT).unwrap();
    for (digest, hash) in [
        ("0".repeat(64), HASH.to_owned()),
        (DIGEST.to_owned(), format!("0x{}", "0".repeat(64))),
    ] {
        assert_eq!(
            native(&path, &out, &digest, &hash, "reserves-only")
                .status
                .code(),
            Some(2)
        );
        assert!(!out.exists());
    }
    let bytes = [INPUT, &[0]].concat();
    fs::write(&path, &bytes).unwrap();
    assert_eq!(
        native(&path, &out, &zkgas::sha256_hex(&bytes), HASH, "disabled")
            .status
            .code(),
        Some(2)
    );
    assert!(!out.exists());
}

#[test]
fn capture_refuses_aliased_outputs_before_contacting_rpc() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested");
    fs::create_dir(&nested).unwrap();
    let output = dir.path().join("artifact");
    let run = Command::new(env!("CARGO_BIN_EXE_ethereum-block-capture"))
        .args(["--block-number", "22500002", "--expected-block-hash", HASH])
        .arg("--output-bincode")
        .arg(&output)
        .arg("--report")
        .arg(nested.join("../artifact"))
        .env_remove("ETH_RPC_URL")
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run.stderr).contains("destinations must differ"));
    assert!(!output.exists());
}

#[test]
fn sparse_oversized_input_is_rejected_before_hashing_or_decoding() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.bin");
    fs::File::create(&path)
        .unwrap()
        .set_len(128 * 1024 * 1024 + 1)
        .unwrap();
    let output = dir.path().join("out");
    let run = native(&path, &output, DIGEST, HASH, "disabled");
    assert_eq!(run.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run.stderr).contains("bounded regular file"));
    assert!(!output.exists());
}

#[test]
fn source_errors_and_header_reorgs_cannot_publish_or_disclose_the_endpoint() {
    use serde_json::json;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };
    let input = ethereum_workload_core::decode_input(INPUT).unwrap();
    let mut rpc_block = serde_json::to_value(input.block.header).unwrap();
    rpc_block["hash"] = json!(format!("0x{}", "ff".repeat(32)));
    rpc_block["transactions"] = json!([]);
    rpc_block["uncles"] = json!([]);
    for (responses, diagnostic) in [
        (vec![json!({"result":"0x2"})], "Mainnet chain"),
        (
            vec![json!({"error":{"code":-32000,"message":"credential-sentinel"}})],
            "eth_chainId failed",
        ),
        (
            vec![json!({"result":"0x1"}), json!({"result":rpc_block})],
            "pinned identity",
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/credential-sentinel",
            listener.local_addr().unwrap()
        );
        let server = thread::spawn(move || {
            for mut reply in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut size = 0;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        size = value.trim().parse().unwrap();
                    }
                }
                let mut request = vec![0; size];
                reader.read_exact(&mut request).unwrap();
                let request: Value = serde_json::from_slice(&request).unwrap();
                reply["id"] = request["id"].clone();
                reply["jsonrpc"] = json!("2.0");
                let body = serde_json::to_vec(&reply).unwrap();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("input.bin");
        let report = dir.path().join("capture.json");
        let run = Command::new(env!("CARGO_BIN_EXE_ethereum-block-capture"))
            .args([
                "--block-number",
                "22500002",
                "--expected-block-hash",
                HASH,
                "--rpc-url-env",
                "TEST_CAPTURE_RPC",
                "--timeout-secs",
                "5",
            ])
            .env("TEST_CAPTURE_RPC", url)
            .arg("--output-bincode")
            .arg(&bin)
            .arg("--report")
            .arg(&report)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(2));
        assert!(!stderr.contains("credential-sentinel"));
        assert!(stderr.contains(diagnostic), "{stderr}");
        server.join().unwrap();
        assert!(!bin.exists());
        assert!(!report.exists());
    }
}

#[cfg(feature = "sp1")]
#[test]
fn sp1_rejects_a_substituted_elf_before_sdk_execution() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.bin");
    fs::write(&path, INPUT).unwrap();
    let elf = dir.path().join("program.elf");
    fs::write(&elf, b"different program").unwrap();
    let out = dir.path().join("report.json");
    let run = Command::new(env!("CARGO_BIN_EXE_ethereum-block-sp1"))
        .arg("--input-bincode")
        .arg(path)
        .args(["--input-sha256", DIGEST, "--expected-block-hash", HASH])
        .arg("--elf")
        .arg(elf)
        .args(["--elf-sha256", &zkgas::sha256_hex(b"original program")])
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run.stderr).contains("ELF SHA-256 mismatch"));
    assert!(!out.exists());
}
