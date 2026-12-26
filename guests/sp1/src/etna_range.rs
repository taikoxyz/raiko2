//! Prove a single Etna devnet range under the SP1 child verifier domain.
#![no_main]
#![allow(missing_docs)]
sp1_zkvm::entrypoint!(main);

mod crypto;
mod sys;

use raiko2_guest_common::etna::verify_sp1_range;
use sp1_zkvm::io;

pub fn main() {
    crypto::install_guest_crypto();
    let leaf = verify_sp1_range(io::read_vec().into()).expect("invalid Etna SP1 range");
    io::commit_slice(leaf.as_slice());
}
