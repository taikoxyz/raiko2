//! Exact-height `CometBFT` reads, preserving Etna's native protobuf representation.

use std::time::Duration;

use etna_core::{
    comet::{
        codec::decode_canonical_block,
        native::{Block, Commit, RawBlock, RawCommit},
        verify::header_hash,
    },
    key::{CometPublicKey, ConsensusKey},
    params::MAX_SET_MEMBERS,
};
use prost::Message;
use raiko2_primitives::{RaikoError, RaikoResult};
use serde::Deserialize;
use serde_json::{Value, json};
use tendermint::block::{Header, Id};
use tendermint_proto::{google::protobuf::Timestamp, v0_38::types::Header as RawHeader};
use url::Url;

use super::rpc::ReadRpc;

/// A block response retaining both the original canonical wire bytes and its projection.
#[derive(Debug)]
pub struct EtnaCometBlock {
    pub original: Vec<u8>,
    pub block: Block,
    pub id: Id,
}

/// A standalone native certificate retaining the signed header and canonical wire bytes.
#[derive(Debug)]
pub struct EtnaCometCommit {
    pub original: Vec<u8>,
    pub header: Header,
    pub id: Id,
}

/// Read-only historical Comet sources for an exact Etna range.
#[async_trait::async_trait]
#[expect(
    clippy::double_must_use,
    reason = "async-trait adds must_use to already must-use boxed futures"
)]
pub trait EtnaCometSource: Send + Sync {
    async fn block(&self, height: u64) -> RaikoResult<EtnaCometBlock>;
    async fn commit(&self, height: u64) -> RaikoResult<EtnaCometCommit>;
    async fn validators(&self, height: u64) -> RaikoResult<Vec<(ConsensusKey, u64)>>;
}

/// Bounded stock `CometBFT` JSON-RPC source using native Etna wire codecs.
#[derive(Clone)]
pub struct EtnaCometProvider(ReadRpc);

impl EtnaCometProvider {
    /// Constructs a read-only historical Comet client.
    ///
    /// # Errors
    /// Returns an error when the RPC endpoint, timeout or response limit is invalid,
    /// or when the HTTP client cannot be constructed.
    pub fn new(endpoint: Url, timeout: Duration, max_response_bytes: usize) -> RaikoResult<Self> {
        Ok(Self(ReadRpc::new(endpoint, timeout, max_response_bytes)?))
    }
}

#[derive(Deserialize)]
struct BlockResponse {
    block_id: Id,
    block: Value,
}

#[derive(Deserialize)]
struct CommitResponse {
    signed_header: SignedHeader,
}

#[derive(Deserialize)]
struct SignedHeader {
    header: Value,
    commit: Commit,
}

#[derive(Deserialize)]
struct ValidatorPage {
    block_height: String,
    total: String,
    validators: Vec<ValidatorRow>,
}

#[derive(Deserialize)]
struct ValidatorRow {
    pub_key: CometPublicKey,
    voting_power: String,
}

const VALIDATORS_PER_PAGE: usize = 100;

#[async_trait::async_trait]
impl EtnaCometSource for EtnaCometProvider {
    async fn block(&self, height: u64) -> RaikoResult<EtnaCometBlock> {
        check_height(height)?;
        let response: BlockResponse = self
            .0
            .request("block", json!({"height": height.to_string()}))
            .await?;
        decode_block_response(response, height)
    }

    async fn commit(&self, height: u64) -> RaikoResult<EtnaCometCommit> {
        check_height(height)?;
        let response: CommitResponse = self
            .0
            .request("commit", json!({"height": height.to_string()}))
            .await?;
        decode_commit_response(response, height)
    }

    async fn validators(&self, height: u64) -> RaikoResult<Vec<(ConsensusKey, u64)>> {
        check_height(height)?;
        let height_text = height.to_string();
        let per_page_text = VALIDATORS_PER_PAGE.to_string();
        let mut out = Vec::new();
        let mut expected = None;
        for page in 1..=MAX_SET_MEMBERS.div_ceil(VALIDATORS_PER_PAGE) {
            let response: ValidatorPage = self
                .0
                .request(
                    "validators",
                    json!({
                        "height": height_text,
                        "page": page.to_string(),
                        "per_page": per_page_text,
                    }),
                )
                .await?;
            let invalid =
                || comet_error(format!("invalid validator page {page} at height {height}"));
            let total = response.total.parse::<usize>().map_err(|_| invalid())?;
            if response.block_height != height_text
                || !(1..=MAX_SET_MEMBERS).contains(&total)
                || expected
                    .replace(total)
                    .is_some_and(|previous| previous != total)
                || response.validators.len()
                    != VALIDATORS_PER_PAGE.min(total.saturating_sub(out.len()))
            {
                return Err(invalid());
            }
            for row in response.validators {
                out.push((
                    row.pub_key.0,
                    row.voting_power.parse().map_err(|_| invalid())?,
                ));
            }
            if out.len() == total {
                return Ok(out);
            }
        }
        Err(comet_error(format!(
            "incomplete validators at height {height}"
        )))
    }
}

fn check_height(height: u64) -> RaikoResult<()> {
    if height == 0 || i64::try_from(height).is_err() {
        return Err(comet_error(format!("invalid requested height {height}")));
    }
    Ok(())
}

fn comet_error(message: impl std::fmt::Display) -> RaikoError {
    RaikoError::Preflight(format!("Etna Comet: {message}"))
}

fn decode_block_response(response: BlockResponse, height: u64) -> RaikoResult<EtnaCometBlock> {
    let (original, block) = decode_rpc_block(response.block)?;
    if block.header.height.value() != height || header_hash(&block.header) != response.block_id.hash
    {
        return Err(comet_error(format!(
            "block identity mismatch at height {height}"
        )));
    }
    Ok(EtnaCometBlock {
        original,
        block,
        id: response.block_id,
    })
}

fn decode_commit_response(response: CommitResponse, height: u64) -> RaikoResult<EtnaCometCommit> {
    let SignedHeader { header, commit } = response.signed_header;
    let header: Header = decode_rpc_header(header)?
        .try_into()
        .map_err(|_| comet_error("invalid commit header"))?;
    if header.height.value() != height
        || commit.height.value() != height
        || header_hash(&header) != commit.block_id.hash
    {
        return Err(comet_error(format!(
            "commit identity mismatch at height {height}"
        )));
    }
    let id = commit.block_id;
    Ok(EtnaCometCommit {
        original: RawCommit::from(commit).encode_to_vec(),
        header,
        id,
    })
}

fn required_timestamp(value: Option<&Value>) -> RaikoResult<Timestamp> {
    let value = value
        .filter(|value| value.is_string())
        .ok_or_else(|| comet_error("missing explicit RPC header or vote timestamp"))?;
    serde_json::from_value(value.clone()).map_err(|_| comet_error("invalid RPC timestamp"))
}

fn decode_rpc_header(value: Value) -> RaikoResult<RawHeader> {
    let timestamp = required_timestamp(value.get("time"))?;
    let mut header: RawHeader =
        serde_json::from_value(value).map_err(|_| comet_error("invalid raw RPC header"))?;
    // The generic SDK adapter maps an explicit Unix epoch to an absent protobuf field.
    header.time = Some(timestamp);
    Ok(header)
}

fn decode_rpc_block(value: Value) -> RaikoResult<(Vec<u8>, Block)> {
    let header = value
        .get("header")
        .cloned()
        .ok_or_else(|| comet_error("missing block header"))?;
    let header = decode_rpc_header(header)?;
    let timestamps = value
        .pointer("/last_commit/signatures")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|signature| required_timestamp(signature.get("timestamp")))
        .collect::<RaikoResult<Vec<_>>>()?;
    let mut raw: RawBlock =
        serde_json::from_value(value).map_err(|_| comet_error("invalid stock RPC block"))?;
    raw.header = Some(header);
    if let Some(last_commit) = &mut raw.last_commit {
        if last_commit.signatures.len() != timestamps.len() {
            return Err(comet_error("last commit timestamp count mismatch"));
        }
        for (signature, timestamp) in last_commit.signatures.iter_mut().zip(timestamps) {
            signature.timestamp = Some(timestamp);
        }
    }
    if raw
        .evidence
        .as_ref()
        .is_some_and(|list| !list.evidence.is_empty())
    {
        return Err(comet_error("Etna block contains forbidden evidence"));
    }
    let original = raw.encode_to_vec();
    let (_, block) = decode_canonical_block(&original).map_err(comet_error)?;
    Ok((original, block))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::{B256, b256};
    use etna_core::comet::{codec::decode_canonical_block, native::CommitSig};
    use sha2::{Digest, Sha256};
    use tendermint::Time;

    fn captured_block() -> Value {
        serde_json::from_str::<Value>(include_str!("testdata/block.json")).unwrap()["block"].clone()
    }

    #[test]
    fn retains_the_captured_canonical_protobuf() {
        let (bytes, block) = decode_rpc_block(captured_block()).unwrap();
        let hash = B256::from(<[u8; 32]>::from(Sha256::digest(&bytes)));
        assert_eq!(
            hash,
            b256!("e1f003dfa9de424418dc2e8d9bbc029166e85a3c606595abbe9bf586004f36f3")
        );
        assert_eq!(block.header.height.value(), 7651);
        assert_eq!(decode_canonical_block(&bytes).unwrap().1, block);
    }

    #[test]
    fn retains_epoch_nil_votes_and_go_zero_absent_slots() {
        let mut value = captured_block();
        value["header"]["time"] = serde_json::json!("1970-01-01T00:00:00Z");
        let signatures = value["last_commit"]["signatures"].as_array_mut().unwrap();
        signatures[0]["block_id_flag"] = 3.into();
        signatures[0]["timestamp"] = "1970-01-01T00:00:00Z".into();
        signatures[1] = serde_json::json!({
            "block_id_flag": 1,
            "validator_address": "",
            "timestamp": "0001-01-01T00:00:00Z",
            "signature": null,
        });
        let (bytes, block) = decode_rpc_block(value).unwrap();
        assert_eq!(block.header.time, Time::unix_epoch());
        let signatures = block.last_commit.unwrap().signatures;
        assert!(matches!(
            signatures[0],
            CommitSig::BlockIdFlagNil { timestamp, .. } if timestamp == Time::unix_epoch()
        ));
        assert_eq!(signatures[1], CommitSig::BlockIdFlagAbsent);
        let raw = decode_canonical_block(&bytes)
            .unwrap()
            .0
            .last_commit
            .unwrap();
        assert_eq!(raw.signatures[0].timestamp.as_ref().unwrap().seconds, 0);
        assert_eq!(
            raw.signatures[1].timestamp.as_ref().unwrap().seconds,
            -62_135_596_800
        );
    }

    #[test]
    fn reads_captured_standalone_commit_with_native_signature_width() {
        let response = serde_json::from_str(include_str!("testdata/commit.json")).unwrap();
        let commit = decode_commit_response(response, 7651).unwrap();
        let decoded = etna_core::comet::codec::decode_canonical_commit(&commit.original).unwrap();
        assert_eq!(decoded.block_id, commit.id);
        assert_eq!(decoded.height.value(), 7651);
        assert!(decoded.signatures.iter().any(|signature| matches!(
            signature,
            CommitSig::BlockIdFlagCommit { signature: Some(signature), .. }
                if signature.as_bytes().len() == 65
        )));
    }

    #[test]
    fn reads_a_first_block_whatever_its_unsigned_last_commit_names() {
        for height in ["1", "7651"] {
            let mut value = captured_block();
            value["header"]["height"] = height.into();
            value["header"]["last_block_id"] =
                json!({"hash": "", "parts": {"total": 0, "hash": ""}});
            value["last_commit"]["height"] = "0".into();
            value["last_commit"]["round"] = 7.into();
            value["last_commit"]["signatures"] = json!([]);
            let (_, block) = decode_rpc_block(value).unwrap();
            assert_eq!(block.last_commit, None, "height {height}");
        }
    }

    #[test]
    fn rejects_missing_vote_timestamp() {
        let mut value = captured_block();
        value["last_commit"]["signatures"][0]
            .as_object_mut()
            .unwrap()
            .remove("timestamp");
        assert!(decode_rpc_block(value).is_err());
    }
}
