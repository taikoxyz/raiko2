//! Local legacy bytecode analysis for the 64-bit SP1 guest.
//! Match revm-bytecode 43's legacy analysis, including its treatment of
//! DUPN, SWAPN and EXCHANGE. The witness supplies no trusted jump data.
use alloy_primitives::{B256, Bytes, keccak256};
use raiko2_primitives::StatelessValidationError;
use reth_revm::bytecode::{JumpTable, opcode};
use reth_revm::state::Bytecode;

// Eight advances per bounds check. Each opcode spans at most PUSH32 and
// its immediate. The scalar tail always sees at least two remaining bytes.
const STEPS: usize = 8;
const TAIL: usize = STEPS * 33 + 2;
const STRIDE: [u8; 256] = {
    let mut t = [1; 256];
    let mut n = 0u8;
    while n < 32 {
        t[opcode::PUSH1 as usize + n as usize] = n + 2;
        n += 1;
    }
    t
};

// One lookback, bounded by the largest program in the packet. Never use a
// supplied jump table. Hash each program independently, including shared pages.
const PAGE: usize = 4096;

pub(super) fn collect(codes: &[Bytes]) -> Result<Vec<(B256, Bytecode)>, StatelessValidationError> {
    let mut entries: Vec<(B256, Bytecode)> = Vec::with_capacity(codes.len());
    let mut carry = Vec::new();
    for frame in codes {
        let Some((header, body)) = frame.split_first_chunk::<4>() else {
            return Err(StatelessValidationError::Custom("missing program size"));
        };
        let n = u32::from_le_bytes(*header) as usize;
        if n > body.len() {
            return Err(StatelessValidationError::Custom("truncated SP1 program"));
        }
        // At least 33 bytes are needed to safely finish PUSH32 plus STOP.
        // Validate every extra byte, including up to seven alignment bytes.
        if body.len() != super::WitnessCodePool::sp1_body_len(n)
            || body[n..].iter().any(|&v| v != 0)
        {
            return Err(StatelessValidationError::Custom(
                "invalid SP1 execution padding",
            ));
        }
        let raw = frame.slice(4..);
        let previous = entries.last().map(|(_, b)| b);
        let bytecode = decode(&raw, n, previous, &mut carry)?;
        entries.push((keccak256(bytecode.original_byte_slice()), bytecode));
    }
    Ok(entries)
}

// With no PUSH1..PUSH32, every remaining byte is an opcode. Test the
// opcode class using each byte's top three bits. The zero-byte test is
// existential only. For JUMPDEST we need an exact, independent bit per lane.
fn simple_word(word: u64) -> Option<u8> {
    const ONE: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = ONE * 0x80;
    const LOW: u64 = ONE * 0x7f;
    let class = (word & (ONE * 0xe0)) ^ (ONE * 0x60);
    if (class.wrapping_sub(ONE) & !class & HIGH) != 0 {
        return None;
    }
    let x = word ^ (ONE * u64::from(opcode::JUMPDEST));
    // Each lane is at most 0x7f + 0x7f. No carry can cross lanes.
    let equal = !(((x & LOW) + LOW) | x) & HIGH;
    Some(((equal >> 7).wrapping_mul(0x0102_0408_1020_4080)).to_be_bytes()[0])
}

// Process independent lanes until the first word with a PUSH. From
// that point on the stride scan handles the rest of this page and its carry.
#[inline(never)]
fn scan_words(words: &[u64], bits: &mut [u8]) -> usize {
    let mut consumed = 0;
    for (word, slot) in words.iter().zip(bits) {
        let Some(mask) = simple_word(u64::from_le(*word)) else {
            break;
        };
        *slot = mask;
        consumed += 8;
    }
    consumed
}

// Leave at least two bytes in the final region for revm's padding decision.
// A PUSH reaching across a page boundary carries up to 32 immediate bytes.
// Equal pages with different incoming carries can have different jump maps.
#[expect(
    clippy::needless_range_loop,
    reason = "The final partial page is one past the carry array"
)]
fn scan(data: &[u8], previous: Option<&Bytecode>, carry: &mut Vec<u8>, bits: &mut [u8]) -> usize {
    let pages = data.len().saturating_sub(34) / PAGE;
    let available = carry.len().min(pages);
    carry.resize(pages, 0);
    let mut old_in = 0;
    let mut pc = 0;
    let start = data.as_ptr();
    // SAFETY: every bit pattern of eight initialized bytes is a u64.
    // Only use aligned words that start at offset 0 of the original slice.
    #[allow(unsafe_code)]
    let (prefix, words, _) = unsafe { data.align_to::<u64>() };
    for page in 0..=pages {
        let begin = page * PAGE;
        let tail = page == pages;
        let end = if tail { data.len() - 2 } else { begin + PAGE };
        if page < available {
            let old_out = usize::from(carry[page]);
            let same_entry = pc == begin + old_in;
            old_in = old_out;
            if same_entry
                && let Some(prior) = previous
                && data[begin..end] == prior.original_byte_slice()[begin..end]
                && let Some(jumps) = prior.legacy_jump_table()
            {
                bits[begin / 8..end / 8].copy_from_slice(&jumps.as_slice()[begin / 8..end / 8]);
                pc = end + old_out;
                continue;
            }
        }
        if prefix.is_empty() && pc == begin {
            let range = begin / 8..end / 8;
            pc += scan_words(&words[range.clone()], &mut bits[range]);
        }
        let mut cursor = start.wrapping_add(pc);
        let stop = start.wrapping_add(end.saturating_sub(STEPS * 33));
        while end >= STEPS * 33 && cursor <= stop {
            for _ in 0..STEPS {
                // SAFETY: one step spans at most 33 bytes. The outer check
                // leaves room for all eight steps within this region.
                #[allow(unsafe_code)]
                let op = unsafe { *cursor };
                if op == opcode::JUMPDEST {
                    let offset = cursor.addr() - start.addr();
                    bits[offset / 8] |= 1 << (offset % 8);
                }
                cursor = cursor.wrapping_add(STRIDE[op as usize] as usize);
            }
        }
        pc = cursor.addr() - start.addr();
        if !tail {
            while pc < end {
                let op = data[pc];
                if op == opcode::JUMPDEST {
                    bits[pc / 8] |= 1 << (pc % 8);
                }
                pc += STRIDE[op as usize] as usize;
            }
            carry[page] = u8::try_from(pc - end).expect("PUSH immediate has at most 32 bytes");
        }
    }
    pc
}

pub(super) fn decode(
    raw: &Bytes,
    n: usize,
    previous: Option<&Bytecode>,
    carry: &mut Vec<u8>,
) -> Result<Bytecode, StatelessValidationError> {
    // Use the reference decoder when there is too little input for even one
    // group, and for the entire reserved prefix (including EIP-7702).
    if n < TAIL || raw[0] == 0xef {
        carry.clear();
        return Bytecode::new_raw_checked(raw.slice(..n))
            .map_err(|_| StatelessValidationError::Custom("invalid witness bytecode"));
    }
    let mut bits = vec![0; n.div_ceil(8)];
    let data = &raw[..n];
    let mut i = scan(data, previous, carry, &mut bits);
    let mut prev = 0;
    let mut last = 0;
    while i < n {
        prev = last;
        last = data[i];
        if last == opcode::JUMPDEST {
            bits[i / 8] |= 1 << (i % 8);
        }
        i += STRIDE[last as usize] as usize;
    }
    let ext = |op: u8| usize::from(op.wrapping_sub(opcode::DUPN) < 3);
    let padding = i - n
        + if last == opcode::STOP {
            ext(prev)
        } else {
            1 + ext(last)
        };
    let padded = raw.slice(..n + padding);
    let jumps = JumpTable::from_slice(&bits, n);
    // SAFETY: bits cover exactly n original bytes, skipping every PUSH immediate.
    // i - n completes any truncated PUSH. The terminal STOP is added after
    // the optional one-byte immediate, including a STOP consumed as data.
    // No input-provided length or jump bit is trusted.
    #[allow(unsafe_code)]
    Ok(unsafe { Bytecode::new_analyzed(padded, n, jumps) })
}

#[cfg(test)]
#[test]
fn word_masks_match_scalar_for_all_byte_lanes() {
    for bitset in 0..=u8::MAX {
        let mut lane = [0x5a; 8];
        for (i, b) in lane.iter_mut().enumerate() {
            if bitset & (1 << i) != 0 {
                *b = opcode::JUMPDEST;
            }
        }
        assert_eq!(simple_word(u64::from_le_bytes(lane)), Some(bitset));
        for i in 0..8 {
            let old = lane[i];
            for b in 0..=u8::MAX {
                lane[i] = b;
                let expected = if (opcode::PUSH1..=opcode::PUSH32).contains(&b) {
                    None
                } else {
                    Some((bitset & !(1 << i)) | (u8::from(b == opcode::JUMPDEST) << i))
                };
                assert_eq!(simple_word(u64::from_le_bytes(lane)), expected);
            }
            lane[i] = old;
        }
    }
}
