//! Verify one Etna range with the shared implementation of the SP1 guest.
#![no_main]

mod crypto;
mod sys;

use alloy_primitives::Bytes;
use raiko2_guest_common::etna::verify_sp1_range;

ziskos::entrypoint!(main);

fn main() {
    crypto::install_guest_crypto();
    let packet = Bytes::from_static(ziskos::io::read_slice());
    let leaf = verify_sp1_range(packet).expect("invalid Etna range");
    ziskos::io::commit_slice(leaf.as_slice());
}
