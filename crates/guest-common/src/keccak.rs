//! Keccak-256 sponge for zkVM guests that supply the permutation themselves.

const RATE: usize = 136;

/// One rate-sized block at word alignment, so that reading a lane is a single aligned load.
#[repr(C, align(8))]
struct Block([u8; RATE]);

/// Keccak-256 of `input`, with `permute` applying Keccak-f[1600] to the state.
///
/// Read aligned full blocks directly. Unaligned input still uses an aligned
/// scratch block so the guest never performs an unaligned word load.
#[must_use]
pub fn keccak256_with(input: &[u8], mut permute: impl FnMut(&mut [u64; 25])) -> [u8; 32] {
    let mut state = [0u64; 25];
    let mut block = Block([0; RATE]);

    let (full_blocks, rest) = input.as_chunks::<RATE>();
    if input.as_ptr().cast::<Block>().is_aligned() {
        // SAFETY: each Block covers exactly 136 initialized bytes, and we verified
        // the alignment. All bit patterns are valid and the borrow stays read-only.
        #[allow(unsafe_code)]
        let aligned = unsafe {
            core::slice::from_raw_parts(input.as_ptr().cast::<Block>(), full_blocks.len())
        };
        for full in aligned {
            absorb(&mut state, full);
            permute(&mut state);
        }
    } else {
        for full in full_blocks {
            block.0 = *full;
            absorb(&mut state, &block);
            permute(&mut state);
        }
    }
    block.0[..rest.len()].copy_from_slice(rest);
    block.0[rest.len()..].fill(0);
    block.0[rest.len()] ^= 0x01;
    block.0[RATE - 1] ^= 0x80;
    absorb(&mut state, &block);
    permute(&mut state);

    let mut hash = [0u8; 32];
    for (bytes, lane) in hash.as_chunks_mut::<8>().0.iter_mut().zip(state) {
        *bytes = lane.to_le_bytes();
    }
    hash
}

fn absorb(state: &mut [u64; 25], block: &Block) {
    for (lane, bytes) in state.iter_mut().zip(block.0.as_chunks::<8>().0) {
        *lane ^= u64::from_le_bytes(*bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::{keccak256_with, RATE};
    use alloy_primitives::{hex, keccak256};

    #[test]
    fn hashes_the_empty_input() {
        assert_eq!(
            keccak256_with(&[], ::keccak::f1600),
            hex!("c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470")
        );
    }

    #[test]
    fn matches_the_reference_at_every_length_and_alignment() {
        let data = (0..4 * RATE as u32 + 16)
            .map(|index| (index.wrapping_mul(0x9e37_79b9) >> 13) as u8)
            .collect::<Vec<_>>();

        for start in 0..8 {
            for len in 0..=4 * RATE + 8 {
                let input = &data[start..start + len];
                assert_eq!(
                    keccak256_with(input, ::keccak::f1600),
                    keccak256(input).0,
                    "start {start} len {len}"
                );
            }
        }
    }
}

#[cfg(test)]
#[test]
fn matches_large_inputs() {
    let bytes: Vec<u8> = (0..=65544_u32)
        .map(|i| i.wrapping_mul(0x9e37_79b9).to_be_bytes()[0])
        .collect();
    for start in 0..8 {
        for n in [16319, 16320, 16321, 24576, 28671, 28672, 28673, 65536] {
            let raw = &bytes[start..start + n];
            assert_eq!(
                keccak256_with(raw, ::keccak::f1600),
                alloy_primitives::keccak256(raw).0
            );
        }
    }
}
