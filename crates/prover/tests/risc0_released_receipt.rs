//! Genuine Groth16 receipts exercise SDK verification and the receipt wire formats.
//! The tiny released receipt has no Shasta journal and does not establish workload capacity.
#![cfg(feature = "risc0")]

use risc0_zkvm::{
    Digest, Groth16Receipt, Groth16ReceiptVerifierParameters, InnerReceipt, MaybePruned, Receipt,
    ReceiptClaim, VerifierContext, sha::Digestible,
};
use serde::Deserialize;

fn digest(encoded: &str) -> Digest {
    Digest::try_from(hex::decode(encoded).expect("decode digest").as_slice())
        .expect("32-byte digest")
}

fn released_receipt() -> (Receipt, Digest) {
    let receipt = serde_json::from_str(include_str!("fixtures/risc0-3.1.0-groth16.json"))
        .expect("decode genuine released receipt");
    let image_id = digest("691fbe91155b80f5edc7d0f3fb91b8065b84f2a3cb392312d7ace283ab23b34d");
    (receipt, image_id)
}

fn verify(receipt: &Receipt, image_id: Digest) -> anyhow::Result<()> {
    // These regressions must verify genuine proofs even if the caller enabled dev mode.
    receipt
        .verify_with_context(&VerifierContext::default().with_dev_mode(false), image_id)
        .map_err(Into::into)
}

fn legacy_receipt() -> (Receipt, Digest) {
    #[derive(Deserialize)]
    struct Fixture {
        seal: String,
        journal: String,
        image_id: String,
        verifier_parameters: String,
    }
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/risc0-3.0-groth16.json"))
        .expect("decode upstream 3.0 receipt");
    let image_id = digest(&fixture.image_id);
    let parameters = digest(&fixture.verifier_parameters);
    let journal = hex::decode(fixture.journal).expect("decode journal");
    let seal = hex::decode(fixture.seal).expect("decode seal");
    assert_eq!(&seal[..4], &parameters.as_bytes()[..4]);
    let claim = ReceiptClaim::ok(image_id, journal.clone());
    let inner = Groth16Receipt::new(seal[4..].to_vec(), MaybePruned::Value(claim), parameters);
    (
        Receipt::new(InnerReceipt::Groth16(inner), journal),
        image_id,
    )
}

#[test]
fn released_groth16_verifies_and_encodes_with_released_selector() {
    let (receipt, image_id) = released_receipt();
    verify(&receipt, image_id).expect("verify genuine released proof");
    let parameters = digest("e71e6620a834f4d8dc1998476b865a9a6437a14474f9442cf8664f9ec22a5eee");
    assert_eq!(
        Groth16ReceiptVerifierParameters::default().digest(),
        parameters
    );
    let encoded = risc0_ethereum_contracts::encode_seal(&receipt).expect("encode released seal");
    assert_eq!(&encoded[..4], &[0xe7, 0x1e, 0x66, 0x20]);
    assert_eq!(encoded.len(), 260);
    assert_eq!(
        &encoded[4..],
        receipt.inner.groth16().expect("Groth16").seal
    );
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
fn released_verifier_rejects_legacy_proof_and_relabelled_legacy_proof() {
    let (receipt, image_id) = legacy_receipt();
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
