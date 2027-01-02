//! Keccak-256 sponge for zkVM guests that supply the permutation themselves.

const RATE: usize = 136;
const LANES: usize = RATE / 8;

/// Keccak-256 of `input`, with `permute` applying Keccak-f[1600] to the state.
///
/// The sponge reads the input in aligned 64-bit words, wherever it starts, and pads inside the
/// state. It copies no block.
#[must_use]
pub fn keccak256_with(input: &[u8], permute: impl FnMut(&mut [u64; 25])) -> [u8; 32] {
    // Bytes before the first aligned word.
    let head = (input.as_ptr() as usize).wrapping_neg() % 8;
    let state = if let Some((head, rest)) = input.split_at_checked(head) {
        let (words, tail) = rest.as_chunks::<8>();
        // SAFETY: Eight bytes have the size of a word, `rest` starts at an aligned one, and every
        // bit pattern is a valid word.
        #[allow(unsafe_code)]
        let words =
            unsafe { core::slice::from_raw_parts(words.as_ptr().cast::<u64>(), words.len()) };
        if head.is_empty() {
            sponge::<true>(head, words, tail, permute)
        } else {
            sponge::<false>(head, words, tail, permute)
        }
    } else {
        sponge::<true>(&[], &[], input, permute)
    };
    let mut hash = [0u8; 32];
    for (bytes, lane) in hash.as_chunks_mut::<8>().0.iter_mut().zip(state) {
        *bytes = lane.to_le_bytes();
    }
    hash
}

/// The final state for `head`, `words` and `tail` in this order. `head` and `tail` have fewer than 8
/// bytes. `ALIGNED` states that `head` is empty.
#[inline(always)]
fn sponge<const ALIGNED: bool>(
    head: &[u8],
    words: &[u64],
    tail: &[u8],
    mut permute: impl FnMut(&mut [u64; 25]),
) -> [u64; 25] {
    // The input bytes that no lane holds yet, at most 7 of them.
    let mut carry = little_endian(head);
    let shift = 8 * head.len() as u32;
    let mut lane = |word: u64| {
        let word = u64::from_le(word);
        if ALIGNED {
            return word;
        }
        let lane = carry | word << shift;
        carry = word >> (64 - shift);
        lane
    };

    let (blocks, words) = words.as_chunks::<LANES>();
    let mut blocks = blocks.iter();
    let mut state = if let Some(block) = blocks.next() {
        let mut state = new_state(|at| block.get(at).map_or(0, |&word| lane(word)));
        permute(&mut state);
        state
    } else {
        new_state(|_| 0)
    };
    for block in blocks {
        for (state, &word) in state.iter_mut().zip(block) {
            *state ^= lane(word);
        }
        permute(&mut state);
    }
    for (state, &word) in state.iter_mut().zip(words) {
        *state ^= lane(word);
    }

    let mut at = words.len();
    let mut last = little_endian(tail);
    let mut len = tail.len();
    if !ALIGNED {
        let bytes = last;
        last = carry | bytes << shift;
        len += head.len();
        if len >= 8 {
            state[at] ^= last;
            at += 1;
            if at == LANES {
                permute(&mut state);
                at = 0;
            }
            last = bytes >> (64 - shift);
            len -= 8;
        }
    }
    state[at] ^= last | 1 << (8 * len);
    state[LANES - 1] ^= 1 << 63;
    permute(&mut state);
    state
}

/// Volatile stores keep the compiler from calling `memcpy` or `memset` here. In a zkVM those calls
/// cost more than the stores.
#[inline(always)]
fn new_state(mut lane: impl FnMut(usize) -> u64) -> [u64; 25] {
    let mut state = core::mem::MaybeUninit::<[u64; 25]>::uninit();
    let lanes = state.as_mut_ptr().cast::<u64>();
    for at in 0..25 {
        // SAFETY: `at` is a lane of the state, and the loop writes all of them.
        #[allow(unsafe_code)]
        unsafe {
            lanes.add(at).write_volatile(lane(at));
        }
    }
    // SAFETY: Every lane was written.
    #[allow(unsafe_code)]
    unsafe {
        state.assume_init()
    }
}

/// Up to seven bytes as the low bytes of a word.
#[inline(always)]
fn little_endian(bytes: &[u8]) -> u64 {
    debug_assert!(bytes.len() < 8);
    bytes
        .iter()
        .rfold(0, |word, &byte| word << 8 | u64::from(byte))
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
