//! Memory routines a zkVM guest links in place of its toolchain's byte-at-a-time fallbacks.

const WORD: usize = core::mem::size_of::<u64>();

/// Compares `len` bytes like C `memcmp`, a word at a time once both pointers are aligned.
///
/// The first byte is compared before anything else: unequal inputs such as digests, field elements
/// and curve points mostly differ there, and that answer must not cost the alignment work below.
///
/// Both pointers must be aligned for each word load. An unaligned load can trap in the guest.
///
/// # Safety
///
/// `lhs` and `rhs` must both be valid for reads of `len` bytes.
#[inline]
pub unsafe fn compare_bytes(lhs: *const u8, rhs: *const u8, len: usize) -> i32 {
    if len == 0 {
        return 0;
    }
    if let Some(difference) = byte_difference(lhs, rhs, 0, 1) {
        return difference;
    }
    // Use word equality to skip matching bytes, but preserve byte order on a mismatch.
    if len == 20 && (lhs.addr() | rhs.addr()) & 3 == 0 {
        for at in [0, 4, 8, 12, 16] {
            if lhs.add(at).cast::<u32>().read() != rhs.add(at).cast::<u32>().read() {
                return byte_difference(lhs, rhs, at, at + 4).unwrap_or(0);
            }
        }
        return 0;
    }
    if len == 32 {
        if let Some(difference) = byte_difference(lhs, rhs, 1, 4) {
            return difference;
        }
    }

    let mut offset = 0;
    if lhs.addr() % WORD == rhs.addr() % WORD {
        let head = ((WORD - lhs.addr() % WORD) % WORD).min(len);
        if let Some(difference) = byte_difference(lhs, rhs, 0, head) {
            return difference;
        }
        offset = head;
        while len - offset >= WORD {
            let (left, right) = (lhs.add(offset).cast::<u64>(), rhs.add(offset).cast::<u64>());
            debug_assert!(left.is_aligned() && right.is_aligned());
            if left.read() != right.read() {
                break;
            }
            offset += WORD;
        }
    } else if len >= 2 * WORD {
        // Join the words around each word of `lhs` in `rhs`, which starts between two of them.
        let head = (WORD - lhs.addr() % WORD) % WORD;
        if let Some(difference) = byte_difference(lhs, rhs, 0, head) {
            return difference;
        }
        offset = head;
        let low = (rhs.addr() + offset) % WORD;
        // The first of these words starts before `rhs + offset`.
        let mut next = offset + WORD - low;
        let mut carry = 0;
        for at in (offset..next).rev() {
            carry = carry << 8 | u64::from(*rhs.add(at));
        }
        while next + WORD <= len {
            let word = u64::from_le(rhs.add(next).cast::<u64>().read());
            let right = carry | word << (8 * (WORD - low));
            if u64::from_le(lhs.add(offset).cast::<u64>().read()) != right {
                break;
            }
            carry = word >> (8 * low);
            offset += WORD;
            next += WORD;
        }
    }
    byte_difference(lhs, rhs, offset, len).unwrap_or(0)
}

/// Difference of the first unequal byte pair in `from..to`, as `memcmp` reports it.
#[inline(always)]
unsafe fn byte_difference(lhs: *const u8, rhs: *const u8, from: usize, to: usize) -> Option<i32> {
    (from..to).find_map(|offset| {
        let (left, right) = (*lhs.add(offset), *rhs.add(offset));
        (left != right).then(|| i32::from(left) - i32::from(right))
    })
}

#[cfg(test)]
mod tests {
    use super::{compare_bytes, WORD};

    const MAX_LEN: usize = 40;

    /// Byte pairs that a signed or wrapping comparison orders the wrong way.
    const UNEQUAL_PAIRS: [(u8, u8); 4] = [(0x00, 0xff), (0xff, 0x00), (0x7f, 0x80), (0x80, 0x7f)];

    #[repr(align(8))]
    struct Aligned([u8; 64]);

    fn assert_agrees_with_slice_ordering(lhs: &[u8], rhs: &[u8]) {
        assert_eq!(lhs.len(), rhs.len());
        // SAFETY: both slices are valid for their shared length.
        let difference = unsafe { compare_bytes(lhs.as_ptr(), rhs.as_ptr(), lhs.len()) };
        assert_eq!(difference.cmp(&0), lhs.cmp(rhs));
    }

    #[test]
    fn agrees_with_slice_ordering_at_every_alignment_length_and_difference() {
        for lhs_start in 0..WORD {
            for rhs_start in 0..WORD {
                for len in 0..=MAX_LEN {
                    // The buffers differ outside the compared ranges, so comparing a byte beyond them
                    // changes the result.
                    let (mut lhs, mut rhs) = (Aligned([0x00; 64]), Aligned([0xff; 64]));
                    let lhs = &mut lhs.0[lhs_start..lhs_start + len];
                    let rhs = &mut rhs.0[rhs_start..rhs_start + len];
                    for (index, (left, right)) in lhs.iter_mut().zip(rhs.iter_mut()).enumerate() {
                        *left = (index as u8).wrapping_mul(0x55);
                        *right = *left;
                    }
                    assert_agrees_with_slice_ordering(lhs, rhs);

                    for first in 0..len {
                        for (left, right) in UNEQUAL_PAIRS {
                            let equal = lhs[first];
                            (lhs[first], rhs[first]) = (left, right);
                            assert_agrees_with_slice_ordering(lhs, rhs);

                            // A later difference the other way round must not decide the result.
                            for second in first + 1..len.min(first + WORD) {
                                let equal = lhs[second];
                                (lhs[second], rhs[second]) = (right, left);
                                assert_agrees_with_slice_ordering(lhs, rhs);
                                (lhs[second], rhs[second]) = (equal, equal);
                            }
                            (lhs[first], rhs[first]) = (equal, equal);
                        }
                    }
                }
            }
        }
    }
}
