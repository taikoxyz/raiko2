use super::*;
use alloy_consensus::Header;
use alloy_primitives::B256;
use raiko2_primitives::WitnessHeader;

#[test]
fn canonical_input_has_no_trailing_bytes() {
    let bytes = bincode::serialize(&StatelessInput::default()).unwrap();
    assert!(decode_input(&bytes).is_ok());

    let mut trailing = bytes;
    trailing.push(0);
    assert!(decode_input(&trailing).is_err());
}

#[test]
fn rejects_noncanonical_redundant_header_metadata() {
    let mut input = StatelessInput::default();
    input
        .witness
        .headers
        .push(WitnessHeader::from_header_with_hash(
            Header::default(),
            B256::repeat_byte(1),
        ));
    let bytes = bincode::serialize(&input).unwrap();
    let decoded: StatelessInput = bincode::deserialize(&bytes).unwrap();
    assert_ne!(bincode::serialize(&decoded).unwrap(), bytes);
    assert!(decode_input(&bytes).is_err());
}

#[test]
fn result_encoding_has_stable_field_order() {
    let result = EthereumBlockResult {
        chain_id: 1,
        block_number: 2,
        block_hash: B256::repeat_byte(3),
        state_root: B256::repeat_byte(4),
        gas_used: 5,
        transaction_count: 6,
    };
    let mut expected = vec![];
    expected.extend_from_slice(&1u64.to_le_bytes());
    expected.extend_from_slice(&2u64.to_le_bytes());
    expected.extend_from_slice(&32u64.to_le_bytes());
    expected.extend_from_slice(&[3; 32]);
    expected.extend_from_slice(&32u64.to_le_bytes());
    expected.extend_from_slice(&[4; 32]);
    expected.extend_from_slice(&5u64.to_le_bytes());
    expected.extend_from_slice(&6u64.to_le_bytes());

    assert_eq!(encode_result(&result).unwrap(), expected);
}
