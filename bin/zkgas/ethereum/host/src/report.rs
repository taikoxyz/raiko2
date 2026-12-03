//! Artifact identities shared by the independent host commands.
use std::path::{Path, PathBuf};

use alloy_primitives::B256;
use anyhow::{Context, Result, ensure};
use clap::Args;
use ethereum_workload_core::{
    EthereumBlockResult, MAX_INPUT_BYTES, StatelessInput, decode_input, encode_result,
};
use serde_json::{Value, json};

pub(crate) const SCOPE: &str = "ethereum-mainnet-execution-payload";

#[derive(Args)]
pub struct InputArgs {
    #[arg(long)]
    pub input_bincode: PathBuf,
    #[arg(long)]
    pub input_sha256: String,
    #[arg(long)]
    pub expected_block_hash: B256,
}

impl InputArgs {
    pub(crate) fn load(&self) -> Result<(Vec<u8>, StatelessInput)> {
        let bytes = zkgas::read_bounded_file(&self.input_bincode, MAX_INPUT_BYTES as u64)?;
        verify_input_hash(&bytes, &self.input_sha256)?;
        let input = decode_input(&bytes).context("decode canonical Ethereum input")?;
        Ok((bytes, input))
    }
}

fn verify_input_hash(bytes: &[u8], expected: &str) -> Result<()> {
    ensure!(
        zkgas::sha256_hex(bytes) == expected,
        "input SHA-256 mismatch"
    );
    Ok(())
}

pub(crate) fn envelope(implementation: &str, sha256: &str, length: usize) -> Result<Value> {
    Ok(json!({
        "schema_version": 1,
        "execution_scope": SCOPE,
        "implementation": implementation,
        "executable": zkgas::executable_identity()?,
        "input": {"sha256": sha256, "byte_length": length},
    }))
}

pub(crate) fn public_hex(result: &EthereumBlockResult) -> Result<String> {
    Ok(format!("0x{}", hex::encode(encode_result(result)?)))
}

pub(crate) fn publish(path: &Path, report: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(report)?;
    bytes.push(b'\n');
    zkgas::write_new_file(path, &bytes, 1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_the_exact_input_bytes_instead_of_a_filename() {
        assert!(verify_input_hash(b"input", &zkgas::sha256_hex(b"other")).is_err());
        assert!(verify_input_hash(b"input", &zkgas::sha256_hex(b"input")).is_ok());
    }

    #[test]
    fn publication_does_not_replace_an_existing_report() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");
        publish(&path, &serde_json::json!({"complete": true})).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(publish(&path, &serde_json::json!({"complete": false})).is_err());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
}
