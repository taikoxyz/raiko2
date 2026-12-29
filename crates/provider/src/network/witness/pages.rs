//! Hash-pinned Etna witness reads. Each reader and its verified preimages live for one range.

use std::collections::{HashMap, HashSet};

use alloy::rlp::{Decodable, Header};
use alloy_primitives::{B256, Bytes, keccak256};
use base64::{Engine, engine::general_purpose::STANDARD};
use raiko2_primitives::{ExecutionWitness, RaikoError, RaikoResult};
use reth_ethereum_primitives::Block;

use super::{RpcL2Provider, TaikoSystemProofTargets};
use crate::etna::ReadRpc;

const MANIFEST: &str = "debug_executionWitnessManifestV1";
const CODES: &str = "debug_executionWitnessCodesV1";
const PAGE_LIMIT: usize = 4 * 1024 * 1024;
const PAGE_HASHES: usize = 256;

fn invalid(reason: &str) -> RaikoError {
    RaikoError::RPC(format!("invalid Etna witness: {reason}"))
}

/// Decode exactly one list. The HTTP limit also covers the JSON and Base64 overhead.
fn list(encoded: &str, limit: usize) -> RaikoResult<Bytes> {
    if encoded.len() > limit.div_ceil(3) * 4 {
        return Err(invalid("encoded response exceeds limit"));
    }
    let bytes = Bytes::from(
        STANDARD
            .decode(encoded)
            .map_err(|_| invalid("invalid base64"))?,
    );
    if bytes.len() > limit {
        return Err(invalid("decoded response exceeds limit"));
    }
    let mut input = bytes.as_ref();
    let body = Header::decode_bytes(&mut input, true).map_err(|_| invalid("expected RLP list"))?;
    if !input.is_empty() {
        return Err(invalid("trailing RLP data"));
    }
    Ok(bytes.slice_ref(body))
}

fn field<'a>(input: &mut &'a [u8]) -> RaikoResult<&'a [u8]> {
    Header::decode_bytes(input, true).map_err(|_| invalid("missing manifest list"))
}

fn item<'a>(input: &mut &'a [u8]) -> RaikoResult<&'a [u8]> {
    Header::decode_bytes(input, false).map_err(|_| invalid("expected RLP byte string"))
}

// Bound collection overhead as well as encoded bytes before growing vectors.
fn strings(input: &mut &[u8], limit: usize) -> RaikoResult<Vec<Bytes>> {
    let mut body = field(input)?;
    let mut values = Vec::new();
    while !body.is_empty() {
        if values.len() == limit {
            return Err(invalid("too many manifest items"));
        }
        values.push(Bytes::copy_from_slice(item(&mut body)?));
    }
    Ok(values)
}

fn manifest(
    encoded: &str,
    limit: usize,
    block: B256,
    parent: B256,
) -> RaikoResult<(ExecutionWitness, Vec<B256>)> {
    let body = list(encoded, limit)?;
    let mut input = body.as_ref();
    if B256::decode(&mut input) != Ok(block) || B256::decode(&mut input) != Ok(parent) {
        return Err(invalid("manifest block or parent hash mismatch"));
    }
    let raw = alloy_rpc_types_debug::ExecutionWitness {
        headers: strings(&mut input, 256)?,
        state: strings(&mut input, limit / size_of::<Bytes>())?,
        keys: strings(&mut input, limit / size_of::<Bytes>())?,
        codes: Vec::new(),
    };
    let mut refs = field(&mut input)?;
    if !input.is_empty() {
        return Err(invalid("unexpected manifest fields"));
    }
    let mut hashes = Vec::new();
    while !refs.is_empty() {
        hashes.push(B256::decode(&mut refs).map_err(|_| invalid("invalid code hash"))?);
    }
    let witness =
        ExecutionWitness::try_from(raw).map_err(|_| invalid("invalid ancestor header"))?;
    Ok((witness, hashes))
}

/// Bytecode shared across blocks is charged once, when its preimage is first verified.
pub struct PagedWitnessBatch {
    /// Canonical execution witnesses in the same order as the input blocks.
    pub witnesses: Vec<ExecutionWitness>,
    /// Total size of newly verified code preimages in this batch.
    pub new_code_bytes: usize,
}

/// Reads a single execution range from the configured witness endpoint.
pub struct EtnaWitnessReader<'a> {
    rpc: &'a ReadRpc,
    l2: &'a RpcL2Provider,
    targets: Option<TaikoSystemProofTargets>,
    codes: HashMap<B256, Bytes>,
}

impl<'a> EtnaWitnessReader<'a> {
    pub(crate) fn new(rpc: &'a ReadRpc, l2: &'a RpcL2Provider) -> Self {
        Self {
            rpc,
            l2,
            targets: None,
            codes: HashMap::new(),
        }
    }

    /// Only the first manifest can negotiate a fallback to the legacy batch RPC.
    ///
    /// # Errors
    /// Fails on unavailable pages, incorrect identities, malformed responses or budget exhaustion.
    pub async fn try_batch(
        &mut self,
        blocks: &[Block],
        max_bytes: usize,
    ) -> RaikoResult<Option<PagedWitnessBatch>> {
        let mut remaining = max_bytes;
        let witnesses = self
            .try_batch_charging(blocks, |bytes| {
                remaining = remaining
                    .checked_sub(bytes)
                    .ok_or_else(|| invalid("code exceeds aggregate resource byte limit"))?;
                Ok(())
            })
            .await?;
        Ok(witnesses.map(|witnesses| PagedWitnessBatch {
            witnesses,
            new_code_bytes: max_bytes - remaining,
        }))
    }

    /// Charge each verified page through the caller's resource budget before retaining it.
    ///
    /// # Errors
    /// Propagates the budget's error unchanged. Invalid pages always fail as RPC errors.
    pub async fn try_batch_charging(
        &mut self,
        blocks: &[Block],
        mut charge: impl FnMut(usize) -> RaikoResult<()>,
    ) -> RaikoResult<Option<Vec<ExecutionWitness>>> {
        let mut witnesses = Vec::with_capacity(blocks.len());
        for block in blocks {
            let hash = block.header.hash_slow();
            let Some(encoded) = self
                .rpc
                .request_if_supported::<String>(MANIFEST, (hash,))
                .await?
            else {
                if self.targets.is_none() {
                    return Ok(None);
                }
                return Err(invalid("manifest method disappeared during range"));
            };
            let limit = self.rpc.max_response_bytes;
            let (mut witness, hashes) = manifest(&encoded, limit, hash, block.header.parent_hash)?;
            drop(encoded);
            if self.targets.is_none() {
                self.targets = Some(self.l2.witness_context("fetching witnesses").await?.2);
            }
            self.fetch_missing(hash, &hashes, &mut charge).await?;
            witness.codes = hashes.iter().map(|h| self.codes[h].clone()).collect();
            witnesses.push((block.header.number, witness));
        }
        if let Some(targets) = &self.targets {
            self.l2
                .supplement_taiko_system_account_proofs(&mut witnesses, targets)
                .await?;
        }
        Ok(Some(witnesses.into_iter().map(|(_, w)| w).collect()))
    }

    async fn fetch_missing(
        &mut self,
        block: B256,
        hashes: &[B256],
        charge: &mut impl FnMut(usize) -> RaikoResult<()>,
    ) -> RaikoResult<()> {
        let mut seen = HashSet::new();
        let missing = hashes
            .iter()
            .copied()
            .filter(|hash| !self.codes.contains_key(hash) && seen.insert(*hash))
            .collect::<Vec<_>>();
        let mut pending = missing.as_slice();
        while !pending.is_empty() {
            let requested = &pending[..pending.len().min(PAGE_HASHES)];
            let encoded: String = self.rpc.request(CODES, (block, requested)).await?;
            let page = list(&encoded, PAGE_LIMIT)?;
            let mut input = page.as_ref();
            if input.is_empty() {
                return Err(invalid("empty code page"));
            }
            let mut verified = Vec::with_capacity(requested.len());
            let mut bytes = 0;
            while !input.is_empty() {
                let expected = requested
                    .get(verified.len())
                    .ok_or_else(|| invalid("too many codes"))?;
                let code = item(&mut input)?;
                if code.is_empty() || keccak256(code) != *expected {
                    return Err(invalid("empty code or hash mismatch"));
                }
                bytes += code.len();
                verified.push((*expected, page.slice_ref(code)));
            }
            charge(bytes)?;
            pending = &pending[verified.len()..];
            self.codes.extend(verified);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
