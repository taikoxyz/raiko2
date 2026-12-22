//! Independent controls for the actual certificate carried by each successor.
use super::*;

#[test]
fn independent_incoming_parent_qc_crypto_is_required_for_suffix_singleton() {
    let mut fixture = Fixture::new(2, Candidate::Valid, U256::from(1), false);
    fixture.verify_from(1).unwrap();
    let last = fixture.execution.authenticated.range.blocks[1]
        .comet
        .last_commit
        .as_mut()
        .unwrap();
    let CommitSig::BlockIdFlagCommit { signature, .. } = &mut last.signatures[0] else {
        panic!("fixture must carry a genuine signed parent vote")
    };
    *signature = Some(vec![0; 65].try_into().unwrap());
    independent_reseal_terminal(&mut fixture);
    let error = fixture.verify_from(1).unwrap_err();
    assert!(
        format!("{error:#}").contains("signature"),
        "incoming parent QC must fail cryptography, not outer identity: {error:#}"
    );
}

#[test]
fn independent_embedded_qc_signed_in_another_domain_is_rejected() {
    let mut fixture = Fixture::new(2, Candidate::Valid, U256::from(1), false);
    let range = &fixture.execution.authenticated.range;
    let predecessor = &range.blocks[0].comet.header;
    let id = range.blocks[1].comet.last_commit.as_ref().unwrap().block_id;
    let mut other_domain = predecessor.clone();
    other_domain.chain_id = "different-vote-domain".parse().unwrap();
    let wrong = signed_commit(&other_domain, id, &fixture.sets[0]);
    // Keep the real predecessor BlockID and change only the vote signing domain.
    // A differently chained header would also change its hash; check the actual
    // canonical vote signatures directly to avoid introducing that extra delta.
    for (index, (signature, validator)) in wrong
        .signatures
        .iter()
        .zip(fixture.sets[0].validators())
        .enumerate()
    {
        let CommitSig::BlockIdFlagCommit {
            timestamp,
            signature,
            ..
        } = signature
        else {
            panic!("fixture requires signed Commit votes")
        };
        let vote = Vote {
            vote_type: Type::Precommit,
            height: wrong.height,
            round: wrong.round,
            block_id: Some(wrong.block_id),
            timestamp: Some(*timestamp),
            validator_address: validator.address,
            validator_index: u32::try_from(index).unwrap().try_into().unwrap(),
            signature: None,
            extension: vec![],
            extension_signature: None,
        };
        let bytes = Protobuf::<RawVote>::encode_length_delimited_vec(CanonicalVote::new(
            vote,
            other_domain.chain_id.clone(),
        ));
        assert!(validator
            .pub_key
            .verify_signature(&bytes, signature.as_ref().unwrap().as_bytes(),));
    }
    fixture.execution.authenticated.range.blocks[1]
        .comet
        .last_commit = Some(wrong);
    independent_reseal_terminal(&mut fixture);
    let error = fixture.verify().unwrap_err();
    assert!(
        format!("{error:#}").contains("signature"),
        "valid signatures for another domain cannot certify this predecessor: {error:#}"
    );
}

#[test]
fn independent_embedded_valid_signature_still_binds_predecessor_body_parts() {
    for change_total in [false, true] {
        let mut fixture = Fixture::new(2, Candidate::Valid, U256::from(1), false);
        let range = &fixture.execution.authenticated.range;
        let header = &range.blocks[0].comet.header;
        let mut id = range.blocks[1].comet.last_commit.as_ref().unwrap().block_id;
        id.part_set_header = if change_total {
            tendermint::block::parts::Header::new(
                id.part_set_header.total + 1,
                id.part_set_header.hash,
            )
            .unwrap()
        } else {
            tendermint::block::parts::Header::new(
                id.part_set_header.total,
                tendermint::Hash::Sha256([0xaa; 32]),
            )
            .unwrap()
        };
        let wrong = signed_commit(header, id, &fixture.sets[0]);
        etna_core::comet::verify::verify_native_commit(
            &wrong,
            header,
            &fixture.sets[0],
            header.chain_id.as_str(),
        )
        .unwrap();
        // Bind the successor to that claimed full predecessor ID as well, so
        // ordinary LastCommit/header consistency does not mask body-part binding.
        fixture.execution.authenticated.range.blocks[1]
            .comet
            .header
            .last_block_id = Some(wrong.block_id);
        fixture.execution.authenticated.range.blocks[1]
            .comet
            .last_commit = Some(wrong);
        independent_reseal_terminal(&mut fixture);
        let error = fixture.verify().unwrap_err();
        assert!(
            format!("{error:#}").contains("part-set"),
            "native-valid embedded QC must bind canonical predecessor body: {error:#}"
        );
    }
}

#[test]
fn terminal_qc_must_bind_the_final_original_even_in_a_suffix() {
    let mut fixture = Fixture::new(3, Candidate::Valid, U256::from(1), false);
    fixture.verify_from(1).unwrap();
    let header = &fixture.execution.authenticated.range.blocks[2].comet.header;
    let mut id = fixture.all_commits[2].block_id;
    id.part_set_header.hash = tendermint::Hash::Sha256([0xaa; 32]);
    let wrong = signed_commit(header, id, &fixture.sets[2]);
    etna_core::comet::verify::verify_native_commit(
        &wrong,
        header,
        &fixture.sets[2],
        header.chain_id.as_str(),
    )
    .unwrap();
    *fixture.commits.last_mut().unwrap() = RawCommit::from(wrong).encode_to_vec();
    // No successor exists for this height, so only the standalone QC names its body.
    let error = fixture.verify_from(1).unwrap_err();
    assert!(format!("{error:#}").contains("part-set"), "{error:#}");
}

#[test]
fn independent_origin_exception_does_not_remove_terminal_or_later_incoming_qc() {
    let origin_first = Fixture::new(1, Candidate::Valid, U256::from(1), false);
    assert!(origin_first.execution.authenticated.range.blocks[0]
        .comet
        .last_commit
        .is_none());
    origin_first.verify().unwrap();
    let mut later = Fixture::new(2, Candidate::Valid, U256::from(1), false);
    later.verify_from(1).unwrap();
    later.commits.clear();
    assert!(
        later.verify_from(1).is_err(),
        "incoming QC cannot replace final covered QC"
    );
}
