//! External ETN9 witness transport and private EP12 input for SP1.

pub use super::Raiko2EtnaExecutionWitness;
use super::{
    context::DEVNET_MAX_BLOCK_BYTES, validate_blob_count, EtnaCodeFrames, EtnaExecutionWitnesses,
    BYTES_PER_BLOB, SP1_ETNA_MAX_BLOCKS,
};
use alloy_consensus::Header;
use alloy_primitives::{Address, Bytes, B256};
use anyhow::{ensure, Context, Result};
use bincode::Options;
use raiko2_primitives::{ExecutionWitness, WitnessStateNode};
use raiko2_protocol::InputDataSource;
use raiko2_protocol_etna::input::ConsensusRangeInput;
use raiko2_stateless::WitnessCodePool;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

/// v9 frames JSON metadata followed by raw execution code and raw trie nodes.
pub const RAIKO2_ETNA_REQUEST_SCHEMA: &str = "raiko2-etna-request-v9";

/// Maximum JSON metadata including the magic and length prefix.
pub const RAIKO2_ETNA_MAX_METADATA_BYTES: usize = 64 * 1024 * 1024;

/// Maximum complete v9 packet, including all raw frames.
pub const RAIKO2_ETNA_MAX_REQUEST_BYTES: usize = 512 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Raiko2EtnaRequest {
    pub schema: String,
    pub payload: Raiko2EtnaPayload,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Raiko2EtnaPayload {
    /// Supplied native blocks, certificates, execution-layer history and L1 state openings.
    pub input: ConsensusRangeInput<ExecutionWitness>,
    /// Existing blob/KZG input type, with the statement's original ordered blobs.
    pub data_source: InputDataSource,
    /// Existing execution resources in exact covered-height order.
    pub executions: Vec<Raiko2EtnaExecutionWitness>,
    /// Contiguous headers immediately before `input.range.parent_execution_header`, oldest first.
    #[serde(with = "raiko2_protocol_etna::compact::headers")]
    pub ancestor_headers: Vec<Header>,
    /// Only the packet codec carries these nodes, in hash order.
    #[serde(skip)]
    pub shared_state_nodes: Vec<WitnessStateNode>,
    /// Only the packet codec carries these bytes, in first-use order.
    #[serde(skip)]
    pub shared_codes: Vec<Bytes>,
    /// Configuration preimage, checked against the statement and proven Inbox state.
    pub staking: Address,
    pub unsettled_limit: u64,
    /// Concrete child verifier for this backend, used in its on-chain proof domain.
    pub verifier_address: Address,
    /// Immutable client job identity; compared with the verified landing digest.
    pub expected_statement_hash: B256,
}

const MAGIC: &[u8; 4] = b"ETN9";
/// Host and guest ship together, so the private layout changes with its magic.
const SP1_MAGIC: &[u8; 4] = b"EP12";
const HEADER_LEN: usize = MAGIC.len() + 4;

fn read_frame<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let (len, body) = input
        .split_first_chunk::<4>()
        .context("missing Etna frame length")?;
    let (frame, rest) = body
        .split_at_checked(u32::from_le_bytes(*len) as usize)
        .context("truncated Etna frame")?;
    *input = rest;
    Ok(frame)
}

// Align the whole frame, including its u32 length, so the code and node tail stays aligned.
fn frame_padding(len: usize) -> usize {
    (4 + len).next_multiple_of(8) - (4 + len)
}

fn metadata_padding(len: usize) -> usize {
    (HEADER_LEN + len).next_multiple_of(8) - (HEADER_LEN + len)
}

fn skip_padding(input: &mut &[u8], len: usize) -> Result<()> {
    let (padding, rest) = input
        .split_at_checked(len)
        .context("missing SP1 frame padding")?;
    ensure!(padding.iter().all(|&b| b == 0), "invalid SP1 frame padding");
    *input = rest;
    Ok(())
}

fn read_sp1_frame<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let frame = read_frame(input)?;
    skip_padding(input, frame_padding(frame.len()))?;
    Ok(frame)
}

/// Fixed-width integers, no trailing bytes.
fn sp1_metadata() -> impl bincode::Options {
    bincode::DefaultOptions::new().with_fixint_encoding()
}

/// Read a node after its little-endian u64 length, skipping the padding to 8 bytes.
fn read_node<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let (len, body) = input
        .split_first_chunk::<8>()
        .context("missing Etna node length")?;
    let len = usize::try_from(u64::from_le_bytes(*len))?;
    let (frame, rest) = len
        .checked_next_multiple_of(8)
        .and_then(|padded| body.split_at_checked(padded))
        .context("truncated Etna node")?;
    *input = rest;
    Ok(&frame[..len])
}

/// Count preflight bytes or collect the packet, enforcing the same cap while writing.
struct PacketWriter<'a> {
    bytes: Option<&'a mut Vec<u8>>,
    written: usize,
    limit: usize,
}

impl<'a> PacketWriter<'a> {
    fn new(bytes: Option<&'a mut Vec<u8>>) -> Self {
        Self {
            bytes,
            written: 0,
            limit: RAIKO2_ETNA_MAX_METADATA_BYTES,
        }
    }
}

impl Write for PacketWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.written {
            return Err(io::Error::other(format!(
                "Etna request exceeds the {} MiB body limit",
                self.limit / (1024 * 1024)
            )));
        }
        if let Some(buf) = &mut self.bytes {
            buf.extend_from_slice(bytes);
        }
        self.written += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Raiko2EtnaRequest {
    /// Bound and isolate the JSON for SGX collection limits before deserialization.
    pub fn metadata(bytes: &[u8]) -> Result<&[u8]> {
        Self::metadata_for(bytes, MAGIC)
    }

    fn metadata_for<'a>(bytes: &'a [u8], magic: &[u8; 4]) -> Result<&'a [u8]> {
        let limit = RAIKO2_ETNA_MAX_REQUEST_BYTES;
        ensure!(
            bytes.len() <= limit,
            "Etna request exceeds the {} MiB body limit",
            limit / (1024 * 1024)
        );
        let mut frames = bytes
            .strip_prefix(magic)
            .context("invalid Etna packet magic")?;
        let metadata = read_frame(&mut frames)?;
        ensure!(
            metadata.len() <= RAIKO2_ETNA_MAX_METADATA_BYTES - HEADER_LEN,
            "Etna metadata exceeds the byte limit"
        );
        Ok(metadata)
    }

    /// Decode a borrowed packet, retaining only the raw frames.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::decode_packet(bytes, false, Bytes::copy_from_slice)
    }

    /// Take ownership of the input so raw frames share its immutable backing buffer.
    pub fn decode_owned(packet: Vec<u8>) -> Result<Self> {
        let bytes = Bytes::from(packet);
        Self::decode_packet(&bytes, false, |frame| bytes.slice_ref(frame))
    }

    /// Only the range guest accepts private frames and uses the aligned code representation.
    pub(super) fn decode_sp1(packet: Vec<u8>) -> Result<(Self, bool)> {
        let aligned = packet.starts_with(SP1_MAGIC);
        let bytes = Bytes::from(packet);
        let request = Self::decode_packet(&bytes, aligned, |frame| bytes.slice_ref(frame))?;
        Ok((request, aligned))
    }

    fn decode_packet(bytes: &[u8], aligned: bool, retain: impl Fn(&[u8]) -> Bytes) -> Result<Self> {
        let metadata = Self::metadata_for(bytes, if aligned { SP1_MAGIC } else { MAGIC })?;
        let mut request: Self = if aligned {
            sp1_metadata()
                .deserialize(metadata)
                .context("invalid SP1 metadata")?
        } else {
            serde_json::from_slice(metadata).context("invalid Etna metadata")?
        };
        let codes = request.code_count()?;
        let nodes = request.node_count()?;
        let mut frames = &bytes[HEADER_LEN + metadata.len()..];
        if aligned {
            skip_padding(&mut frames, metadata_padding(metadata.len()))?;
            request.restore_sp1_frames(&mut frames)?;
        }
        ensure!(codes <= frames.len() / 4, "missing Etna code frames");
        for _ in 0..codes {
            request
                .payload
                .shared_codes
                .push(retain(read_frame(&mut frames)?));
        }
        let pool = &mut request.payload.shared_state_nodes;
        if aligned {
            // One index over the pool serves the whole range, so blocks do not list their nodes.
            ensure!(nodes == 0, "indexed SP1 state");
            while !frames.is_empty() {
                let node = retain(read_node(&mut frames)?);
                pool.push(WitnessStateNode::from_bytes(node));
            }
            return Ok(request);
        }
        ensure!(nodes <= frames.len() / 8, "missing Etna node frames");
        for _ in 0..nodes {
            let node = retain(read_node(&mut frames)?);
            pool.push(WitnessStateNode::from_bytes(node));
        }
        ensure!(frames.is_empty(), "trailing Etna packet bytes");
        Ok(request)
    }

    fn sp1_counts(&self) -> Result<(usize, usize)> {
        let blocks = self.payload.input.range.blocks.len();
        let blobs = self.payload.data_source.blob_commitments.len();
        ensure!(
            (1..=SP1_ETNA_MAX_BLOCKS).contains(&blocks),
            "invalid SP1 range length"
        );
        validate_blob_count(blobs)?;
        Ok((blocks, blobs))
    }

    fn restore_sp1_frames(&mut self, frames: &mut &[u8]) -> Result<()> {
        let (blocks, blobs) = self.sp1_counts()?;
        let originals = &mut self.payload.input.consensus.original_blocks;
        let data = &mut self.payload.data_source.tx_data_from_blob;
        ensure!(
            originals.is_empty() && data.is_empty(),
            "inline SP1 blocks or blobs"
        );
        for _ in 0..blocks {
            let frame = read_sp1_frame(frames)?;
            ensure!(
                (1..=DEVNET_MAX_BLOCK_BYTES).contains(&frame.len()),
                "invalid SP1 block length"
            );
            originals.push(frame.to_vec());
        }
        for _ in 0..blobs {
            let frame = read_sp1_frame(frames)?;
            ensure!(frame.len() == BYTES_PER_BLOB, "invalid SP1 blob length");
            data.push(frame.to_vec());
        }
        Ok(())
    }

    fn code_count(&self) -> Result<usize> {
        ensure!(
            self.schema == RAIKO2_ETNA_REQUEST_SCHEMA,
            "unsupported Etna request schema"
        );
        let mut count = 0;
        for block in &self.payload.executions {
            ensure!(block.witness.codes.is_empty(), "inline Etna execution code");
            for &index in &block.code_indices {
                let index = index as usize;
                ensure!(index <= count, "Etna code index out of bounds");
                if index == count {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    /// The largest index fixes the number of node frames. It cannot exceed the number of
    /// listed indices, so the bounded JSON also bounds the pool.
    fn node_count(&self) -> Result<usize> {
        let mut count = 0;
        let mut listed = 0;
        for block in &self.payload.executions {
            ensure!(
                block.witness.state.is_empty(),
                "inline Etna execution state"
            );
            let indices = &block.witness.state_indices;
            listed += indices.len();
            count = indices.iter().fold(count, |n, &i| n.max(i as usize + 1));
        }
        ensure!(count <= listed, "Etna node index out of bounds");
        Ok(count)
    }

    fn write_metadata(&self, out: &mut PacketWriter, aligned: bool) -> Result<()> {
        ensure!(
            self.code_count()? == self.payload.shared_codes.len(),
            "Etna code pool length mismatch"
        );
        ensure!(
            aligned || self.node_count()? == self.payload.shared_state_nodes.len(),
            "Etna node pool length mismatch"
        );
        out.write_all(if aligned { SP1_MAGIC } else { MAGIC })?;
        out.write_all(&[0; 4])?;
        if aligned {
            sp1_metadata().serialize_into(&mut *out, self)?;
        } else {
            serde_json::to_writer(&mut *out, self)?;
        }
        let metadata = out.written - HEADER_LEN;
        if let Some(bytes) = &mut out.bytes {
            let len = u32::try_from(metadata)?;
            bytes[MAGIC.len()..HEADER_LEN].copy_from_slice(&len.to_le_bytes());
        }
        if aligned {
            out.write_all(&[0; 7][..metadata_padding(metadata)])?;
        }
        Ok(())
    }

    fn raw_frames(&self) -> impl Iterator<Item = &Vec<u8>> {
        self.payload
            .input
            .consensus
            .original_blocks
            .iter()
            .chain(&self.payload.data_source.tx_data_from_blob)
    }

    fn finish_packet(
        &self,
        out: &mut PacketWriter,
        aligned: bool,
        nodes: &[WitnessStateNode],
        limit: usize,
    ) -> Result<()> {
        out.limit = limit;
        ensure!(
            out.written <= out.limit,
            "Etna metadata exceeds packet limit"
        );
        if aligned {
            for frame in self.raw_frames() {
                out.write_all(&u32::try_from(frame.len())?.to_le_bytes())?;
                out.write_all(frame)?;
                out.write_all(&[0; 7][..frame_padding(frame.len())])?;
            }
        }
        for code in &self.payload.shared_codes {
            let (length, padding) = if aligned {
                let body = WitnessCodePool::sp1_body_len(code.len());
                out.write_all(&u32::try_from(4 + body)?.to_le_bytes())?;
                (
                    WitnessCodePool::sp1_code_header(code).context("oversized SP1 code")?,
                    body - code.len(),
                )
            } else {
                (u32::try_from(code.len())?, 0)
            };
            out.write_all(&length.to_le_bytes())?;
            out.write_all(code)?;
            if aligned {
                out.write_all(&[0; 40][..padding])?;
            }
        }
        for node in nodes {
            let node = node.bytes();
            out.write_all(&(node.len() as u64).to_le_bytes())?;
            out.write_all(node)?;
            out.write_all(&[0; 7][..node.len().next_multiple_of(8) - node.len()])?;
        }
        Ok(())
    }

    #[cfg(not(target_os = "zkvm"))]
    fn aligned_packet_fits(
        &self,
        metadata: usize,
        nodes: &[WitnessStateNode],
        limit: usize,
    ) -> bool {
        let mut size = metadata;
        if size > limit {
            return false;
        }
        for frame in self.raw_frames() {
            size += (4 + frame.len()).next_multiple_of(8);
            if size > limit {
                return false;
            }
        }
        let codes = self.payload.shared_codes.iter();
        for body in codes
            .map(|code| WitnessCodePool::sp1_body_len(code.len()))
            .chain(
                nodes
                    .iter()
                    .map(|node| node.bytes().len().next_multiple_of(8)),
            )
        {
            size += 8 + body;
            if size > limit {
                return false;
            }
        }
        true
    }

    /// Encode private SP1 stdin, or the unmodified v9 packet if only that one fits in `limit`.
    ///
    /// `required` are the nodes that the guest cannot compute, or `None` for the whole pool.
    #[cfg(not(target_os = "zkvm"))]
    pub(super) fn encode_sp1(
        mut self,
        required: Option<Vec<WitnessStateNode>>,
        limit: usize,
    ) -> Result<Vec<u8>> {
        let (blocks, blobs) = self.sp1_counts()?;
        // These two byte arrays travel as frames after the metadata.
        let originals = std::mem::take(&mut self.payload.input.consensus.original_blocks);
        let data = std::mem::take(&mut self.payload.data_source.tx_data_from_blob);
        ensure!(
            originals.len() == blocks && data.len() == blobs,
            "SP1 frame count mismatch"
        );
        ensure!(
            originals
                .iter()
                .all(|b| (1..=DEVNET_MAX_BLOCK_BYTES).contains(&b.len())),
            "invalid SP1 block length"
        );
        ensure!(
            data.iter().all(|b| b.len() == BYTES_PER_BLOB),
            "invalid SP1 blob length"
        );
        let mut bytes = Vec::new();
        let mut out = PacketWriter::new(Some(&mut bytes));
        ensure!(
            self.node_count()? == self.payload.shared_state_nodes.len(),
            "Etna node pool length mismatch"
        );
        // Replay derives account and slot keys from EVM accesses and finds nodes by their hashes.
        let executions = self.payload.executions.iter_mut();
        let unused: Vec<_> = executions
            .map(|execution| {
                let witness = &mut execution.witness;
                (
                    std::mem::take(&mut witness.keys),
                    std::mem::take(&mut witness.state_indices),
                )
            })
            .collect();
        self.write_metadata(&mut out, true)?;
        self.payload.input.consensus.original_blocks = originals;
        self.payload.data_source.tx_data_from_blob = data;
        let pool = &self.payload.shared_state_nodes;
        let mut nodes = required.as_ref().unwrap_or(pool);
        let aligned = self.aligned_packet_fits(out.written, nodes, limit);
        if !aligned {
            for (execution, unused) in self.payload.executions.iter_mut().zip(unused) {
                (execution.witness.keys, execution.witness.state_indices) = unused;
            }
            bytes.clear();
            out = PacketWriter::new(Some(&mut bytes));
            self.write_metadata(&mut out, false)?;
            // The indices refer to the whole pool.
            nodes = &self.payload.shared_state_nodes;
        }
        self.finish_packet(&mut out, aligned, nodes, limit)?;
        Ok(bytes)
    }

    fn write_packet(&self, out: &mut PacketWriter) -> Result<()> {
        self.write_metadata(out, false)?;
        self.finish_packet(
            out,
            false,
            &self.payload.shared_state_nodes,
            RAIKO2_ETNA_MAX_REQUEST_BYTES,
        )
    }

    /// Measure the bounded backend packet without duplicating it in memory.
    pub fn encoded_len(&self) -> Result<usize> {
        let mut out = PacketWriter::new(None);
        self.write_packet(&mut out)?;
        Ok(out.written)
    }

    /// Encode the v9 packet. JSON and code lengths are little-endian u32, node lengths u64.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.write_packet(&mut PacketWriter::new(Some(&mut bytes)))?;
        Ok(bytes)
    }
}

impl Raiko2EtnaPayload {
    /// Pool every range, including a single block with no duplicate code.
    pub fn compact_execution_codes(&mut self) -> Result<()> {
        ensure!(
            self.shared_codes.is_empty()
                && self.executions.iter().all(|e| e.code_indices.is_empty()),
            "Etna execution codes already indexed"
        );
        let mut indices = BTreeMap::new();
        for execution in &mut self.executions {
            for code in std::mem::take(&mut execution.witness.codes) {
                let next = u32::try_from(self.shared_codes.len())?;
                let index = indices.entry(code.clone()).or_insert_with(|| {
                    self.shared_codes.push(code);
                    next
                });
                execution.code_indices.push(*index);
            }
        }
        Ok(())
    }

    /// Pool every range, including a single block with no duplicate nodes, in hash order.
    pub fn compact_execution_state(&mut self) -> Result<()> {
        ensure!(
            self.shared_state_nodes.is_empty()
                && self
                    .executions
                    .iter()
                    .all(|e| e.witness.state_indices.is_empty()),
            "Etna execution state already indexed"
        );
        let nodes = self.executions.iter().flat_map(|e| &e.witness.state);
        let pool = ExecutionWitness::canonicalize_state_nodes(nodes.cloned().collect());
        for execution in &mut self.executions {
            for node in std::mem::take(&mut execution.witness.state) {
                let index = pool.partition_point(|n| n.hash() < node.hash());
                execution.witness.state_indices.push(u32::try_from(index)?);
            }
        }
        self.shared_state_nodes = pool;
        Ok(())
    }

    pub fn execution_witnesses(&self) -> EtnaExecutionWitnesses<'_> {
        EtnaExecutionWitnesses {
            blocks: &self.executions,
            ancestor_headers: &self.ancestor_headers,
            shared_state_nodes: &self.shared_state_nodes,
            shared_codes: EtnaCodeFrames::Raw(&self.shared_codes),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_space_is_only_for_raw_frames() {
        let mut packet = vec![0; RAIKO2_ETNA_MAX_METADATA_BYTES + 1];
        packet[..MAGIC.len()].copy_from_slice(MAGIC);
        let max = (RAIKO2_ETNA_MAX_METADATA_BYTES - HEADER_LEN) as u32;
        packet[MAGIC.len()..HEADER_LEN].copy_from_slice(&max.to_le_bytes());
        assert!(Raiko2EtnaRequest::metadata(&packet).is_ok());
        packet[MAGIC.len()..HEADER_LEN].copy_from_slice(&(max + 1).to_le_bytes());
        assert!(Raiko2EtnaRequest::metadata(&packet).is_err());
    }

    #[test]
    fn packet_cap_includes_the_last_byte_and_rejects_overflow_before_writing() {
        for limit in [
            RAIKO2_ETNA_MAX_METADATA_BYTES,
            RAIKO2_ETNA_MAX_REQUEST_BYTES,
        ] {
            let mut bytes = Vec::new();
            let mut writer = PacketWriter::new(Some(&mut bytes));
            writer.limit = limit;
            writer.written = limit - 3;
            writer.write_all(b"ab").unwrap();
            assert!(writer.write_all(b"cd").is_err());
            writer.write_all(b"c").unwrap();
            assert!(writer.write_all(b"d").is_err());
            assert_eq!(bytes, b"abc");
        }
    }
}
