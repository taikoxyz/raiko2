//! Direct L1 context and Inbox openings for the caller's exact Q and anchors.

use std::collections::BTreeMap;

use alloy_primitives::{Address, B256, U256};
use etna_core::{
    fallback::FallbackKeys, l1_header::L1HeaderView, params::config_hash, types::GenerationRecord,
};
use raiko2_guest_common::etna::EtnaAcceptancePolicy;
use raiko2_primitives::{ExecutionWitness, RaikoResult};
use raiko2_protocol_etna::{
    anchor::{ANCHOR_INBOX_SLOTS, COMMITTEE_INBOX_SLOTS, REFERENCE_INBOX_SLOTS},
    consensus::{authenticate_origin, reference_origin, reference_origin_slots},
    input::{L1CommitteeInput, LandStatementInput},
};
use raiko2_provider::etna::EtnaL1Source;
use raiko2_stateless::read_storage_batch_with_witness_resources;

use super::resources::{EtnaRange, ResourceBudget, preflight};

pub(super) struct ReferenceWitness {
    pub(super) header: Vec<u8>,
    pub(super) witness: ExecutionWitness,
    pub(super) genesis_height: u64,
    pub(super) origin: GenerationRecord,
    pub(super) origin_keys: FallbackKeys,
}

pub(super) struct AnchorWitnesses {
    pub(super) covered_headers: Vec<Vec<u8>>,
    pub(super) parent_header: Option<Vec<u8>>,
    pub(super) committee: Vec<L1CommitteeInput<ExecutionWitness>>,
}

pub(super) async fn collect_reference(
    source: &dyn EtnaL1Source,
    statement: &LandStatementInput,
    range: &EtnaRange,
    policy: &EtnaAcceptancePolicy,
    budget: &mut ResourceBudget,
) -> RaikoResult<ReferenceWitness> {
    let header = source.raw_header(range.reference_number).await?;
    budget.charge(header.len(), "reference header")?;
    let view = L1HeaderView::from_raw(&header).map_err(|err| preflight("reference header", err))?;
    if view.number() != range.reference_number || view.hash() != statement.l1_reference_block_hash {
        return Err(preflight("reference header", "Q identity mismatch"));
    }
    let slots: Vec<_> = REFERENCE_INBOX_SLOTS
        .into_iter()
        .map(slot)
        .chain(reference_origin_slots(range.generation))
        .collect();
    let inbox = policy.chain.inbox;
    let (witness, values) = read_inbox(source, &view, inbox, &slots, budget).await?;
    if values[0] != statement.generation || B256::from(values[1]) != statement.config_hash {
        return Err(preflight(
            "reference Inbox",
            "generation or config mismatch at Q",
        ));
    }
    if statement.config_hash
        != config_hash(
            policy.chain.l2_chain_id,
            policy.chain.staking,
            policy.chain.unsettled_limit,
        )
    {
        return Err(preflight(
            "reference Inbox",
            "configured deployment preimage mismatch",
        ));
    }

    let (origin_words, genesis_height) =
        reference_origin(range.generation, &values[REFERENCE_INBOX_SLOTS.len()..])
            .map_err(|err| preflight("reference Inbox start", err))?;
    let origin_height = u64::try_from(origin_words[0])
        .ok()
        .filter(|&height| height <= range.parent)
        .ok_or_else(|| {
            preflight(
                "reference Inbox",
                "caller parent precedes generation origin",
            )
        })?;
    let origin_number = u64::try_from(origin_words[1])
        .ok()
        .filter(|&number| number <= range.reference_number)
        .ok_or_else(|| preflight("reference Inbox", "origin L1 number lies after Q"))?;
    let origin_keys = origin_fallback(
        source,
        inbox,
        &view,
        origin_number,
        B256::from(origin_words[3]),
    )
    .await?;
    let origin = authenticate_origin(origin_words, origin_height, &origin_keys)
        .map_err(|err| preflight("reference Inbox origin", err))?;
    Ok(ReferenceWitness {
        header,
        witness,
        genesis_height,
        origin,
        origin_keys,
    })
}

// The origin record at Q binds the preimage by hash. Try Q first because its state is
// already available, and an unchanged list does not need ancient origin-state access.
async fn origin_fallback(
    source: &dyn EtnaL1Source,
    inbox: Address,
    reference: &L1HeaderView<'_>,
    origin_number: u64,
    expected: B256,
) -> RaikoResult<FallbackKeys> {
    if origin_number == reference.number() {
        return source
            .fallback_keys(inbox, expected, reference.hash(), reference.number())
            .await;
    }
    let reference_error = match source
        .fallback_keys_at_reference(inbox, expected, reference.hash(), reference.number())
        .await
    {
        Ok(Some(keys)) => return Ok(keys),
        Ok(None) => None,
        Err(error) => Some(error),
    };
    let Some(raw) = source.raw_header_if_available(origin_number).await? else {
        // A pruned origin only requires a search at Q if the probe deferred it.
        if let Some(error) = reference_error {
            return Err(error);
        }
        return source
            .fallback_keys(inbox, expected, reference.hash(), reference.number())
            .await;
    };
    let origin_header = L1HeaderView::from_raw(&raw)
        .map_err(|err| preflight("generation origin L1 header", err))?;
    if origin_header.number() != origin_number {
        return Err(preflight("generation origin L1 header", "height mismatch"));
    }
    source
        .fallback_keys(inbox, expected, origin_header.hash(), origin_number)
        .await
}

pub(super) async fn collect_anchors(
    source: &dyn EtnaL1Source,
    inbox: Address,
    range: &EtnaRange,
    reference: &ReferenceWitness,
    covered: &BTreeMap<u64, B256>,
    parent: Option<(u64, B256)>,
    budget: &mut ResourceBudget,
) -> RaikoResult<AnchorWitnesses> {
    let mut targets = covered.clone();
    if let Some((number, root)) = parent {
        add_anchor(&mut targets, number, root)?;
    }
    let mut covered_headers = Vec::with_capacity(covered.len());
    let mut parent_header = None;
    let mut committee = Vec::with_capacity(targets.len());
    let mut fallback = BTreeMap::from([(
        reference.origin.fallback_keys_hash,
        reference.origin_keys.clone(),
    )]);
    for (number, root) in targets {
        if number > range.reference_number {
            return Err(preflight(
                "anchor",
                format_args!("height {number} lies after Q"),
            ));
        }
        let header = if number == range.reference_number {
            reference.header.clone()
        } else {
            source.raw_header(number).await?
        };
        budget.charge(header.len(), "anchor header")?;
        let view =
            L1HeaderView::from_raw(&header).map_err(|err| preflight("anchor header", err))?;
        if view.number() != number || view.state_root() != root {
            return Err(preflight(
                "anchor header",
                format_args!("identity mismatch at {number}"),
            ));
        }
        let ordinary = covered.contains_key(&number);
        let (slots, key_index) = if ordinary {
            (ANCHOR_INBOX_SLOTS.map(slot).to_vec(), 3)
        } else {
            (COMMITTEE_INBOX_SLOTS.map(slot).to_vec(), 0)
        };
        let (witness, words) = read_inbox(source, &view, inbox, &slots, budget).await?;
        let hash = B256::from(words[key_index]);
        let keys = if let Some(keys) = fallback.get(&hash) {
            keys.clone()
        } else {
            let keys = source
                .fallback_keys(inbox, hash, view.hash(), number)
                .await?;
            if keys.hash() != hash {
                return Err(preflight(
                    "anchor fallback keys",
                    format_args!("hash mismatch at {number}"),
                ));
            }
            fallback.insert(hash, keys.clone());
            keys
        };
        committee.push(L1CommitteeInput {
            anchor_number: number,
            witness,
            fallback_keys: keys,
        });

        if parent.is_some_and(|(parent_number, _)| number == parent_number) {
            parent_header = Some(header.clone());
        }
        if ordinary {
            covered_headers.push(header);
        }
    }
    Ok(AnchorWitnesses {
        covered_headers,
        parent_header,
        committee,
    })
}

pub(super) fn add_anchor(
    anchors: &mut BTreeMap<u64, B256>,
    number: u64,
    root: B256,
) -> RaikoResult<()> {
    if anchors
        .insert(number, root)
        .is_some_and(|previous| previous != root)
    {
        return Err(preflight(
            "anchor",
            format_args!("conflicting state roots at {number}"),
        ));
    }
    Ok(())
}

fn slot(slot: u64) -> B256 {
    B256::from(U256::from(slot))
}

async fn read_inbox(
    source: &dyn EtnaL1Source,
    header: &L1HeaderView<'_>,
    inbox: Address,
    slots: &[B256],
    budget: &mut ResourceBudget,
) -> RaikoResult<(ExecutionWitness, Vec<U256>)> {
    let witness = source.account_witness(inbox, slots, header.hash()).await?;
    budget.charge_witness(&witness)?;
    let slots: Vec<_> = slots
        .iter()
        .map(|slot| (inbox, U256::from_be_bytes(slot.0)))
        .collect();
    let words =
        read_storage_batch_with_witness_resources(header.state_root(), &slots, &witness, &[])
            .map_err(|err| preflight("Inbox MPT witness", err))?;
    Ok((witness, words))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_consensus::Header;
    use etna_core::key::ConsensusKey;
    use raiko2_primitives::RaikoError;

    struct ReferenceOnly {
        number: u64,
        hash: B256,
        keys: FallbackKeys,
        rotated: bool,
    }

    #[async_trait::async_trait]
    impl EtnaL1Source for ReferenceOnly {
        async fn raw_header(&self, _: u64) -> RaikoResult<Vec<u8>> {
            panic!("fallback lookup must tolerate an absent origin")
        }

        async fn raw_header_if_available(&self, number: u64) -> RaikoResult<Option<Vec<u8>>> {
            assert!(self.rotated);
            assert!(number < self.number);
            Ok(None)
        }

        async fn account_witness(
            &self,
            _: Address,
            _: &[B256],
            _: B256,
        ) -> RaikoResult<ExecutionWitness> {
            panic!("fallback lookup does not read proofs")
        }

        async fn fallback_keys_at_reference(
            &self,
            inbox: Address,
            expected: B256,
            at_hash: B256,
            at_number: u64,
        ) -> RaikoResult<Option<FallbackKeys>> {
            if self.rotated {
                return Ok(None);
            }
            self.fallback_keys(inbox, expected, at_hash, at_number)
                .await
                .map(Some)
        }

        async fn fallback_keys(
            &self,
            _: Address,
            expected: B256,
            at_hash: B256,
            at_number: u64,
        ) -> RaikoResult<FallbackKeys> {
            assert_eq!(at_number, self.number);
            assert_eq!(at_hash, self.hash);
            assert_eq!(expected, self.keys.hash());
            Ok(self.keys.clone())
        }
    }

    #[tokio::test]
    async fn obtains_origin_fallback_from_q_when_origin_is_pruned_or_is_q() {
        let raw = alloy_rlp::encode(Header {
            number: 1000,
            ..Header::default()
        });
        let q = L1HeaderView::from_raw(&raw).unwrap();
        let key = ConsensusKey::from_slice(&alloy_primitives::hex!(
            "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        ))
        .unwrap();
        let keys = FallbackKeys::new(vec![key]).unwrap();
        for (origin, rotated) in [(100, false), (100, true), (q.number(), true)] {
            let source = ReferenceOnly {
                number: q.number(),
                hash: q.hash(),
                keys: keys.clone(),
                rotated,
            };
            let recovered =
                origin_fallback(&source, Address::repeat_byte(1), &q, origin, keys.hash())
                    .await
                    .unwrap();
            assert_eq!(recovered, keys);
        }
    }

    async fn failed_origin_lookup(
        lookback: Option<u64>,
        header_status: u16,
        expected_pages: usize,
    ) -> RaikoError {
        use httpmock::MockServer;
        use raiko2_provider::etna::EtnaL1Provider;
        use std::time::Duration;

        let raw = alloy_rlp::encode(Header {
            number: 1000,
            ..Header::default()
        });
        let q = L1HeaderView::from_raw(&raw).unwrap();
        let server = MockServer::start_async().await;
        let state = server.mock(|when, then| {
            when.body_contains("eth_call");
            then.status(404);
        });
        let logs = server.mock(|when, then| {
            when.body_contains("eth_getLogs");
            then.json_body(serde_json::json!({"jsonrpc":"2.0","id":1,"result":[]}));
        });
        let header = server.mock(|when, then| {
            when.body_contains("eth_getBlockByNumber");
            then.status(header_status)
                .json_body(serde_json::json!({"jsonrpc":"2.0","id":1,"result":null}));
        });
        let source = EtnaL1Provider::new(
            server.base_url().parse().unwrap(),
            Duration::from_secs(5),
            128 * 1024,
            lookback,
        )
        .unwrap();
        let error = origin_fallback(&source, Address::repeat_byte(1), &q, 100, B256::ZERO)
            .await
            .unwrap_err();
        header.assert();
        logs.assert_hits(expected_pages);
        state.assert();
        error
    }

    #[tokio::test]
    async fn pruned_origin_does_not_repeat_a_completed_reference_search() {
        for lookback in [100, 0] {
            failed_origin_lookup(Some(lookback), 200, usize::from(lookback > 0)).await;
        }
    }

    #[tokio::test]
    async fn transient_origin_header_error_preserves_the_rpc_failure_without_scanning_from_q() {
        for lookback in [None, Some(100)] {
            // Only the explicit window reads logs before probing the origin.
            let error = failed_origin_lookup(lookback, 503, usize::from(lookback.is_some())).await;
            let RaikoError::RpcWithContext { context, message } = error else {
                panic!("expected the origin header RPC error, got {error}");
            };
            assert_eq!(context, "eth_getBlockByNumber");
            assert!(message.contains("503"), "{message}");
        }
    }

    #[tokio::test]
    async fn parent_only_anchor_opens_committee_state_outside_covered_history() {
        use alloy_consensus::TrieAccount;
        use alloy_primitives::{KECCAK256_EMPTY, keccak256};
        use raiko2_primitives::WitnessStateNode;
        use risc0_ethereum_trie::Trie;

        struct Proof {
            raw_header: Vec<u8>,
            witness: ExecutionWitness,
            slots: Vec<B256>,
        }

        struct Anchors {
            inbox: Address,
            proofs: BTreeMap<u64, Proof>,
        }

        #[async_trait::async_trait]
        impl EtnaL1Source for Anchors {
            async fn raw_header(&self, number: u64) -> RaikoResult<Vec<u8>> {
                Ok(self.proofs[&number].raw_header.clone())
            }

            async fn account_witness(
                &self,
                address: Address,
                slots: &[B256],
                at: B256,
            ) -> RaikoResult<ExecutionWitness> {
                assert_eq!(address, self.inbox);
                let proof = self
                    .proofs
                    .values()
                    .find(|proof| keccak256(&proof.raw_header) == at)
                    .unwrap();
                assert_eq!(slots, proof.slots);
                Ok(proof.witness.clone())
            }

            async fn fallback_keys(
                &self,
                _: Address,
                _: B256,
                _: B256,
                _: u64,
            ) -> RaikoResult<FallbackKeys> {
                panic!("the reference already authenticated the matching fallback hash")
            }
        }

        let inbox = Address::repeat_byte(1);
        let key = ConsensusKey::from_slice(&alloy_primitives::hex!(
            "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        ))
        .unwrap();
        let keys = FallbackKeys::new(vec![key]).unwrap();
        let make_proof = |number, slots| {
            let mut storage = Trie::default();
            storage.insert(
                keccak256(slot(255)),
                alloy_rlp::encode(U256::from_be_bytes(keys.hash().0)),
            );
            storage.insert(keccak256(slot(256)), alloy_rlp::encode(U256::from(number)));
            let mut state = Trie::default();
            state.insert(
                keccak256(inbox),
                alloy_rlp::encode(TrieAccount {
                    nonce: 1,
                    balance: U256::ZERO,
                    storage_root: storage.hash_slow(),
                    code_hash: KECCAK256_EMPTY,
                }),
            );
            let root = state.hash_slow();
            let witness = ExecutionWitness {
                state: ExecutionWitness::canonicalize_state_nodes(
                    state
                        .rlp_nodes()
                        .into_iter()
                        .chain(storage.rlp_nodes())
                        .map(WitnessStateNode::from_bytes)
                        .collect(),
                ),
                ..ExecutionWitness::default()
            };
            let raw_header = alloy_rlp::encode(Header {
                number,
                state_root: root,
                ..Header::default()
            });
            (
                root,
                Proof {
                    raw_header,
                    witness,
                    slots,
                },
            )
        };
        let (parent_root, parent_proof) = make_proof(90, vec![slot(255), slot(256)]);
        let (covered_root, covered_proof) =
            make_proof(94, [251, 253, 254, 255, 256, 260].map(slot).to_vec());
        let source = Anchors {
            inbox,
            proofs: BTreeMap::from([(90, parent_proof), (94, covered_proof)]),
        };
        let reference = ReferenceWitness {
            header: alloy_rlp::encode(Header {
                number: 100,
                ..Header::default()
            }),
            witness: ExecutionWitness::default(),
            genesis_height: 0,
            origin: GenerationRecord {
                start_height: 0,
                l1_number: 1,
                l1_timestamp: 1,
                fallback_keys_hash: keys.hash(),
                max_anchor_age: 1152,
            },
            origin_keys: keys,
        };
        let range = EtnaRange {
            parent: 12,
            last: 13,
            generation: 0,
            reference_number: 100,
        };
        let mut budget = ResourceBudget::new(32 * 1024);
        let anchors = collect_anchors(
            &source,
            inbox,
            &range,
            &reference,
            &BTreeMap::from([(94, covered_root)]),
            Some((90, parent_root)),
            &mut budget,
        )
        .await
        .unwrap();

        assert_eq!(
            anchors.parent_header.as_ref(),
            Some(&source.proofs[&90].raw_header)
        );
        assert_eq!(
            anchors.covered_headers,
            [source.proofs[&94].raw_header.clone()]
        );
        let numbers: Vec<_> = anchors
            .committee
            .iter()
            .map(|resource| resource.anchor_number)
            .collect();
        assert_eq!(numbers, [90, 94]);
    }
}
