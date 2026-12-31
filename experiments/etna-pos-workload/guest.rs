#![no_main]

#[path = "../../guests/sp1/src/crypto.rs"]
mod crypto;
mod modes;
#[path = "../../guests/sp1/src/sys.rs"]
mod sys;

sp1_zkvm::entrypoint!(main);

fn main() {
    println!("cycle-tracker-report-start: etna_setup");
    crypto::install_guest_crypto();
    let mode = sp1_zkvm::io::read::<u8>();
    let origin_height = sp1_zkvm::io::read::<u64>();
    let max_blocks = usize::try_from(sp1_zkvm::io::read::<u64>()).expect("block budget width");
    let journal = modes::run(mode, origin_height, max_blocks, sp1_zkvm::io::read_vec());
    sp1_zkvm::io::commit_slice(&journal);
}
