//! Wrap one Etna range proof for the L1 SP1 verifier.
//!
//! The L1 child verifier must authorize the matching Etna range and wrapper
//! programs and recompute the leaf from the landing statement in its own domain.
#![no_main]
#![allow(missing_docs)]
sp1_zkvm::entrypoint!(main);

mod sys;

use alloy_primitives::B256;
use raiko2_primitives_shasta::instance::sp1_contract_block_program_id;
use raiko2_protocol_shasta::libhash::hash_two_values;
use sha2::{Digest, Sha256};
use sp1_zkvm::{io, lib::verify::verify_sp1_proof};

pub fn main() {
    let (image_id, leaf) = io::read::<([u32; 8], [u8; 32])>();
    verify_sp1_proof(&image_id, &Sha256::digest(leaf).into());
    let wrapped = hash_two_values(sp1_contract_block_program_id(&image_id), B256::from(leaf));
    io::commit_slice(wrapped.as_slice());
}
