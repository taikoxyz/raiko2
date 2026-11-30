//! Genuine Inbox paths exercise strict wire decoding without a second MPT implementation.
use super::*;
use raiko2_protocol_etna::anchor::{
    verify_anchor_inbox_witness, verify_phase_one_queue, ANCHOR_INBOX_SLOTS,
};

pub(super) fn rlp_fields(raw: &[u8]) -> Vec<Vec<u8>> {
    let mut cursor = raw;
    let alloy_rlp::PayloadView::List(fields) = alloy_rlp::Header::decode_raw(&mut cursor).unwrap()
    else {
        panic!("expected list")
    };
    assert!(cursor.is_empty());
    fields.into_iter().map(<[u8]>::to_vec).collect()
}
fn encode_fields(fields: &[Vec<u8>]) -> Vec<u8> {
    list(&fields.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

#[test]
fn genuine_anchor_account_and_exact_ordered_storage_paths_verify() {
    let inbox = Address::repeat_byte(0x11);
    let words = [
        (U256::from(268), U256::from(2)),
        (U256::from(278), U256::MAX),
        (U256::from(281), U256::from(3) | (U256::from(7) << 48)),
    ];
    let (root, raw) = inbox_fixture(inbox, &words);
    let values = verify_anchor_inbox_witness(&raw, inbox, root).unwrap();
    for (index, slot) in ANCHOR_INBOX_SLOTS.into_iter().enumerate() {
        assert_eq!(
            values[index],
            words
                .iter()
                .find_map(|(key, value)| (*key == U256::from(slot)).then_some(*value))
                .unwrap_or_default()
        );
    }
    verify_phase_one_queue(values[5], U256::from(7)).unwrap();
    assert!(verify_anchor_inbox_witness(&raw, inbox, B256::ZERO).is_err());
}

fn mutate_witness(raw: &[u8], mutation: &str) -> Vec<u8> {
    let mut fields = rlp_fields(raw);
    match mutation {
        "empty" => return vec![0xc0],
        "address" => fields[0] = alloy_rlp::encode(Address::repeat_byte(0x44)),
        "nonce" => fields[1] = alloy_rlp::encode(2u64),
        "balance" => fields[2] = alloy_rlp::encode(1u64),
        "storage_root" => fields[3] = alloy_rlp::encode(B256::ZERO),
        "code_hash" => fields[4] = alloy_rlp::encode(B256::ZERO),
        "missing_account" => fields[5] = vec![0xc0],
        "extra_account" => {
            let mut proof = rlp_fields(&fields[5]);
            proof.push(proof[0].clone());
            fields[5] = encode_fields(&proof);
        }
        "extra_field" => fields.push(vec![0x80]),
        "trailing" => {
            let mut result = raw.to_vec();
            result.push(0);
            return result;
        }
        _ => {
            let mut entries = rlp_fields(&fields[6]);
            match mutation {
                "missing_slot" => {
                    entries.pop();
                }
                "extra_slot" => entries.push(entries[0].clone()),
                "order" => entries.swap(0, 1),
                _ => {
                    let mut entry = rlp_fields(&entries[0]);
                    match mutation {
                        "slot_width" => entry[0] = alloy_rlp::encode(&[1u8; 31][..]),
                        "integer" => entry[1] = vec![0x82, 0, 2],
                        "value" => entry[1] = alloy_rlp::encode(99u64),
                        "missing_storage" => entry[2] = vec![0xc0],
                        "extra_entry_field" => entry.push(vec![0x80]),
                        "extra_storage" | "storage_order" => {
                            let mut proof = rlp_fields(&entry[2]);
                            assert!(proof.len() > 1);
                            if mutation == "extra_storage" {
                                proof.push(proof.last().unwrap().clone());
                            } else {
                                proof.swap(0, 1);
                            }
                            entry[2] = encode_fields(&proof);
                        }
                        _ => panic!("unknown mutation"),
                    }
                    entries[0] = encode_fields(&entry);
                }
            }
            fields[6] = encode_fields(&entries);
        }
    }
    encode_fields(&fields)
}

#[test]
fn anchor_witness_rejects_bad_fields_paths_and_noncanonical_slot_lists() {
    let inbox = Address::repeat_byte(0x11);
    let words = ANCHOR_INBOX_SLOTS.map(|slot| (U256::from(slot), U256::from(slot)));
    let (root, raw) = inbox_fixture(inbox, &words);
    verify_anchor_inbox_witness(&raw, inbox, root).unwrap();
    for mutation in [
        "empty",
        "address",
        "nonce",
        "balance",
        "storage_root",
        "code_hash",
        "missing_account",
        "extra_account",
        "extra_field",
        "trailing",
        "missing_slot",
        "extra_slot",
        "order",
        "slot_width",
        "integer",
        "value",
        "missing_storage",
        "extra_entry_field",
        "extra_storage",
        "storage_order",
    ] {
        assert!(
            verify_anchor_inbox_witness(&mutate_witness(&raw, mutation), inbox, root).is_err(),
            "{mutation}"
        );
    }
}

#[test]
fn phase_one_queue_preserves_consumed_history_and_rejects_pending_or_bad_packing() {
    for cursor in [0, 7, etna_core::params::UINT48_MAX] {
        let word = U256::from(cursor) | (U256::from(cursor) << 48);
        verify_phase_one_queue(word, U256::from(cursor)).unwrap();
    }
    for (word, cursor) in [
        (U256::from(5) << 48, U256::ZERO),
        (U256::from(8) << 48, U256::from(7)),
        (U256::from(4) | (U256::from(3) << 48), U256::from(7)),
        (U256::ONE << 96, U256::ZERO),
        (U256::ZERO, U256::ONE << 48),
    ] {
        assert!(verify_phase_one_queue(word, cursor).is_err());
    }
}

#[test]
fn anchor_absence_path_rejects_unused_descendants_after_mismatching_extension() {
    use alloy_primitives::keccak256;
    use alloy_trie::Nibbles;
    let inbox = Address::repeat_byte(0x11);
    let target = Nibbles::unpack(keccak256(B256::from(U256::from(268))));
    let first = (1000u64..)
        .find(|slot| {
            Nibbles::unpack(keccak256(B256::from(U256::from(*slot)))).get(0) != target.get(0)
        })
        .unwrap();
    let first_path = Nibbles::unpack(keccak256(B256::from(U256::from(first))));
    let second = (first + 1..)
        .find(|slot| {
            Nibbles::unpack(keccak256(B256::from(U256::from(*slot)))).get(0) == first_path.get(0)
        })
        .unwrap();
    let words = [
        (U256::from(first), U256::ONE),
        (U256::from(second), U256::ONE),
    ];
    let (root, raw) = inbox_fixture(inbox, &words);
    verify_anchor_inbox_witness(&raw, inbox, root).unwrap();
    let leaves = words.map(|(slot, value)| (keccak256(B256::from(slot)), alloy_rlp::encode(value)));
    let (_, proofs) = retained_trie(&leaves, vec![first_path]);
    let present = rlp_fields(&encode_retained_path(&proofs, &first_path));
    assert!(present.len() > 1);
    let mut fields = rlp_fields(&raw);
    let mut entries = rlp_fields(&fields[6]);
    let mut entry = rlp_fields(&entries[0]);
    let mut absent = rlp_fields(&entry[2]);
    assert_eq!(absent.len(), 1, "mismatching root extension proves absence");
    absent.push(present[1].clone());
    entry[2] = encode_fields(&absent);
    entries[0] = encode_fields(&entry);
    fields[6] = encode_fields(&entries);
    assert!(verify_anchor_inbox_witness(&encode_fields(&fields), inbox, root).is_err());
}

#[test]
fn empty_storage_root_rejects_extra_nodes_after_empty_marker() {
    let inbox = Address::repeat_byte(0x11);
    let (root, raw) = inbox_fixture(inbox, &[]);
    verify_anchor_inbox_witness(&raw, inbox, root).unwrap();
    let mut fields = rlp_fields(&raw);
    let mut entries = rlp_fields(&fields[6]);
    let mut entry = rlp_fields(&entries[0]);
    let marker = alloy_rlp::encode(&[0x80u8][..]);
    entry[2] = list(&[&marker, &marker]);
    entries[0] = encode_fields(&entry);
    fields[6] = encode_fields(&entries);
    assert!(verify_anchor_inbox_witness(&encode_fields(&fields), inbox, root).is_err());
}
