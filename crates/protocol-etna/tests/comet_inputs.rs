//! Stock `CometBFT` v0.40.1 bytes exercise native decoding/body commitments, not envelope validity.

use alloy_primitives::hex;
use etna_core::comet::{
    codec::{decode_canonical_block, decode_canonical_commit},
    native::RawBlock,
    verify::{BftError, verify_body_at_origin},
};
use prost::Message;

fn fixture(text: &str) -> Vec<u8> {
    hex::decode(text.trim_end()).unwrap()
}

#[test]
fn stock_native_body_yields_exact_committed_envelope_and_identity() {
    let raw = fixture(include_str!("fixtures/first-block.hex"));
    let (_, block) = decode_canonical_block(&raw).unwrap();
    let commit =
        decode_canonical_commit(&fixture(include_str!("fixtures/first-commit.hex"))).unwrap();
    assert_eq!(
        verify_body_at_origin(&raw, &block, 1, 0).unwrap(),
        fixture(include_str!("fixtures/envelope.hex"))
    );
    assert_eq!(
        commit.block_id.hash.as_bytes(),
        fixture("c9608bcc2a29aeb3e31e79593d0c37d8bc3633fa27384bcc9a148667d0062bbe")
    );
    assert_eq!(commit.block_id.part_set_header.total, 1);
    assert_eq!(
        commit.block_id.part_set_header.hash.as_bytes(),
        fixture("ee4e51195725a96ba14329c08b65a9e40f2eba4680db340d9ab1b8bc234568fd")
    );
    assert!(verify_body_at_origin(&raw, &block, 2, 0).is_err());
    assert!(verify_body_at_origin(&raw, &block, 1, 1).is_err());
}

#[test]
fn both_native_codecs_reject_noncanonical_extra_fields() {
    let mut raw = fixture(include_str!("fixtures/first-block.hex"));
    raw.extend([0xf8, 0x07, 1]);
    assert!(decode_canonical_block(&raw).is_err());
    let mut commit = fixture(include_str!("fixtures/first-commit.hex"));
    commit.extend([0xf8, 0x07, 1]);
    assert!(decode_canonical_commit(&commit).is_err());
}

#[test]
fn body_rejects_a_changed_transaction() {
    let raw = fixture(include_str!("fixtures/first-block.hex"));
    let mut proto = RawBlock::decode(raw.as_slice()).unwrap();
    proto.data.as_mut().unwrap().txs[0][0] ^= 1;
    let changed_raw = proto.encode_to_vec();
    let (_, changed_block) = decode_canonical_block(&changed_raw).unwrap();
    assert!(matches!(
        verify_body_at_origin(&changed_raw, &changed_block, 1, 0),
        Err(BftError::Commitment("data"))
    ));
}
