//! Etna blob payload projection and native strict execution.

mod context;
#[cfg(not(target_os = "zkvm"))]
pub use context::verify_sgx_range_input_acceptance;
pub use context::{etna_devnet_config, verify_range_input_acceptance, EtnaAcceptancePolicy};
mod consensus;
pub use consensus::{
    verify_blob_range_statement_consensus, ConsensusParameters, ConsensusWitness,
    L1CommitteeWitness, ParentConsensusWitness,
};
mod execution;
pub use execution::{
    verify_blob_range_statement_execution, EtnaCodeFrames, EtnaExecutionWitnesses,
    Raiko2EtnaExecutionWitness,
};
mod input;
pub use input::{verify_range_input_consensus, verify_range_input_execution};

use alloy_consensus::Header;
use alloy_eips::eip4844::BYTES_PER_BLOB;
use alloy_primitives::B256;
use anyhow::{ensure, Context, Result};
use flate2::{Decompress, FlushDecompress, Status};
use raiko2_primitives::blob::util::{
    commitment_to_version_hash, verify_blob_proof_of_equivalence, KzgCommitmentBytes,
};
use raiko2_protocol::InputDataSource;
use raiko2_protocol_etna::{
    anchor::verify_anchor_inbox_witness,
    l1_history::verify_l1_history,
    payload::verify_decompressed_execution_payload,
    projection::{ExecutionProjection, TransactionInput},
    range::{verify_range_statement_projection, RangeBlock, RangeProjectionContext},
    statement::LandStatement,
};
use raiko2_protocol_shasta::shasta::decode_blob;

const MAX_BLOBS: usize = 6;
const PAYLOAD_BYTES_PER_BLOB: usize = BYTES_PER_BLOB * 127 / 128 - 4;
const PAYLOAD_VERSION: u8 = 0x06;
const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
const INFLATE_CHUNK_BYTES: usize = 8 * 1024;

fn validate_blob_count(count: usize) -> Result<()> {
    ensure!(
        (1..=MAX_BLOBS).contains(&count),
        "Etna payload requires between 1 and {MAX_BLOBS} blobs"
    );
    Ok(())
}

fn decode_blob_payload(blobs: &[impl AsRef<[u8]>]) -> Result<Vec<u8>> {
    validate_blob_count(blobs.len())?;

    let mut payload = Vec::with_capacity(blobs.len() * PAYLOAD_BYTES_PER_BLOB);
    for (index, raw) in blobs.iter().enumerate() {
        let raw = raw.as_ref();
        let blob = raw.try_into().with_context(|| {
            format!("Etna blob {index} has invalid length, expected {BYTES_PER_BLOB} bytes")
        })?;
        // The decoder checks the reserved bits after the first field element.
        ensure!(
            raw[0] & 0xc0 == 0,
            "Etna blob {index} has invalid first field element"
        );
        let len = decode_blob(blob, &mut payload)
            .with_context(|| format!("invalid Etna blob encoding at index {index}"))?;
        ensure!(
            index + 1 == blobs.len() || len == PAYLOAD_BYTES_PER_BLOB,
            "nonfinal Etna blob {index} is not full"
        );
    }
    Ok(payload)
}

fn decode_execution_payload(bytes: &[u8]) -> Result<Vec<u8>> {
    let (&version, compressed) = bytes
        .split_first()
        .context("missing Etna payload version")?;
    ensure!(
        version == PAYLOAD_VERSION,
        "unsupported Etna payload version {version}"
    );

    let mut decoder = Decompress::new(true);
    let mut output = Vec::new();
    let mut chunk = [0; INFLATE_CHUNK_BYTES];
    let mut input_offset = 0;
    loop {
        let output_before = decoder.total_out();
        let status = decoder
            .decompress(
                &compressed[input_offset..],
                &mut chunk,
                FlushDecompress::None,
            )
            .context("invalid Etna zlib stream")?;
        let consumed =
            usize::try_from(decoder.total_in()).context("Etna zlib input offset overflow")?;
        let produced = usize::try_from(decoder.total_out() - output_before)
            .context("Etna zlib output size overflow")?;
        ensure!(
            produced <= MAX_DECOMPRESSED_BYTES - output.len(),
            "Etna payload exceeds the decompressed byte limit"
        );
        output.extend_from_slice(&chunk[..produced]);

        if status == Status::StreamEnd {
            ensure!(
                consumed == compressed.len(),
                "trailing bytes after the Etna zlib stream"
            );
            return Ok(output);
        }
        ensure!(
            consumed != input_offset || produced != 0,
            "incomplete Etna zlib stream"
        );
        input_offset = consumed;
    }
}

/// Verifies that the ordered Etna blobs derive exactly the projected execution list.
///
/// The caller authenticates these same blobs using KZG and binds their ordered
/// versioned hashes to the statement. It establishes the complete projected
/// range and its context, and verifies execution of those matched blocks.
///
/// # Errors
///
/// Returns an error if blob packing, V6 decompression or execution-list
/// equality fails.
pub fn verify_blob_execution_payload(
    blobs: &[impl AsRef<[u8]>],
    projected: &[ExecutionProjection<'_>],
) -> Result<()> {
    let payload = decode_blob_payload(blobs)?;
    let decoded = decode_execution_payload(&payload)?;
    verify_decompressed_execution_payload(&decoded, projected)?;
    Ok(())
}

/// Authenticates each ordered Etna blob against its expected versioned hash.
///
/// The composing verifier obtains `expected_hashes` from the authenticated
/// proposal context and uses the same bytes for Etna payload derivation.
///
/// # Errors
///
/// Returns an error for invalid source shape, an unexpected versioned hash
/// or a malformed or invalid proof of equivalence.
pub fn verify_blob_authentication(
    source: &InputDataSource,
    expected_hashes: &[B256],
) -> Result<()> {
    let count = expected_hashes.len();
    validate_blob_count(count)?;
    ensure!(
        source.tx_data_from_blob.len() == count
            && source.blob_commitments.len() == count
            && source.blob_proofs.len() == count,
        "Etna blob, commitment, proof and expected hash counts differ"
    );
    ensure!(
        source.tx_data_from_calldata.is_empty(),
        "Etna blob source contains inline calldata"
    );
    ensure!(
        !source.is_forced_inclusion,
        "Etna blob source sets the legacy forced-inclusion flag"
    );

    for (index, (blob, expected_hash)) in source
        .tx_data_from_blob
        .iter()
        .zip(expected_hashes)
        .enumerate()
    {
        let commitment: &KzgCommitmentBytes = source.blob_commitments[index]
            .as_slice()
            .try_into()
            .with_context(|| format!("Etna blob {index} commitment must contain 48 bytes"))?;
        let proof: &KzgCommitmentBytes = source.blob_proofs[index]
            .as_slice()
            .try_into()
            .with_context(|| format!("Etna blob {index} proof must contain 48 bytes"))?;
        ensure!(
            commitment_to_version_hash(commitment) == *expected_hash,
            "Etna blob {index} versioned hash mismatch"
        );
        verify_blob_proof_of_equivalence(blob, commitment, proof)
            .with_context(|| format!("Etna blob {index} proof of equivalence failed"))?;
    }
    Ok(())
}

/// Authenticates the ordered source and derives the exact projected execution list.
///
/// The caller obtains `expected_hashes` from the authenticated proposal context
/// and establishes the complete range and its execution validity.
///
/// # Errors
///
/// Returns an error if ordered blob authentication, payload derivation or
/// execution-list equality fails.
pub fn verify_authenticated_blob_execution_payload(
    source: &InputDataSource,
    expected_hashes: &[B256],
    projected: &[ExecutionProjection<'_>],
) -> Result<()> {
    verify_blob_authentication(source, expected_hashes)?;
    verify_blob_execution_payload(&source.tx_data_from_blob, projected)
}

/// Borrowed native openings authenticated against the landing statement's explicit L1 reference.
pub use raiko2_protocol_etna::l1_history::L1HistoryProof as L1AnchorProof;

// Preserve both original RLP spans; the Inbox opening is verified under the same raw header.
fn anchor_witness_parts(witness: &[u8]) -> Result<(&[u8], &[u8])> {
    let mut outer = witness;
    let mut fields = alloy_rlp::Header::decode_bytes(&mut outer, true)?;
    ensure!(outer.is_empty(), "trailing bytes after anchor witness");
    let raw = alloy_rlp::Header::decode_bytes(&mut fields, false)?;
    let inbox = fields;
    alloy_rlp::Header::decode_bytes(&mut fields, true)?;
    let inbox = &inbox[..inbox.len() - fields.len()];
    ensure!(fields.is_empty(), "extra anchor witness fields");
    Ok((raw, inbox))
}

fn verify_l1_anchor_roots(
    blocks: &[RangeBlock<'_, impl TransactionInput>],
    projected: &[ExecutionProjection<'_>],
    statement: &LandStatement<'_>,
    proof: L1AnchorProof<'_>,
) -> Result<()> {
    let reference_number = u64::try_from(statement.input.l1_reference_block_number)
        .map_err(|_| anyhow::anyhow!("Etna L1 reference number exceeds u64"))?;
    let headers = verify_l1_history(
        statement.l1_chain_id,
        reference_number,
        statement.l1_reference_block_hash,
        &proof,
    )?;
    let mut anchor_index = 0;
    for header in headers {
        let first_projection = anchor_index;
        while let Some(projection) = projected.get(anchor_index) {
            if projection.anchor_number() != header.number() {
                break;
            }
            let execution = blocks[anchor_index].execution_header;
            ensure!(
                execution.parent_beacon_block_root == Some(header.state_root()),
                "Etna L1 anchor state root mismatch at height {}",
                execution.number
            );
            if let Some(witness) = projection.anchor_witness() {
                let (carried, inbox_witness) =
                    anchor_witness_parts(witness).context("invalid Etna anchor witness")?;
                ensure!(
                    carried == header.raw(),
                    "Etna anchor witness header differs from authenticated L1 opening at height {}",
                    execution.number
                );
                verify_anchor_inbox_witness(inbox_witness, statement.inbox, header.state_root())?;
            }
            anchor_index += 1;
        }
        ensure!(
            anchor_index > first_projection,
            "Etna L1 history contains an unused L1 anchor at height {}",
            header.number()
        );
    }
    ensure!(
        anchor_index == projected.len(),
        "Etna L1 history does not contain every projected anchor"
    );
    Ok(())
}

/// Binds the ordered blob payload, projected range and landing statement.
///
/// The statement supplies the same ordered blob hashes for authentication
/// and digest construction. The caller authenticates the deployment, proof
/// origin and the statement's exact L1 reference number and hash, verifies
/// anchor Inbox state proofs, timing, rules, committee authority and
/// certificates, and checks strict execution of the matched
/// blocks before applying backend proof framing. This function verifies carried Inbox witnesses.
///
/// The native L1 proof binds every covered anchor to the same statement reference
/// using exact reference-header identity or parent hashes and EIP-2935 history links.
/// Carried anchor boxes must open the exact authenticated raw header. Inherited
/// anchors use that opening directly, including the incoming parent boundary.
/// The caller supplies the deployment profile's header and proof-node budgets
/// and binds the reference to L1 authority before accepting the digest.
///
/// # Errors
///
/// Returns an error if range or statement projection, blob authentication, payload derivation,
/// execution-list equality, L1 history authentication or anchor-root binding fails.
pub fn verify_blob_range_statement_projection<'a>(
    source: &InputDataSource,
    blocks: &[RangeBlock<'a, impl TransactionInput>],
    context: &RangeProjectionContext,
    statement: &LandStatement<'_>,
    parent_execution_header: &Header,
    l1_anchor_proof: L1AnchorProof<'_>,
) -> Result<(Vec<ExecutionProjection<'a>>, B256)> {
    validate_blob_count(statement.blob_hashes.len())?;
    let (projected, digest) =
        verify_range_statement_projection(blocks, context, statement, parent_execution_header)?;
    verify_l1_anchor_roots(blocks, &projected, statement, l1_anchor_proof)?;
    verify_authenticated_blob_execution_payload(source, statement.blob_hashes, &projected)?;
    Ok((projected, digest))
}

#[cfg(any(test, feature = "etna-wire"))]
mod sp1;
#[cfg(any(test, feature = "etna-wire"))]
pub mod wire;
#[cfg(all(any(test, feature = "etna-wire"), not(target_os = "zkvm")))]
pub use sp1::sp1_range_input;
#[cfg(any(test, feature = "etna-wire"))]
pub use sp1::{verify_sp1_range, SP1_ETNA_MAX_BLOCKS};

#[cfg(test)]
mod tests;
