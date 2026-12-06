//! Host-only witness production for Etna's existing L1-history verifier.
//!
//! Q and covered raw anchor headers come from the caller's exact conditional range. The
//! trusted operator selects the beacon endpoint and resource budgets. This producer supports
//! the compiled internal Fulu deployment's recent 8192-slot ring; historical-summary witness
//! production is deliberately unsupported. A direct-Q opening needs no beacon requests.
mod schema;
mod ssz;

use std::{collections::BTreeMap, time::Duration};

use alloy::rlp::{Decodable, PayloadView};
use alloy_primitives::{B256, U256};
use etna_core::l1_header::L1HeaderView;
use raiko2_primitives::{RaikoError, RaikoResult};
use raiko2_protocol_etna::{
    input::{AnchorHeaderInput, AnchoredL1Blocks, BeaconHistoryInput},
    l1_history::{BeaconHeader, L1HistoryLimits, SszProofNode, verify_l1_history},
};
use serde_json::Value;
use url::Url;

use ssz::{branch, field_roots, merkleize, pair, root, scalar, uint64};

type Result<T> = RaikoResult<T>;
const CHAIN_ID: u64 = 32_382;
const GENESIS_TIME: u64 = 1_796_089_284;
const GENESIS_VALIDATORS_ROOT: &str =
    "0x83431ec7fcf92cfc44947fc0418e831c25e1d0806590231c439830db7ad54fda";
const FORK_VERSION: &str = "0x20000095";
const WINDOW: u64 = 8192;

/// Exact statement reference and sorted covered anchors, with authenticated operator limits.
#[derive(Clone, Debug)]
pub struct EtnaHistoryRequest {
    pub l1_chain_id: u64,
    pub reference_number: u64,
    pub reference_hash: B256,
    pub reference_header: Vec<u8>,
    pub anchor_headers: Vec<Vec<u8>>,
    pub limits: L1HistoryLimits,
}

/// Injectable acquisition seam. Production composition uses the bounded beacon provider.
#[async_trait::async_trait]
#[expect(
    clippy::double_must_use,
    reason = "async-trait adds must_use to boxed futures"
)]
pub trait EtnaHistorySource: Send + Sync {
    async fn anchored_blocks(&self, request: &EtnaHistoryRequest) -> RaikoResult<AnchoredL1Blocks>;
}

/// Read-only HTTP producer configured by the trusted operator, never by a proving job.
#[derive(Clone)]
pub struct BeaconHistoryProvider {
    endpoint: Url,
    client: reqwest::Client,
    max_response_bytes: usize,
}

impl BeaconHistoryProvider {
    /// Configures a read-only beacon source using trusted operator settings.
    ///
    /// # Errors
    /// Rejects unsupported endpoint syntax, zero resource limits, or an HTTP client
    /// initialization failure.
    pub fn new(
        mut endpoint: Url,
        timeout: Duration,
        max_response_bytes: usize,
    ) -> RaikoResult<Self> {
        if !matches!(endpoint.scheme(), "http" | "https")
            || endpoint.host_str().is_none()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || timeout.is_zero()
            || max_response_bytes == 0
        {
            return Err(fail(
                "invalid trusted beacon endpoint, timeout or byte limit",
            ));
        }
        if !endpoint.path().ends_with('/') {
            endpoint.set_path(&format!("{}/", endpoint.path()));
        }
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| fail(format!("beacon HTTP client: {}", error.without_url())))?;
        Ok(Self {
            endpoint,
            client,
            max_response_bytes,
        })
    }

    /// Enforce the decoded HTTP body bound before allocating a JSON representation. The
    /// response's Content-Length is only an early rejection; streamed bytes are authoritative.
    async fn get(&self, path: &str) -> Result<Value> {
        let url = self
            .endpoint
            .join(path.trim_start_matches('/'))
            .map_err(|_| fail("invalid internal beacon resource path"))?;
        let mut response = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| fail(format!("beacon GET {path}: {}", error.without_url())))?;
        if !response.status().is_success() {
            return Err(fail(format!(
                "beacon GET {path}: HTTP {}",
                response.status()
            )));
        }
        if response
            .content_length()
            .is_some_and(|length| length > self.max_response_bytes as u64)
        {
            return Err(fail("beacon response exceeds byte limit"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| fail(format!("beacon body {path}: {}", error.without_url())))?
        {
            if chunk.len() > self.max_response_bytes.saturating_sub(bytes.len()) {
                return Err(fail("beacon response exceeds byte limit"));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|error| fail(format!("beacon JSON {path}: {error}")))
    }

    async fn reference_state(&self, reference: &BeaconHeader) -> Result<ReferenceState> {
        let state_reply = self
            .get(&format!(
                "/eth/v2/debug/beacon/states/{:#x}",
                reference.state_root
            ))
            .await?;
        require_fulu(&state_reply)?;
        let state = &state_reply["data"];
        require(
            uint64(&state["slot"])? == reference.slot,
            "reference state slot mismatch",
        )?;
        require(
            uint64(&state["genesis_time"])? == GENESIS_TIME
                && root(&state["genesis_validators_root"])? == compiled_genesis_root()?,
            "reference state genesis mismatch",
        )?;
        require(
            state["fork"]["current_version"].as_str() == Some(FORK_VERSION)
                && uint64(&state["fork"]["epoch"])? == 0,
            "unsupported reference state fork",
        )?;
        let state_roots = field_roots(&schema::BEACON_STATE, state)?;
        require(
            merkleize(&state_roots, state_roots.len() as u64)? == reference.state_root,
            "full reference BeaconState SSZ root mismatch",
        )?;
        let block_roots = state["block_roots"]
            .as_array()
            .ok_or_else(|| fail("block_roots is not an array"))?
            .iter()
            .map(root)
            .collect::<Result<Vec<_>>>()?;
        require(
            block_roots.len() as u64 == WINDOW,
            "recent block_roots vector length mismatch",
        )?;

        Ok(ReferenceState {
            fields: state_roots,
            fork_fields: field_roots(&schema::FORK, &state["fork"])?,
            block_roots,
        })
    }

    async fn target_block(
        &self,
        anchor: L1HeaderView<'_>,
        slot: u64,
        expected_root: B256,
    ) -> Result<(BeaconHeader, Vec<B256>)> {
        let reply = self
            .get(&format!("/eth/v2/beacon/blocks/{expected_root:#x}"))
            .await?;
        require_fulu(&reply)?;
        let block = &reply["data"]["message"];
        require(
            uint64(&block["slot"])? == slot,
            "recent ring entry is not the requested produced target slot",
        )?;
        let body = &block["body"];
        let body_roots = field_roots(&schema::BEACON_BLOCK_BODY, body)?;
        let body_root = merkleize(&body_roots, body_roots.len() as u64)?;
        let target = BeaconHeader {
            slot,
            proposer_index: uint64(&block["proposer_index"])?,
            parent_root: root(&block["parent_root"])?,
            state_root: root(&block["state_root"])?,
            body_root,
        };
        require(
            ssz::hash_json(&schema::BEACON_BLOCK, block)? == expected_root
                && header_root(&target)? == expected_root,
            "full target beacon block/header SSZ root mismatch",
        )?;
        let payload = &body["execution_payload"];
        require(
            uint64(&payload["block_number"])? == anchor.number()
                && root(&payload["block_hash"])? == anchor.hash()
                && uint64(&payload["timestamp"])? == anchor.timestamp(),
            "target execution payload/header identity mismatch",
        )?;
        require(
            root(&payload["parent_hash"])? == anchor.parent_hash()
                && root(&payload["state_root"])? == anchor.state_root(),
            "target execution payload/header roots mismatch",
        )?;
        let payload_roots = field_roots(&schema::EXECUTION_PAYLOAD, payload)?;
        let mut siblings = branch(&payload_roots, 12, payload_roots.len() as u64)?;
        siblings.extend(branch(&body_roots, 9, body_roots.len() as u64)?);
        Ok((target, siblings))
    }

    async fn recent(
        &self,
        request: &EtnaHistoryRequest,
        q: L1HeaderView<'_>,
        anchors: &[L1HeaderView<'_>],
    ) -> Result<AnchoredL1Blocks> {
        require(
            request.l1_chain_id == CHAIN_ID,
            "unsupported beacon producer chain profile",
        )?;
        let genesis = self.get("/eth/v1/beacon/genesis").await?;
        let spec = self.get("/eth/v1/config/spec").await?;
        validate_profile(&genesis["data"], &spec["data"])?;

        let parent_root = parent_beacon_root(q.raw())?;
        let reference_reply = self
            .get(&format!("/eth/v1/beacon/headers/{parent_root:#x}"))
            .await?;
        let reference = beacon_header(&reference_reply["data"]["header"]["message"])?;
        require(
            root(&reference_reply["data"]["root"])? == parent_root
                && header_root(&reference)? == parent_root,
            "Q parent beacon header/root mismatch",
        )?;
        require(
            reference.slot < slot_at(q.timestamp())?,
            "Q slot does not follow its parent beacon",
        )?;

        // Reject old or future targets before downloading a full state or target body.
        for anchor in anchors.iter().filter(|anchor| anchor.number() < q.number()) {
            let slot = slot_at(anchor.timestamp())?;
            let age = reference
                .slot
                .checked_sub(slot)
                .ok_or_else(|| fail("anchor slot exceeds reference beacon slot"))?;
            require(
                age <= WINDOW,
                "anchor is outside supported recent beacon history window",
            )?;
        }
        let state = self.reference_state(&reference).await?;
        let state_roots = &state.fields;
        let vector = &state.block_roots;
        let mut proof = SharedProof::new(reference.state_root);
        proof.add(
            66,
            scalar(reference.slot),
            &branch(state_roots, 2, state_roots.len() as u64)?,
        )?;
        let fork_roots = &state.fork_fields;
        let mut fork_branch = branch(fork_roots, 1, fork_roots.len() as u64)?;
        fork_branch.extend(branch(state_roots, 3, state_roots.len() as u64)?);
        proof.add(269, fork_roots[1], &fork_branch)?;

        let mut input = AnchoredL1Blocks {
            reference_header: request.reference_header.clone(),
            anchors: Vec::with_capacity(anchors.len()),
            beacon: None,
        };
        for anchor in anchors {
            if anchor.number() == q.number() {
                input.anchors.push(direct(anchor.raw()));
                continue;
            }
            let slot = slot_at(anchor.timestamp())?;
            let age = reference
                .slot
                .checked_sub(slot)
                .ok_or_else(|| fail("anchor slot exceeds reference"))?;
            let expected_root = if age == 0 {
                parent_root
            } else {
                vector[(slot % WINDOW) as usize]
            };
            let (target, siblings) = self.target_block(*anchor, slot, expected_root).await?;
            if age == 0 {
                require(
                    target == reference,
                    "same-slot target differs from reference beacon header",
                )?;
            } else {
                let index = 69 * WINDOW + slot % WINDOW;
                let mut siblings = branch(vector, (slot % WINDOW) as usize, WINDOW)?;
                siblings.extend(branch(state_roots, 5, state_roots.len() as u64)?);
                proof.add(index, expected_root, &siblings)?;
            }
            input.anchors.push(AnchorHeaderInput {
                raw_header: anchor.raw().to_vec(),
                beacon_header: Some(target),
                payload_siblings: siblings,
            });
        }
        input.beacon = Some(BeaconHistoryInput {
            reference,
            state_helpers: proof.finish()?,
            summary_length: None,
            legacy_length: None,
            periods: Vec::new(),
        });
        verify(request, &input)?;
        Ok(input)
    }
}

#[async_trait::async_trait]
impl EtnaHistorySource for BeaconHistoryProvider {
    async fn anchored_blocks(&self, request: &EtnaHistoryRequest) -> RaikoResult<AnchoredL1Blocks> {
        require(
            !request.anchor_headers.is_empty()
                && request.anchor_headers.len() < request.limits.max_headers,
            "invalid anchor count or header budget",
        )?;
        let q = L1HeaderView::from_raw(&request.reference_header)
            .map_err(|error| fail(format!("raw Q header: {error}")))?;
        require(
            q.number() == request.reference_number && q.hash() == request.reference_hash,
            "requested Q number/hash differs from its raw header",
        )?;
        let mut previous = None;
        let anchors = request
            .anchor_headers
            .iter()
            .map(|raw| {
                let header = L1HeaderView::from_raw(raw)
                    .map_err(|error| fail(format!("raw anchor header: {error}")))?;
                require(
                    previous.is_none_or(|number| number < header.number())
                        && header.number() <= q.number(),
                    "anchors must be strictly sorted distinct heights at or below Q",
                )?;
                previous = Some(header.number());
                if header.number() == q.number() {
                    require(header.raw() == q.raw(), "direct-Q raw header mismatch")?;
                }
                Ok(header)
            })
            .collect::<Result<Vec<_>>>()?;
        if anchors[0].number() == q.number() {
            let input = AnchoredL1Blocks {
                reference_header: request.reference_header.clone(),
                anchors: vec![direct(q.raw())],
                beacon: None,
            };
            verify(request, &input)?;
            return Ok(input);
        }
        let payload_nodes = anchors
            .iter()
            .filter(|anchor| anchor.number() < q.number())
            .count()
            .checked_mul(9)
            .ok_or_else(|| fail("payload proof node count overflow"))?;
        require(
            payload_nodes <= request.limits.max_proof_nodes,
            "payload proof node budget exceeded",
        )?;
        self.recent(request, q, &anchors).await
    }
}

fn fail(message: impl Into<String>) -> RaikoError {
    RaikoError::Preflight(format!("Etna beacon history: {}", message.into()))
}

fn require(condition: bool, message: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(fail(message))
    }
}

fn direct(raw: &[u8]) -> AnchorHeaderInput {
    AnchorHeaderInput {
        raw_header: raw.to_vec(),
        beacon_header: None,
        payload_siblings: Vec::new(),
    }
}

/// The native verifier is the authority even when the host's full-root recomputation passed.
fn verify(request: &EtnaHistoryRequest, input: &AnchoredL1Blocks) -> Result<()> {
    input
        .with_proof(request.limits, |proof| {
            verify_l1_history(
                U256::from(request.l1_chain_id),
                request.reference_number,
                request.reference_hash,
                &proof,
            )
            .map(|_| ())
        })
        .map_err(|error| fail(format!("native witness budgets: {error}")))?
        .map_err(|error| fail(format!("native L1 history verification: {error}")))
}

fn slot_at(timestamp: u64) -> Result<u64> {
    let elapsed = timestamp
        .checked_sub(GENESIS_TIME)
        .ok_or_else(|| fail("execution timestamp predates compiled genesis"))?;
    require(
        elapsed.is_multiple_of(12),
        "execution timestamp is not aligned with compiled beacon slots",
    )?;
    Ok(elapsed / 12)
}

fn compiled_genesis_root() -> Result<B256> {
    root(&Value::String(GENESIS_VALIDATORS_ROOT.into()))
}

fn require_fulu(reply: &Value) -> Result<()> {
    require(
        reply["version"].as_str() == Some("fulu"),
        "unsupported or missing beacon response fork version",
    )
}

fn validate_profile(genesis: &Value, spec: &Value) -> Result<()> {
    require(
        uint64(&genesis["genesis_time"])? == GENESIS_TIME
            && root(&genesis["genesis_validators_root"])? == compiled_genesis_root()?
            && genesis["genesis_fork_version"].as_str() == Some("0x20000089"),
        "beacon deployment genesis/profile mismatch",
    )?;
    require(
        spec["PRESET_BASE"].as_str() == Some("interop"),
        "unsupported beacon preset",
    )?;
    for (key, expected) in [
        ("SECONDS_PER_SLOT", 12),
        ("SLOTS_PER_EPOCH", 32),
        ("SLOTS_PER_HISTORICAL_ROOT", WINDOW),
    ] {
        require(
            uint64(&spec[key])? == expected,
            "beacon timing/history profile mismatch",
        )?;
    }
    for (index, fork) in ["ALTAIR", "BELLATRIX", "CAPELLA", "DENEB", "ELECTRA", "FULU"]
        .iter()
        .enumerate()
    {
        require(
            uint64(&spec[format!("{fork}_FORK_EPOCH")])? == 0
                && spec[format!("{fork}_FORK_VERSION")].as_str()
                    == Some(format!("0x2000009{index}").as_str()),
            "unsupported beacon fork schedule",
        )?;
    }
    require(
        uint64(&spec["GLOAS_FORK_EPOCH"])? == u64::MAX
            && spec["GLOAS_FORK_VERSION"].as_str() == Some("0x20000096"),
        "unsupported future beacon fork schedule",
    )
}

fn parent_beacon_root(mut raw: &[u8]) -> Result<B256> {
    let fields = match alloy::rlp::Header::decode_raw(&mut raw)
        .map_err(|error| fail(format!("Q header framing: {error}")))?
    {
        PayloadView::List(fields) => fields,
        PayloadView::String(_) => return Err(fail("Q header is not an RLP list")),
    };
    let mut item = *fields
        .get(19)
        .ok_or_else(|| fail("Q header lacks parentBeaconBlockRoot"))?;
    B256::decode(&mut item).map_err(|error| fail(format!("Q parentBeaconBlockRoot: {error}")))
}

fn beacon_header(value: &Value) -> Result<BeaconHeader> {
    // Full schema matching rejects additions and omissions before interpreting required fields.
    field_roots(&schema::BEACON_BLOCK_HEADER, value)?;
    Ok(BeaconHeader {
        slot: uint64(&value["slot"])?,
        proposer_index: uint64(&value["proposer_index"])?,
        parent_root: root(&value["parent_root"])?,
        state_root: root(&value["state_root"])?,
        body_root: root(&value["body_root"])?,
    })
}

fn header_root(header: &BeaconHeader) -> Result<B256> {
    merkleize(
        &[
            scalar(header.slot),
            scalar(header.proposer_index),
            header.parent_root,
            header.state_root,
            header.body_root,
        ],
        5,
    )
}

/// Material retained after the complete authenticated reference state has been hashed.
struct ReferenceState {
    fields: Vec<B256>,
    fork_fields: Vec<B256>,
    block_roots: Vec<B256>,
}

/// Collect consistent paths, then emit only the canonical minimal ascending helper set.
struct SharedProof {
    expected_root: B256,
    leaves: BTreeMap<u64, B256>,
    nodes: BTreeMap<u64, B256>,
}

impl SharedProof {
    const fn new(expected_root: B256) -> Self {
        Self {
            expected_root,
            leaves: BTreeMap::new(),
            nodes: BTreeMap::new(),
        }
    }

    fn node(&mut self, index: u64, root: B256) -> Result<()> {
        if let Some(previous) = self.nodes.insert(index, root) {
            require(previous == root, "inconsistent shared SSZ source node")?;
        }
        Ok(())
    }

    fn add(&mut self, mut index: u64, mut leaf: B256, siblings: &[B256]) -> Result<()> {
        require(
            index > 1 && siblings.len() == index.ilog2() as usize,
            "generated SSZ path depth mismatch",
        )?;
        require(
            self.leaves.insert(index, leaf).is_none(),
            "duplicate/colliding beacon state opening",
        )?;
        for sibling in siblings {
            self.node(index, leaf)?;
            self.node(index ^ 1, *sibling)?;
            leaf = if index.is_multiple_of(2) {
                pair(leaf, *sibling)
            } else {
                pair(*sibling, leaf)
            };
            index >>= 1;
            self.node(index, leaf)?;
        }
        require(
            leaf == self.expected_root,
            "generated SSZ path does not open reference state",
        )
    }

    fn finish(self) -> Result<Vec<SszProofNode>> {
        let mut work = self.leaves;
        let mut helpers = BTreeMap::new();
        while let Some((index, node)) = work.pop_last() {
            if index == 1 {
                require(
                    work.is_empty() && node == self.expected_root,
                    "generated shared state proof root mismatch",
                )?;
                return Ok(helpers
                    .into_iter()
                    .map(|(index, root)| SszProofNode { index, root })
                    .collect());
            }
            let sibling = if let Some(sibling) = work.remove(&(index ^ 1)) {
                sibling
            } else {
                let sibling = *self
                    .nodes
                    .get(&(index ^ 1))
                    .ok_or_else(|| fail("missing shared SSZ source sibling"))?;
                helpers.insert(index ^ 1, sibling);
                sibling
            };
            let root = if index.is_multiple_of(2) {
                pair(node, sibling)
            } else {
                pair(sibling, node)
            };
            require(
                work.insert(index >> 1, root).is_none(),
                "overlapping shared SSZ openings",
            )?;
        }
        Err(fail("empty shared SSZ proof"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_helpers_are_minimal_sorted_and_paths_must_agree() {
        let leaves: Vec<_> = (0..8).map(scalar).collect();
        let root = merkleize(&leaves, 8).unwrap();
        let mut proof = SharedProof::new(root);
        proof
            .add(9, leaves[1], &branch(&leaves, 1, 8).unwrap())
            .unwrap();
        proof
            .add(10, leaves[2], &branch(&leaves, 2, 8).unwrap())
            .unwrap();
        let helpers = proof.finish().unwrap();
        assert_eq!(
            helpers.iter().map(|node| node.index).collect::<Vec<_>>(),
            vec![3, 8, 11]
        );
        assert_eq!(helpers[0].root, merkleize(&leaves[4..], 4).unwrap());
        assert_eq!(helpers[1].root, leaves[0]);
        assert_eq!(helpers[2].root, leaves[3]);
        let mut duplicate = SharedProof::new(root);
        let siblings = branch(&leaves, 1, 8).unwrap();
        duplicate.add(9, leaves[1], &siblings).unwrap();
        assert!(duplicate.add(9, leaves[1], &siblings).is_err());
        assert!(
            SharedProof::new(root)
                .add(9, leaves[1], &siblings[..2])
                .is_err()
        );
        assert!(
            SharedProof::new(root)
                .add(9, B256::ZERO, &siblings)
                .is_err()
        );
    }

    #[test]
    fn trusted_endpoint_and_slot_profile_are_explicit() {
        for endpoint in [
            "file:///beacon",
            "https://beacon.test/?schema=fulu",
            "https://beacon.test/#state",
            "https://sample_user:password@beacon.test/",
        ] {
            assert!(
                BeaconHistoryProvider::new(endpoint.parse().unwrap(), Duration::from_secs(1), 1024)
                    .is_err()
            );
        }
        assert!(
            BeaconHistoryProvider::new(
                "https://beacon.test/".parse().unwrap(),
                Duration::ZERO,
                1024
            )
            .is_err()
        );
        assert!(
            BeaconHistoryProvider::new(
                "https://beacon.test/".parse().unwrap(),
                Duration::from_secs(1),
                0
            )
            .is_err()
        );
        assert_eq!(slot_at(GENESIS_TIME).unwrap(), 0);
        assert_eq!(slot_at(GENESIS_TIME + 12 * 8192).unwrap(), 8192);
        assert!(slot_at(GENESIS_TIME - 1).is_err());
        assert!(slot_at(GENESIS_TIME + 1).is_err());
    }
}
