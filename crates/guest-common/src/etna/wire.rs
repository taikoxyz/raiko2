//! Etna v7 witness transport shared by SGX and SP1.

use super::EtnaExecutionWitnesses;
pub use super::Raiko2EtnaExecutionWitness;
use alloy_consensus::Header;
use alloy_primitives::{Address, Bytes, B256};
use anyhow::{ensure, Context, Result};
use raiko2_primitives::{ExecutionWitness, WitnessStateNode};
use raiko2_protocol::InputDataSource;
use raiko2_protocol_etna::input::ConsensusRangeInput;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, Write},
};

/// v7 frames JSON metadata followed by length-prefixed raw execution code.
pub const RAIKO2_ETNA_REQUEST_SCHEMA: &str = "raiko2-etna-request-v7";

/// Maximum serialized request size accepted for Etna proving.
pub const RAIKO2_ETNA_MAX_REQUEST_BYTES: usize = 64 * 1024 * 1024;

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
    pub ancestor_headers: Vec<Header>,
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

const MAGIC: &[u8; 4] = b"ETN7";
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

/// Count preflight bytes or collect the packet, enforcing the same cap while writing.
#[derive(Default)]
struct PacketWriter<'a> {
    bytes: Option<&'a mut Vec<u8>>,
    written: usize,
}

impl Write for PacketWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > RAIKO2_ETNA_MAX_REQUEST_BYTES - self.written {
            return Err(io::Error::other(
                "Etna request exceeds the 64 MiB body limit",
            ));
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
        ensure!(
            bytes.len() <= RAIKO2_ETNA_MAX_REQUEST_BYTES,
            "Etna request exceeds the 64 MiB body limit"
        );
        let mut frames = bytes
            .strip_prefix(MAGIC)
            .context("invalid Etna packet magic")?;
        read_frame(&mut frames)
    }

    /// Decode one complete packet. Index order determines the number of raw frames.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let metadata = Self::metadata(bytes)?;
        let mut request: Self =
            serde_json::from_slice(metadata).context("invalid Etna metadata")?;
        let count = request.code_count()?;
        let mut frames = &bytes[HEADER_LEN + metadata.len()..];
        for _ in 0..count {
            request
                .payload
                .shared_codes
                .push(Bytes::copy_from_slice(read_frame(&mut frames)?));
        }
        ensure!(frames.is_empty(), "trailing Etna packet bytes");
        Ok(request)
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

    fn write_packet(&self, out: &mut PacketWriter) -> Result<()> {
        ensure!(
            self.code_count()? == self.payload.shared_codes.len(),
            "Etna code pool length mismatch"
        );
        out.write_all(MAGIC)?;
        out.write_all(&[0; 4])?;
        serde_json::to_writer(&mut *out, self)?;
        if let Some(bytes) = &mut out.bytes {
            let len = u32::try_from(out.written - HEADER_LEN)?;
            bytes[MAGIC.len()..HEADER_LEN].copy_from_slice(&len.to_le_bytes());
        }
        for code in &self.payload.shared_codes {
            out.write_all(&u32::try_from(code.len())?.to_le_bytes())?;
            out.write_all(code)?;
        }
        Ok(())
    }

    /// Measure the bounded backend packet without duplicating it in memory.
    pub fn encoded_len(&self) -> Result<usize> {
        let mut out = PacketWriter::default();
        self.write_packet(&mut out)?;
        Ok(out.written)
    }

    /// Encode the v7 packet with little-endian u32 frame lengths.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.write_packet(&mut PacketWriter {
            bytes: Some(&mut bytes),
            written: 0,
        })?;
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

    pub fn execution_witnesses(&self) -> EtnaExecutionWitnesses<'_> {
        EtnaExecutionWitnesses {
            blocks: &self.executions,
            ancestor_headers: &self.ancestor_headers,
            shared_state_nodes: &self.shared_state_nodes,
            shared_codes: &self.shared_codes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_cap_includes_the_last_byte_and_rejects_overflow_before_writing() {
        let mut bytes = Vec::new();
        let mut writer = PacketWriter {
            written: RAIKO2_ETNA_MAX_REQUEST_BYTES - 3,
            bytes: Some(&mut bytes),
        };
        writer.write_all(b"ab").unwrap();
        assert!(writer.write_all(b"cd").is_err());
        writer.write_all(b"c").unwrap();
        assert!(writer.write_all(b"d").is_err());
        assert_eq!(bytes, b"abc");
    }
}
