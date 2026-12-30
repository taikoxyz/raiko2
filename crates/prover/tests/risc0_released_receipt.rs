//! Genuine Groth16 receipts exercise SDK verification and the receipt wire formats.
//! The tiny released receipt has no Shasta journal and does not establish workload capacity.
#![cfg(feature = "risc0")]

use risc0_zkvm::{
    Digest, Groth16ReceiptVerifierParameters, InnerReceipt, Receipt, VerifierContext,
    sha::Digestible,
};

#[path = "fixtures/groth16.rs"]
mod groth16;
use groth16::{digest, released_receipt};

fn verify(receipt: &Receipt, image_id: Digest) -> anyhow::Result<()> {
    // These regressions must verify genuine proofs even if the caller enabled dev mode.
    receipt
        .verify_with_context(&VerifierContext::default().with_dev_mode(false), image_id)
        .map_err(Into::into)
}

#[test]
fn released_groth16_verifies_and_encodes_with_released_selector() {
    let (receipt, image_id) = released_receipt();
    verify(&receipt, image_id).expect("verify genuine released proof");
    let inner = receipt.inner.groth16().expect("Groth16");
    assert_eq!(
        Groth16ReceiptVerifierParameters::default().digest(),
        inner.verifier_parameters
    );
    let encoded = risc0_ethereum_contracts::encode_seal(&receipt).expect("encode released seal");
    assert_eq!(&encoded[..4], &[0x2f, 0x34, 0xb7, 0x62]);
    assert_eq!(encoded.len(), 260);
    assert_eq!(&encoded[4..], inner.seal);
}

#[test]
fn released_receipt_rejects_changed_journal_image_and_seal() {
    let (receipt, image_id) = released_receipt();
    verify(&receipt, image_id).expect("positive control");
    let mut changed = receipt.clone();
    changed.journal.bytes.push(1);
    assert!(verify(&changed, image_id).is_err());

    let mut image_bytes = image_id.as_bytes().to_vec();
    image_bytes[0] ^= 1;
    let wrong_image = Digest::try_from(image_bytes.as_slice()).expect("changed image ID");
    assert!(verify(&receipt, wrong_image).is_err());

    let mut changed = receipt;
    let InnerReceipt::Groth16(inner) = &mut changed.inner else {
        panic!("fixture must be Groth16");
    };
    inner.seal[0] ^= 1;
    assert!(verify(&changed, image_id).is_err());
}

#[test]
fn rejects_3_0_receipt() {
    let (receipt, image_id) =
        groth16::from_ethereum_fixture(include_str!("fixtures/risc0-3.0-groth16.json"));
    assert_legacy_receipt_rejected(receipt, image_id);
}

#[test]
fn rejects_3_1_receipt() {
    let receipt: Receipt = serde_json::from_str(include_str!("fixtures/risc0-3.1.0-groth16.json"))
        .expect("decode genuine 3.1 receipt");
    let image_id = digest("691fbe91155b80f5edc7d0f3fb91b8065b84f2a3cb392312d7ace283ab23b34d");
    // The historical receipt exposes the full pre-state. Check the image ID independently
    // so a bad fixture identity cannot explain the expected verification failure.
    let claim = receipt.claim().expect("3.1 claim");
    let pre = claim
        .as_value()
        .expect("expanded claim")
        .pre
        .as_value()
        .expect("expanded pre-state");
    assert_eq!(pre.digest(), image_id);
    assert_legacy_receipt_rejected(receipt, image_id);
}

fn assert_legacy_receipt_rejected(receipt: Receipt, image_id: Digest) {
    assert!(verify(&receipt, image_id).is_err());
    let InnerReceipt::Groth16(mut inner) = receipt.inner else {
        panic!("fixture must be Groth16");
    };
    inner.verifier_parameters = Groth16ReceiptVerifierParameters::default().digest();
    let relabelled = Receipt::new(InnerReceipt::Groth16(inner), receipt.journal.bytes);
    assert!(verify(&relabelled, image_id).is_err());
}

#[test]
fn released_receipt_survives_host_and_aggregation_serialization() {
    let (receipt, image_id) = released_receipt();
    let json = serde_json::to_string(&receipt).expect("encode host receipt");
    let decoded: Receipt = serde_json::from_str(&json).expect("decode host receipt");
    let binary = bincode::serialize(&decoded).expect("encode aggregation receipt");
    let decoded: Receipt = bincode::deserialize(&binary).expect("decode aggregation receipt");
    verify(&decoded, image_id).expect("verify after both serialization boundaries");
}
