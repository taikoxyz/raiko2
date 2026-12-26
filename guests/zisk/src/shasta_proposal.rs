//! Verify one Shasta proposal with the shared implementation of the SP1 guest.
#![no_main]

mod crypto;
mod sys;

use raiko2_primitives_shasta::GuestInput;

ziskos::entrypoint!(main);

fn main() {
    crypto::install_guest_crypto();
    let input: GuestInput =
        bincode::deserialize(ziskos::io::read_slice()).expect("invalid proposal input");
    let hash = raiko2_guest_common::prove_shasta_proposal(&input).expect("proposal proving failed");
    ziskos::io::commit_slice(hash.as_slice());
}
