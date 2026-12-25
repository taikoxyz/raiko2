//! Offline Etna acceptance replay with optional pinned SGX signature verification.

use std::{
    fs::File,
    io::{self, Read},
    num::NonZeroUsize,
    path::PathBuf,
};

use alloy_primitives::{Address, B256, U256};
use anyhow::{Context, Result, ensure};
use clap::Parser;
use raiko2_guest_common::etna::{
    EtnaAcceptancePolicy, etna_devnet_config, verify_sgx_range_input_acceptance,
};
use raiko2_remote_protocol::{
    RAIKO2_ETNA_MAX_REQUEST_BYTES, RAIKO2_PROOF_RESPONSE_SCHEMA, Raiko2EtnaRequest,
    Raiko2ProofResponse, Raiko2ProofStatus,
};
use secp256k1::{
    Message, Secp256k1,
    ecdsa::{RecoverableSignature, RecoveryId},
};

#[derive(Parser)]
#[command(
    about = "Verify an Etna request natively, without signing, enclave access or network calls"
)]
struct Cli {
    /// Binary `Raiko2EtnaRequest` packet, at most 512 MiB.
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
    /// Verify this response against a separately trusted signing identity.
    #[arg(long, requires_all = ["instance_id", "signer", "verifier"])]
    response: Option<PathBuf>,
    #[arg(long, requires = "response")]
    instance_id: Option<u32>,
    #[arg(long, requires = "response")]
    signer: Option<Address>,
    #[arg(long, requires = "response")]
    verifier: Option<Address>,
}

fn verify_signature(
    response: Raiko2ProofResponse,
    statement: B256,
    chain_id: u64,
    verifier: Address,
    id: u32,
    signer: Address,
) -> Result<()> {
    ensure!(
        response.schema == RAIKO2_PROOF_RESPONSE_SCHEMA
            && response.status == Raiko2ProofStatus::Ok
            && response.error.is_none(),
        "invalid proof response"
    );
    let result = response.result.context("missing proof result")?;
    let addr = result
        .instance_address
        .context("missing signer")?
        .parse::<Address>()?;
    ensure!(!signer.is_zero() && addr == signer, "unexpected signer");
    let encoded = result.proof.context("missing SGX proof")?;
    let proof = hex::decode(encoded.strip_prefix("0x").context("expected hex proof")?)?;
    ensure!(
        proof.len() == 89 && proof[..4] == id.to_be_bytes() && &proof[4..24] == signer.as_slice(),
        "unexpected SGX proof length or identity"
    );
    let digest =
        raiko2_protocol_shasta::libhash::hash_public_input(statement, chain_id, verifier, signer);
    ensure!(
        result.input.parse::<B256>()? == digest,
        "SGX public input mismatch"
    );
    ensure!(
        matches!(proof[88], 27 | 28),
        "invalid signature recovery id"
    );
    let recovery = RecoveryId::try_from(i32::from(proof[88] - 27))?;
    let sig = RecoverableSignature::from_compact(&proof[24..88], recovery)?;
    let key =
        Secp256k1::new().recover_ecdsa(&Message::from_digest_slice(digest.as_slice())?, &sig)?;
    ensure!(
        raiko2_sgx_runtime::bootstrap::public_key_to_address(&key) == signer,
        "SGX signature mismatch"
    );
    Ok(())
}

fn read_bounded(reader: impl Read, max_bytes: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Etna file exceeds the byte limit",
        ));
    }
    Ok(bytes)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let bytes = read_bounded(
        File::open(&cli.request).context("cannot open Etna request file")?,
        RAIKO2_ETNA_MAX_REQUEST_BYTES,
    )
    .context("cannot read bounded Etna request")?;
    let request_bytes = bytes.len();
    let request = Raiko2EtnaRequest::decode_owned(bytes).context("invalid Etna request packet")?;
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
        chain_id,
        cli.inbox,
        payload.staking,
        payload.unsettled_limit,
        max_blocks,
    );
    let digest = verify_sgx_range_input_acceptance(
        &payload.input,
        &payload.data_source,
        payload.execution_witnesses(),
        &config,
        &policy,
    )
    .context("invalid Etna range")?;
    ensure!(
        digest == payload.expected_statement_hash,
        "Etna verified statement differs from client job identity"
    );
    if let Some(path) = cli.response.as_ref() {
        let verifier = cli.verifier.context("missing SGX verifier")?;
        ensure!(
            verifier == payload.verifier_address,
            "SGX verifier mismatch"
        );
        let response = read_bounded(File::open(path)?, 1024 * 1024)?;
        verify_signature(
            serde_json::from_slice(&response)?,
            digest,
            chain_id,
            verifier,
            cli.instance_id.context("missing instance id")?,
            cli.signer.context("missing signer")?,
        )?;
    }
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "status": "native_verified",
            "signature_verified": cli.response.is_some(),
            "digest": digest,
            "p": statement.input.parent_height,
            "h": statement.input.last_height,
            "Q": {
                "number": statement.input.l1_reference_block_number,
                "hash": statement.l1_reference_block_hash,
            },
            "block_count": payload.input.range.blocks.len(),
            "request_bytes": request_bytes,
            "max_request_bytes": RAIKO2_ETNA_MAX_REQUEST_BYTES,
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
    fn signature_verification_requires_an_independent_identity() {
        let args = [
            "check",
            "--request",
            "packet",
            "--inbox",
            "0x1111111111111111111111111111111111111111",
        ];
        assert!(Cli::try_parse_from(args).is_ok());
        assert!(Cli::try_parse_from(args.into_iter().chain(["--response", "proof"])).is_err());
        assert!(Cli::try_parse_from(args.into_iter().chain(["--instance-id", "1"])).is_err());
    }

    #[test]
    fn recovered_signature_binds_the_verified_statement_and_instance() {
        use raiko2_remote_protocol::Raiko2ProofResult;
        use secp256k1::{PublicKey, SecretKey};
        let secp = Secp256k1::new();
        let key = SecretKey::from_slice(&[7; 32]).unwrap();
        let signer = raiko2_sgx_runtime::bootstrap::public_key_to_address(
            &PublicKey::from_secret_key(&secp, &key),
        );
        let statement = B256::repeat_byte(0x42);
        let verifier = Address::repeat_byte(0x11);
        let chain = 167_001;
        let digest =
            raiko2_protocol_shasta::libhash::hash_public_input(statement, chain, verifier, signer);
        let msg = Message::from_digest_slice(digest.as_slice()).unwrap();
        let (id, sig) = secp.sign_ecdsa_recoverable(&msg, &key).serialize_compact();
        let mut proof = 17u32.to_be_bytes().to_vec();
        proof.extend_from_slice(signer.as_slice());
        proof.extend_from_slice(&sig);
        proof.push(27 + u8::try_from(i32::from(id)).unwrap());
        let response = |bytes: &[u8]| {
            Raiko2ProofResponse::success(Raiko2ProofResult {
                proof: Some(format!("0x{}", hex::encode(bytes))),
                input: format!("{digest:#x}"),
                instance_address: Some(format!("{signer:#x}")),
                ..Default::default()
            })
        };
        let check = |bytes: &[u8], hash, instance| {
            verify_signature(response(bytes), hash, chain, verifier, instance, signer)
        };
        check(&proof, statement, 17).unwrap();
        assert!(check(&proof, statement, 18).is_err());
        assert!(check(&proof, B256::ZERO, 17).is_err());
        assert!(check(&proof[..88], statement, 17).is_err());
        proof[31] ^= 1;
        assert!(check(&proof, statement, 17).is_err());
    }

    #[test]
    fn accepts_a_request_at_the_byte_limit() {
        assert_eq!(read_bounded(&b"\x00\xff"[..], 2).unwrap(), b"\x00\xff");
    }

    #[test]
    fn rejects_extra_bytes_beyond_the_packet_limit() {
        assert_eq!(
            read_bounded(&b"\x00\xff\x00"[..], 2).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
