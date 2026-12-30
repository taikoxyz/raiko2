//! Public RISC Zero Ethereum test vectors use a selector-prefixed seal.
use risc0_zkvm::{Digest, Groth16Receipt, InnerReceipt, MaybePruned, Receipt, ReceiptClaim};
use serde::Deserialize;

pub(super) fn released_receipt() -> (Receipt, Digest) {
    from_ethereum_fixture(include_str!("risc0-3.2.0-groth16.json"))
}

pub(super) fn digest(encoded: &str) -> Digest {
    Digest::try_from(hex::decode(encoded).expect("decode digest").as_slice())
        .expect("32-byte digest")
}

pub(super) fn from_ethereum_fixture(raw: &str) -> (Receipt, Digest) {
    #[derive(Deserialize)]
    struct Fixture {
        seal: String,
        journal: String,
        image_id: String,
        verifier_parameters: String,
    }
    let fixture: Fixture = serde_json::from_str(raw).expect("decode upstream Groth16 receipt");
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
