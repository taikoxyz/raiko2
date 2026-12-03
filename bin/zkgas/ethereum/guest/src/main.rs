//! SP1 CPU-execution benchmark for Ethereum Mainnet execution payloads.
#![no_main]

use ethereum_workload_core::{decode_input, encode_result, validate_ethereum_block};
use sp1_zkvm::io;

sp1_zkvm::entrypoint!(main);

pub fn main() {
    raiko2_guest_sp1::crypto::install_guest_crypto();
    let bytes = io::read_vec();
    let input = decode_input(&bytes).expect("decode Ethereum workload input");
    // The host binds this hash against the pinned source identity in the committed result.
    let block_hash = input.block.header.hash_slow();
    let result = validate_ethereum_block(input, block_hash).expect("validate Ethereum workload");
    io::commit_slice(&encode_result(&result).expect("encode Ethereum block result"));
}
