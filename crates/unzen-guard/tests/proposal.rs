use raiko2_primitives_shasta::GuestInput;
use raiko2_unzen_guard::{ExecutionProfile, GuardCollectionMode, collect_proposal_guard_receipts};

#[test]
fn production_replay_preserves_public_output_and_block_scores() {
    let input: GuestInput = serde_json::from_slice(include_bytes!(
        "../../../tests/fixtures/shasta_guest_input_taiko_mainnet_proposal_41455_l2_12556056_12556247.json"
    )).unwrap();
    let plain = raiko2_guest_common::prove_shasta_proposal(&input).unwrap();
    let replay = |mode| {
        collect_proposal_guard_receipts(&input, mode, ExecutionProfile::LegacyUnzen).unwrap()
    };
    let disabled = replay(GuardCollectionMode::Disabled);
    let guard = replay(GuardCollectionMode::ReservesOnly);
    assert_eq!(disabled.public_output, plain);
    assert_eq!(guard.public_output, plain);
    assert_eq!(disabled.blocks.len(), 192);
    assert_eq!(guard.blocks.len(), 192);
    assert!(disabled.profiles.is_empty());
    assert_eq!(guard.profiles.len(), 2);
    for (index, (before, after)) in disabled.blocks.iter().zip(&guard.blocks).enumerate() {
        assert_eq!(before.block_index, index);
        assert_eq!(after.block_index, index);
        assert_eq!(after.block_number, 12556056 + index as u64);
        assert_eq!(before.block_number, after.block_number);
        let canonical_raw_unzen = input.witnesses[index].block.header.difficulty.to::<u64>();
        assert_eq!(before.raw_unzen, canonical_raw_unzen);
        assert_eq!(after.raw_unzen, canonical_raw_unzen);
        assert!(before.reserves.is_none() && before.attempted_reserves.is_none());
        assert!(after.reserves.is_some() && after.attempted_reserves.is_some());
    }
    for profile in guard.profiles {
        assert_eq!(profile.blocks.len(), 192);
        let sum: u128 = profile
            .blocks
            .iter()
            .map(|q| u128::from(q.as_ref().unwrap().total_pgu_equivalent))
            .sum();
        assert_eq!(profile.sum_of_block_pgu_equivalent, Some(sum.to_string()));
    }
}

#[test]
fn replay_binds_profile_names_to_distinct_access_list_quotes() {
    let decoder = flate2::read::GzDecoder::new(
        &include_bytes!("fixtures/repeated-access-list-key.json.gz")[..],
    );
    let input: GuestInput = serde_json::from_reader(decoder).unwrap();
    let replay = collect_proposal_guard_receipts(
        &input,
        GuardCollectionMode::ReservesOnly,
        ExecutionProfile::LegacyUnzen,
    )
    .unwrap();
    assert_eq!(replay.blocks.len(), 1);
    let block = &replay.blocks[0];
    assert_eq!(
        block.raw_unzen,
        input.witnesses[0].block.header.difficulty.to::<u64>()
    );
    assert_eq!(block.raw_unzen, 1_874_674);
    let reserves = block.reserves.unwrap();
    assert_eq!(reserves.raw_access_list_storage_keys, 4);
    assert_eq!(reserves.access_list_same_low32_pairs, 6);
    assert_eq!(replay.profiles.len(), 2);
    for (profile, name, total) in [
        (&replay.profiles[0], "linear-key", 11_179_263),
        (&replay.profiles[1], "pair-aware", 7_524_815),
    ] {
        assert_eq!(profile.profile, name);
        assert!(profile.errors_by_block_index.is_empty());
        assert_eq!(profile.blocks.len(), 1);
        assert_eq!(profile.blocks[0].unwrap().total_pgu_equivalent, total);
        assert_eq!(profile.sum_of_block_pgu_equivalent, Some(total.to_string()));
    }
}
