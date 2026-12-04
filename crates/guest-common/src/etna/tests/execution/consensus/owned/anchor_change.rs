//! Governance changes at H+1 cannot retroactively select H's H+2 committee.
use super::*;
use etna_core::{
    comet::verify::verify_native_commit, extra_data::ExtraData, l1_header::L1HeaderView,
};
use raiko2_protocol_etna::coverage::{CommitVerificationError, CoverageError};
use raiko2_stateless::read_storage_batch_with_witness_resources;

struct AnchorChangeFixture {
    range: Fixture,
    later_state: ExecutionWitness,
}

impl AnchorChangeFixture {
    fn new() -> Self {
        let mut fixture = Fixture::new(3, Candidate::Valid, U256::ONE, false);
        let later = Fixture::new(1, Candidate::Valid, U256::from(101), false);
        let (staking_code, staking_storage) = initial_staking_state(&fixture);
        let later_root = L1HeaderView::from_raw(&later.execution.authenticated.range.l1_headers[0])
            .unwrap()
            .state_root();
        let (_, inbox_proof) = crate::etna::anchor_witness_parts(
            later.execution.authenticated.range.blocks[0]
                .anchor_witness
                .as_ref()
                .unwrap(),
        )
        .unwrap();
        let mut range = fixture.execution.authenticated.range;
        let parent_hash = keccak256(&range.l1_headers[0]);
        range
            .l1_headers
            .push(raw_l1_header(19, parent_hash, later_root));
        bind_parent_beacon(&mut range.l1_headers);
        for block in range.blocks.iter_mut().skip(1) {
            let mut extra = block.execution.extra_data.to_vec();
            extra[7..13].copy_from_slice(&19u64.to_be_bytes()[2..]);
            block.execution.extra_data = extra.into();
            block.execution.parent_beacon_block_root = Some(later_root);
        }
        range.blocks[1].anchor_witness = Some(list(&[
            &alloy_rlp::encode(range.l1_headers[1].as_slice()),
            inbox_proof,
        ]));
        fixture.execution =
            ExecutingRange::from_range(range, false, Some(staking_code), &staking_storage);
        // The expected schedule is independent of the production anchor lookup:
        // H1's snapshot total 100 satisfies anchor 18's minimum 1, whereas H2's same
        // candidate cannot satisfy anchor 19's minimum 101. Both initial sets are fallback.
        let fallback = Validators::from_members(&fixture.fallback.validator_set()).unwrap();
        let candidate = Validators::from_members(&[(consensus_key(4), 5)]).unwrap();
        fixture.sets = vec![fallback.clone(), fallback.clone(), candidate, fallback];
        fixture.seal_consensus(false);
        Self {
            range: fixture,
            later_state: later.l1,
        }
    }

    fn input(
        &self,
    ) -> (
        ConsensusRangeInput<ExecutionWitness>,
        InputDataSource,
        RangeProjectionContext,
    ) {
        let (mut input, source, context) = owned(&self.range, 0);
        // Repair only this two-anchor input; the ordinary single-anchor helper stays unchanged.
        input.consensus.reference_state = self.later_state.clone();
        input.consensus.anchors.push(L1CommitteeInput {
            anchor_number: 19,
            witness: self.later_state.clone(),
            fallback_keys: self.range.fallback.clone(),
        });
        (input, source, context)
    }

    fn verify(&self) -> anyhow::Result<B256> {
        let (input, source, context) = self.input();
        verify_owned(&self.range, 0, &input, &source, &context, &parameters())
    }
}

fn initial_staking_state(fixture: &Fixture) -> (alloy_primitives::Bytes, Vec<(U256, U256)>) {
    let witness = &fixture.execution.witnesses[0];
    let mut slots = record_slots(0).to_vec();
    slots.extend((1..=4).map(|seed| key_to_seat_slot(consensus_key(seed).address())));
    let requests = slots
        .iter()
        .map(|slot| (STAKING, U256::from_be_bytes(slot.0)))
        .collect::<Vec<_>>();
    let values = read_storage_batch_with_witness_resources(
        fixture.execution.authenticated.range.parent.state_root,
        &requests,
        witness,
        &[],
    )
    .unwrap();
    let storage = slots
        .into_iter()
        .map(|slot| U256::from_be_bytes(slot.0))
        .zip(values)
        .collect();
    (witness.codes.last().unwrap().clone(), storage)
}

fn assert_all_supplied_commits_are_genuine(fixture: &Fixture) {
    let range = &fixture.execution.authenticated.range;
    for (index, commit) in fixture.all_commits.iter().enumerate() {
        let (raw, _) =
            etna_core::comet::codec::decode_canonical_block(&fixture.originals[index]).unwrap();
        assert_eq!(commit.block_id.part_set_header, block_parts(&raw).unwrap());
        verify_native_commit(
            commit,
            &range.blocks[index].comet.header,
            &fixture.sets[index],
            range.blocks[index].comet.header.chain_id.as_str(),
        )
        .unwrap();
    }
}

#[test]
fn owned_consensus_uses_h_anchor_when_h_plus_one_changes_authenticated_governance() {
    let fixture = AnchorChangeFixture::new();
    let (input, source, context) = fixture.input();
    assert_eq!(input.range.l1_history.anchors.len(), 2);
    for (index, expected) in [1u64, 101].into_iter().enumerate() {
        let header =
            L1HeaderView::from_raw(&input.range.l1_history.anchors[index].raw_header).unwrap();
        assert_eq!(header.number(), 18 + u64::try_from(index).unwrap());
        let values = read_storage_batch_with_witness_resources(
            header.state_root(),
            &[(input.range.statement.inbox, U256::from(279))],
            &input.consensus.anchors[index].witness,
            &[],
        )
        .unwrap();
        assert_eq!(values, vec![U256::from(expected)]);
    }
    let range = &fixture.range.execution.authenticated.range;
    assert_eq!(
        ExtraData::decode(range.blocks[0].execution.extra_data.as_ref())
            .unwrap()
            .anchor,
        18
    );
    assert_eq!(
        ExtraData::decode(range.blocks[1].execution.extra_data.as_ref())
            .unwrap()
            .anchor,
        19
    );
    for (index, expected_height) in [1u64, 2].into_iter().enumerate() {
        let snapshot = read_storage_batch_with_witness_resources(
            range.blocks[index].execution.state_root,
            &[
                (STAKING, U256::from_be_bytes(snapshot_height_slot().0)),
                (STAKING, U256::from_be_bytes(snapshot_total_stake_slot().0)),
            ],
            &fixture.range.execution.witnesses[index + 1],
            &[],
        )
        .unwrap();
        assert_eq!(snapshot, vec![U256::from(expected_height), U256::from(100)]);
    }
    assert_ne!(fixture.range.sets[1].hash(), fixture.range.sets[2].hash());
    assert_eq!(fixture.range.sets[1].hash(), fixture.range.sets[3].hash());
    assert_all_supplied_commits_are_genuine(&fixture.range);
    let required = input
        .consensus
        .required_commits
        .iter()
        .map(|raw| {
            etna_core::comet::codec::decode_canonical_commit(raw)
                .unwrap()
                .height
                .value()
        })
        .collect::<Vec<_>>();
    assert_eq!(required, vec![2, 3]);
    let digest = verify_owned(&fixture.range, 0, &input, &source, &context, &parameters()).unwrap();
    assert_eq!(
        digest,
        input.range.statement.as_statement().try_digest().unwrap()
    );
}

#[test]
fn owned_consensus_rejects_genuine_qcs_using_the_h_plus_one_anchor_decision() {
    let mut fixture = AnchorChangeFixture::new();
    fixture.verify().unwrap();
    let fallback = Validators::from_members(&fixture.range.fallback.validator_set()).unwrap();
    fixture.range.sets = vec![fallback; 4];
    fixture.range.seal_consensus(false);
    assert_all_supplied_commits_are_genuine(&fixture.range);
    let error = fixture.verify().unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<CommitVerificationError>(),
            Some(CommitVerificationError::Schedule(CoverageError::NextHash {
                height: 2
            }))
        ),
        "{error:#}"
    );
}

#[test]
fn owned_consensus_two_anchor_proofs_cannot_be_substituted_or_omitted() {
    let fixture = AnchorChangeFixture::new();
    fixture.verify().unwrap();
    for omitted in [false, true] {
        let (mut input, source, context) = fixture.input();
        if omitted {
            input.consensus.anchors.pop();
        } else {
            input.consensus.anchors[0].witness = fixture.later_state.clone();
        }
        assert!(verify_owned(&fixture.range, 0, &input, &source, &context, &parameters()).is_err());
    }
}
