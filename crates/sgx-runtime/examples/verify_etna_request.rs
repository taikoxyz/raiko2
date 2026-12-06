//! Unsigned, offline replay of the Etna SGX runtime's native acceptance relation.

use std::{
    fs::File,
    io::{self, Read},
    num::NonZeroUsize,
    path::PathBuf,
};

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, ensure};
use clap::Parser;
use raiko2_guest_common::etna::{
    EtnaAcceptancePolicy, EtnaBlockExecutionWitness, etna_devnet_config,
    verify_range_input_acceptance,
};
use raiko2_prover::remote_prover::protocol::{RAIKO2_ETNA_REQUEST_SCHEMA, Raiko2EtnaRequest};

const MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;

#[derive(Parser)]
#[command(
    about = "Verify an Etna request natively, without signing, enclave access or network calls"
)]
struct Cli {
    /// Canonical `Raiko2EtnaRequest` JSON, at most 64 MiB.
    #[arg(long)]
    request: PathBuf,
    /// Operator-selected covered-block budget; defaults to two blocks.
    #[arg(long, default_value = "2")]
    max_blocks: NonZeroUsize,
    /// Operator-selected L1 deployment chain ID.
    #[arg(long, default_value = "32382")]
    l1_chain_id: u64,
    /// Operator-selected L1 Etna Inbox; must match the verified statement.
    #[arg(long)]
    inbox: Address,
}

fn read_bounded(reader: impl Read, max_bytes: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Etna request exceeds the byte limit",
        ));
    }
    Ok(bytes)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let bytes = read_bounded(
        File::open(&cli.request).context("cannot open Etna request file")?,
        MAX_REQUEST_BYTES,
    )
    .context("cannot read bounded Etna request")?;
    let request: Raiko2EtnaRequest =
        serde_json::from_slice(&bytes).context("invalid canonical Etna request JSON")?;
    ensure!(
        request.schema == RAIKO2_ETNA_REQUEST_SCHEMA,
        "unsupported Etna request schema"
    );
    let payload = &request.payload;
    let max_blocks = cli.max_blocks.get();
    ensure!(
        payload.input.range.blocks.len() <= max_blocks,
        "Etna range exceeds configured block budget"
    );
    let statement = &payload.input.range.statement;
    let chain_id =
        u64::try_from(statement.l2_chain_id).context("Etna L2 chain ID exceeds uint64")?;
    ensure!(
        !payload.verifier_address.is_zero() && !payload.expected_statement_hash.is_zero(),
        "Etna verifier and statement must be nonzero"
    );
    let first = payload
        .input
        .range
        .blocks
        .first()
        .context("Etna range must not be empty")?;
    let config = etna_devnet_config(chain_id, first.execution_header.timestamp)?;
    let policy = EtnaAcceptancePolicy::devnet(
        U256::from(cli.l1_chain_id),
        cli.inbox,
        payload.staking,
        payload.unsettled_limit,
        max_blocks,
    );
    let witnesses: Vec<_> = payload
        .executions
        .iter()
        .map(|resource| EtnaBlockExecutionWitness {
            witness: &resource.witness,
            ancestor_headers: &resource.ancestor_headers,
        })
        .collect();
    let digest = verify_range_input_acceptance(
        &payload.input,
        &payload.data_source,
        &witnesses,
        &payload.shared_state_nodes,
        &config,
        &policy,
    )
    .context("invalid Etna range")?;
    ensure!(
        digest == payload.expected_statement_hash,
        "Etna verified statement differs from client job identity"
    );
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "status": "native_verified",
            "digest": digest,
            "p": statement.input.parent_height,
            "h": statement.input.last_height,
            "Q": {
                "number": statement.input.l1_reference_block_number,
                "hash": statement.l1_reference_block_hash,
            },
            "block_count": payload.input.range.blocks.len(),
            "request_bytes": bytes.len(),
            "max_request_bytes": MAX_REQUEST_BYTES,
            "max_blocks": max_blocks,
            "l1_chain_id": cli.l1_chain_id,
            "l2_chain_id": chain_id,
            "inbox": cli.inbox,
            "verifier_address": payload.verifier_address,
        }))?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_request_at_the_byte_limit() {
        assert_eq!(read_bounded(&b"{}"[..], 2).unwrap(), b"{}");
    }

    #[test]
    fn rejects_extra_bytes_after_a_valid_json_prefix() {
        assert_eq!(
            read_bounded(&b"{} "[..], 2).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
