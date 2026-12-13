//! Execution-layer ancestry from a single statement-bound Q.
use alloy_primitives::{B256, U256, b256, keccak256};
use raiko2_protocol_etna::{
    input::{AnchorHeaderInput, AnchoredL1Blocks},
    l1_history::{HistoryHop, L1HistoryError, L1HistoryLimits, verify_l1_history},
};

const Q: u64 = 26_619_727;
const Q_HASH: B256 = b256!("949e8adbe34ad98186a3a67b74171be96bcb0b61f936b83118bf6b57c78a89ed");
const LIMITS: L1HistoryLimits = L1HistoryLimits {
    max_headers: 3,
    max_proof_nodes: 128,
};

fn mainnet() -> AnchoredL1Blocks {
    serde_json::from_str(include_str!("fixtures/l1-history/mainnet-el.json")).unwrap()
}

#[test]
fn two_full_windows_open_the_original_anchor_under_q() {
    use sha2::{Digest, Sha256};
    assert_eq!(
        B256::from_slice(&Sha256::digest(include_bytes!(
            "fixtures/l1-history/mainnet-el.json"
        ))),
        b256!("17696a30e8ac312320c63524ab33c8d2eea450e14825d8a9c00a08d1a5257df4")
    );
    let input = mainnet();
    input
        .with_proof(LIMITS, |proof| {
            let anchors = verify_l1_history(U256::from(1), Q, Q_HASH, &proof).unwrap();
            assert_eq!(anchors.len(), 1);
            assert_eq!(anchors[0].number(), 26_603_345);
            assert_eq!(
                anchors[0].hash(),
                b256!("4e68f0a1a9b12a1b6b6bd57d4a4515092aa8725483bfcb0d12313e37aa0e1b15")
            );
        })
        .unwrap();
}

fn check(input: &AnchoredL1Blocks, number: u64, hash: B256) -> Result<Vec<u64>, L1HistoryError> {
    input.with_proof(LIMITS, |proof| {
        verify_l1_history(U256::from(1), number, hash, &proof).map(|headers| {
            headers
                .iter()
                .map(etna_core::l1_header::L1HeaderView::number)
                .collect()
        })
    })?
}

fn header(number: u64, parent_hash: B256) -> Vec<u8> {
    alloy_rlp::encode(alloy_consensus::Header {
        number,
        parent_hash,
        ..Default::default()
    })
}

const fn direct(raw_header: Vec<u8>) -> AnchorHeaderInput {
    AnchorHeaderInput {
        raw_header,
        intermediates: vec![],
        proof: None,
    }
}

#[test]
fn covered_anchors_share_the_same_path_and_remain_strictly_ordered() {
    let mut input = mainnet();
    let hop = input.anchors[0].intermediates.pop().unwrap();
    input.anchors.push(AnchorHeaderInput {
        raw_header: hop.raw_header.to_vec(),
        intermediates: vec![],
        proof: hop.proof,
    });
    assert_eq!(check(&input, Q, Q_HASH).unwrap(), [26_603_345, 26_611_536]);
    input.anchors.reverse();
    assert_eq!(check(&input, Q, Q_HASH), Err(L1HistoryError::Identity));
    input.anchors[1] = input.anchors[0].clone();
    assert_eq!(check(&input, Q, Q_HASH), Err(L1HistoryError::Identity));
}

#[test]
fn binds_the_exact_reference_and_rejects_unused_openings() {
    let mut input = mainnet();
    assert_eq!(check(&input, Q + 1, Q_HASH), Err(L1HistoryError::Identity));
    assert_eq!(check(&input, Q, B256::ZERO), Err(L1HistoryError::Identity));
    let opening = input.anchors[0].proof.take();
    input.anchors = vec![direct(input.reference_header.clone())];
    assert_eq!(check(&input, Q, Q_HASH).unwrap(), [Q]);
    input.anchors[0].proof = opening;
    assert_eq!(check(&input, Q, Q_HASH), Err(L1HistoryError::Shape));
    input.anchors.clear();
    assert_eq!(check(&input, Q, Q_HASH), Err(L1HistoryError::Shape));
}

#[test]
fn parent_links_check_both_height_and_hash_at_every_step() {
    let a = header(7, B256::ZERO);
    let b = header(8, keccak256(&a));
    let mut input = AnchoredL1Blocks {
        reference_header: header(9, keccak256(&b)),
        anchors: vec![direct(a)],
    };
    let hash = keccak256(&input.reference_header);
    assert_eq!(check(&input, 9, hash), Err(L1HistoryError::Identity));
    input.anchors[0].intermediates.push(HistoryHop {
        raw_header: b.into(),
        proof: None,
    });
    assert_eq!(check(&input, 9, hash).unwrap(), [7]);
    input.anchors[0].raw_header = header(7, B256::repeat_byte(1));
    assert_eq!(check(&input, 9, hash), Err(L1HistoryError::Identity));
    input.anchors[0].raw_header.push(0);
    assert_eq!(check(&input, 9, hash), Err(L1HistoryError::Header));
    let parent = header(7, B256::ZERO);
    input.reference_header = header(9, keccak256(&parent));
    input.anchors = vec![direct(parent)];
    assert_eq!(
        check(&input, 9, keccak256(&input.reference_header)),
        Err(L1HistoryError::Identity)
    );
}

#[test]
fn a_ring_slot_cannot_jump_8192_blocks_or_skip_an_intermediate() {
    let mut input = mainnet();
    input.anchors[0].intermediates.clear();
    assert_eq!(check(&input, Q, Q_HASH), Err(L1HistoryError::Identity));
    input.anchors[0].raw_header = header(Q - 8192, B256::ZERO);
    assert_eq!(check(&input, Q, Q_HASH), Err(L1HistoryError::Identity));
}

#[test]
fn each_opening_is_bound_to_its_source_account_slot_and_target() {
    let valid = mainnet();
    for field in [
        "account", "storage", "nonce", "balance", "root", "extra", "trailing", "target", "source",
    ] {
        let mut input = valid.clone();
        let anchor = &mut input.anchors[0];
        let proof = anchor.proof.as_mut().unwrap();
        match field {
            "account" => {
                proof.account_proof.pop();
            }
            "storage" => {
                proof.storage_proof.pop();
            }
            "nonce" => proof.nonce += 1,
            "balance" => proof.balance += U256::from(1),
            "root" => proof.storage_root = B256::ZERO,
            "extra" => proof.account_proof.push(proof.account_proof[0].clone()),
            "trailing" => {
                let mut node = proof.storage_proof[0].to_vec();
                node.push(0);
                proof.storage_proof[0] = node.into();
            }
            "target" => anchor.raw_header = header(Q - 2 * 8191, B256::ZERO),
            "source" => std::mem::swap(&mut anchor.proof, &mut anchor.intermediates[0].proof),
            _ => unreachable!(),
        }
        assert_eq!(
            check(&input, Q, Q_HASH),
            Err(L1HistoryError::Merkle),
            "{field}"
        );
    }
}

#[test]
fn reject_oversize_or_unsupported_material_before_authentication() {
    let mut input = mainnet();
    input
        .with_proof(LIMITS, |proof| {
            assert_eq!(
                verify_l1_history(U256::MAX, Q, Q_HASH, &proof),
                Err(L1HistoryError::Schema)
            );
        })
        .unwrap();
    input.anchors[0].proof.as_mut().unwrap().account_proof = vec![vec![0; 1024].into()];
    assert_eq!(check(&input, Q, Q_HASH), Err(L1HistoryError::Budget));
    input.anchors[0].proof.as_mut().unwrap().account_proof = vec![vec![0].into(); 66];
    assert_eq!(check(&input, Q, Q_HASH), Err(L1HistoryError::Budget));
    input = mainnet();
    input.anchors[0].intermediates[0].raw_header = vec![0; 4097].into();
    assert_eq!(check(&input, Q, Q_HASH), Err(L1HistoryError::Budget));
}

// Build internally consistent roots even for a different runtime or slot. Mutating
// sibling bytes alone would only exercise generic trie integrity.
#[test]
fn a_valid_opening_must_use_the_protocol_contract_slot_and_integer_encoding() {
    use alloy_consensus::{Header, TrieAccount};
    use alloy_rlp::encode;
    use alloy_trie::{Nibbles, nodes::LeafNode};
    use raiko2_protocol_etna::l1_history::{HISTORY_ADDRESS, HISTORY_CODE_HASH, HistoryProof};

    let target = (0_u64..4096)
        .map(|timestamp| {
            encode(Header {
                number: 8193,
                timestamp,
                ..Header::default()
            })
        })
        .find(|raw| keccak256(raw)[0] == 0)
        .unwrap();
    let hash = keccak256(&target);
    let slot = U256::from(2);
    let minimal = encode(U256::from_be_bytes(hash.0));
    let runtime = HISTORY_CODE_HASH;
    let account_key = keccak256(HISTORY_ADDRESS);
    for (code_hash, account, key, value, valid) in [
        (runtime, account_key, slot, minimal.clone(), true),
        (B256::ZERO, account_key, slot, minimal.clone(), false),
        (runtime, B256::ZERO, slot, minimal.clone(), false),
        (runtime, account_key, slot + U256::ONE, minimal, false),
        (runtime, account_key, slot, encode(hash), false),
    ] {
        let storage_node = encode(LeafNode::new(
            Nibbles::unpack(keccak256(key.to_be_bytes::<32>())),
            value,
        ));
        let storage_root = keccak256(&storage_node);
        let account_node = encode(LeafNode::new(
            Nibbles::unpack(account),
            encode(TrieAccount {
                nonce: 1,
                balance: U256::ZERO,
                storage_root,
                code_hash,
            }),
        ));
        let proof = HistoryProof {
            nonce: 1,
            balance: U256::ZERO,
            storage_root,
            account_proof: vec![account_node.clone().into()],
            storage_proof: vec![storage_node.into()],
        };
        let source = encode(Header {
            number: 8195,
            state_root: keccak256(&account_node),
            ..Header::default()
        });
        let input = AnchoredL1Blocks {
            reference_header: header(8196, keccak256(&source)),
            anchors: vec![AnchorHeaderInput {
                raw_header: target.clone(),
                proof: Some(proof),
                intermediates: vec![HistoryHop {
                    raw_header: source.into(),
                    proof: None,
                }],
            }],
        };
        let result = check(&input, 8196, keccak256(&input.reference_header));
        if valid {
            assert_eq!(result.unwrap(), [8193]);
        } else {
            assert_eq!(result, Err(L1HistoryError::Merkle));
        }
    }
}
