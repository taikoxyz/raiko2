//! Recover the benchmark context's origin height from the frozen Q-state witness.

#[path = "../../crates/prover/src/remote_prover/protocol/etna.rs"]
mod wire;

use std::{error::Error, fs::File, io::Read};

use alloy_primitives::U256;
use etna_core::l1_header::L1HeaderView;
use raiko2_protocol_etna::consensus::{authenticate_origin, origin_slots};
use raiko2_stateless::read_storage_batch_with_witness_resources;
use wire::{RAIKO2_ETNA_MAX_REQUEST_BYTES, RAIKO2_ETNA_REQUEST_SCHEMA, Raiko2EtnaRequest};

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args_os().nth(1).ok_or("usage: prepare PACKET")?;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(RAIKO2_ETNA_MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > RAIKO2_ETNA_MAX_REQUEST_BYTES {
        return Err("packet exceeds Etna request size cap".into());
    }
    let request: Raiko2EtnaRequest = serde_json::from_slice(&bytes)?;
    if request.schema != RAIKO2_ETNA_REQUEST_SCHEMA {
        return Err("wrong request schema".into());
    }
    let input = &request.payload.input;
    let statement = &input.range.statement;
    let reference = L1HeaderView::from_raw(&input.range.l1_history.reference_header)?;
    if reference.hash() != statement.l1_reference_block_hash
        || U256::from(reference.number()) != statement.input.l1_reference_block_number
    {
        return Err("Q header fails statement identity".into());
    }
    let generation = u64::try_from(statement.generation)?;
    let slots = origin_slots(generation).map(|slot| (statement.inbox, U256::from_be_bytes(slot.0)));
    let words: [U256; 5] = read_storage_batch_with_witness_resources(
        reference.state_root(),
        &slots,
        &input.consensus.reference_state,
        &request.payload.shared_state_nodes,
    )?
    .try_into()
    .map_err(|_| "unexpected origin storage word count")?;
    let origin_height = u64::try_from(words[0])?;
    if origin_height >= 1 << 48 {
        return Err("origin height exceeds uint48".into());
    }
    authenticate_origin(&words, origin_height, &input.consensus.origin_fallback_keys)?;
    println!("{origin_height}");
    Ok(())
}
