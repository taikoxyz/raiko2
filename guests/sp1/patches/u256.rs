//! Multiplication, division and modular arithmetic on the SP1 `uint256` precompiles.
//!
//! Each function takes the stack slots of an opcode, deepest word first, and leaves the result in
//! the first one. The words above it are free after the opcode, so they serve as scratch space.
//!
//! Other targets run the same algorithms on `ruint` instead of the precompiles.

use super::i256::{negate_if, sign_mask};
use crate::interpreter::Word;
use core::mem::MaybeUninit;
use sys::{mul_add, mul_mod_raw};

/// `[b, a]` to `a * b`.
#[inline(always)]
pub(super) fn mul(slots: &mut [Word; 2]) {
    let p = slots.as_mut_ptr();
    // SAFETY: Both pointers are inside `slots`.
    unsafe { mul_add(p.add(1), p, &Word::ZERO, p, p.add(1)) }
}

/// `[b, a]` to `a % b`, or zero if `b` is zero.
#[inline(always)]
pub(super) fn rem(slots: &mut [Word; 2]) {
    let [b, a] = *slots;
    // For a zero divisor this computes `0 * a mod 2^256`.
    slots[0] = Word::from(!b.is_zero());
    mul_mod_raw(&mut slots[0], &[a, b]);
}

/// `[b, a]` to the signed `a % b`, or zero if `b` is zero.
#[inline(always)]
pub(super) fn srem([b, a]: &mut [Word; 2]) {
    let sign = sign_mask(a);
    let operands = [negate_if(*a, sign), negate_if(*b, sign_mask(b))];
    *b = Word::from(!operands[1].is_zero());
    mul_mod_raw(b, &operands);
    if sign != 0 {
        *b = b.wrapping_neg();
    }
}

/// `[n, b, a]` to `(a + b) % n`, or zero if `n` is zero.
#[inline(always)]
pub(super) fn add_mod(slots: &mut [Word; 3]) {
    let [n, b, a] = *slots;
    if n.is_zero() {
        return;
    }
    let one_and_n = [Word::ONE, n];
    slots[0] = a;
    mul_mod_raw(&mut slots[0], &one_and_n);
    let (mut sum, carry) = slots[0].overflowing_add(b);
    if carry {
        // `slots[0] < n` and `b < 2^256`, so `sum < n` and `2^256 + sum - n` fits in a word.
        sum = sum.wrapping_sub(n);
    }
    slots[0] = sum;
    mul_mod_raw(&mut slots[0], &one_and_n);
}

/// `[n, b, a]` to `(a * b) % n`, or zero if `n` is zero.
#[inline(always)]
pub(super) fn mul_mod(slots: &mut [Word; 3]) {
    let n = slots[0];
    if n.is_zero() {
        return;
    }
    slots[0] = slots[2];
    slots[2] = n;
    let [x, y_and_n @ ..] = slots;
    // The precompile needs a quotient below 2^256, which `x < n` guarantees.
    if x.as_limbs()[3] >= n.as_limbs()[3] {
        mul_mod_raw(x, &[Word::ONE, n]);
    }
    mul_mod_raw(x, y_and_n);
}

/// `[b, a]` to the signed `a / b`, or zero if `b` is zero.
#[inline(always)]
pub(super) fn sdiv(slots: &mut [Word; 2]) {
    let [b, a] = slots;
    let (a_sign, b_sign) = (sign_mask(a), sign_mask(b));
    // `MIN / -1` and `MIN / 1` need no special case: the unsigned quotient `2^255` is `MIN`.
    if a_sign != 0 {
        *a = a.wrapping_neg();
    }
    if b_sign != 0 {
        *b = b.wrapping_neg();
    }
    div(slots);
    if a_sign != b_sign {
        slots[0] = slots[0].wrapping_neg();
    }
}

/// `[b, a]` to `a / b`, or zero if `b` is zero.
#[inline(never)]
pub(super) fn div(slots: &mut [Word; 2]) {
    let [b, a] = *slots;
    let ([a0, a1, a2, a3], [b0, b1, b2, b3]) = (a.into_limbs(), b.into_limbs());
    let b_high = b1 | b2 | b3;
    if b_high | b0 == 0 {
        return;
    }
    if b_high | a1 | a2 | a3 == 0 {
        slots[0] = Word::from(a0 / b0);
        return;
    }

    let mut remainder = Word::ONE;
    mul_mod_raw(&mut remainder, &[a, b]);

    // Divide `a - remainder` by `b`, which has no remainder. Such a quotient follows from the low
    // limbs up, one multiplication by the inverse of an odd divisor for each limb.
    let difference = a.wrapping_sub(remainder);
    if difference.is_zero() {
        slots[0] = Word::ZERO;
        return;
    }
    let mut rest = MaybeUninit::<[Word; 3]>::uninit();
    let rest = rest.as_mut_ptr().cast::<Word>();
    // SAFETY: `rest` has room for three words.
    unsafe { rest.write(difference) };
    let mut odd = b;
    if b0 & 1 == 0 {
        // Shift the factor `2^k` out of both: `x >> k` is the high word of `x * 2^(256 - k)`.
        let shift = Word::ONE << (256 - b.trailing_zeros());
        // SAFETY: The operands are initialized words. The second word of `rest` and `slots[1]` are
        // free.
        unsafe {
            mul_add(rest, &shift, &Word::ZERO, rest.add(1), rest);
            slots[0] = b;
            let slots = slots.as_mut_ptr();
            mul_add(slots, &shift, &Word::ZERO, slots.add(1), slots);
        }
        odd = slots[0];
    }
    let [o0, o1, o2, o3] = odd.into_limbs();
    // `-odd`. The lowest limb of an odd word is not zero, so the increment does not carry.
    let minus_odd = Word::from_limbs([o0.wrapping_neg(), !o1, !o2, !o3]);
    // Each Newton step doubles the number of correct low bits, from 5 to 80.
    let mut inverse = o0.wrapping_mul(3) ^ 2;
    for _ in 0..4 {
        inverse = inverse.wrapping_mul(2u64.wrapping_sub(o0.wrapping_mul(inverse)));
    }

    let mut quotient = [0; 4];
    let mut digit = Word::ZERO;
    let rest = rest.cast::<u64>();
    for (i, limb) in quotient.iter_mut().enumerate() {
        // SAFETY: The highest access is the high word at limbs 6 to 9 of the 12 in `rest`. Each step
        // reads limbs that the subtraction or an earlier step has written.
        unsafe {
            let rest = rest.add(i);
            *limb = rest.read().wrapping_mul(inverse);
            if i < 3 {
                // Subtract `limb * odd`, which clears the lowest limb of `rest`. The next step
                // starts one limb higher. The limb that this brings in belongs to the high word.
                // It does not matter, because a step needs only the limbs below `2^256`.
                digit.as_limbs_mut()[0] = *limb;
                mul_add(&digit, &minus_odd, rest.cast(), rest.cast(), rest.add(4).cast());
            }
        }
    }
    slots[0] = Word::from_limbs(quotient);
}

#[cfg(target_os = "zkvm")]
mod sys {
    use super::Word;
    use core::arch::asm;

    // The system calls of `sp1_zkvm::syscalls`. Inline calls keep the callers' registers alive,
    // which saves more than the calls cost.
    const UINT256_MUL: u32 = 0x00_01_01_1D;
    const UINT256_MUL_CARRY: u32 = 0x00_01_01_31;

    /// `x = x * y mod m`, where a zero `m` stands for `2^256`. The quotient must be below `2^256`.
    #[inline(always)]
    pub(super) fn mul_mod_raw(x: &mut Word, y_and_m: &[Word; 2]) {
        // SAFETY: The pointers are valid and aligned.
        unsafe {
            asm!("ecall", in("t0") UINT256_MUL, in("a0") x, in("a1") y_and_m, options(nostack));
        }
    }

    /// `low + 2^256 * high = a * b + c`. The operands may overlap the results.
    ///
    /// # Safety
    ///
    /// The first three pointers must be valid for reads and the last two for writes.
    #[inline(always)]
    pub(super) unsafe fn mul_add(
        a: *const Word,
        b: *const Word,
        c: *const Word,
        low: *mut Word,
        high: *mut Word,
    ) {
        unsafe {
            asm!(
                "ecall",
                in("t0") UINT256_MUL_CARRY,
                in("a0") a,
                in("a1") b,
                in("a2") c,
                in("a3") low,
                in("a4") high,
                options(nostack),
            );
        }
    }
}

#[cfg(not(target_os = "zkvm"))]
mod sys {
    use super::Word;
    use alloy_primitives::{U512, Uint};

    pub(super) fn mul_mod_raw(x: &mut Word, [y, m]: &[Word; 2]) {
        let product: U512 = x.widening_mul(*y);
        let modulus = if m.is_zero() { U512::ONE << 256usize } else { U512::from(*m) };
        let (quotient, remainder) = product.div_rem(modulus);
        assert!(quotient < U512::ONE << 256usize, "the precompile cannot prove this quotient");
        *x = remainder.to::<Word>();
    }

    pub(super) unsafe fn mul_add(
        a: *const Word,
        b: *const Word,
        c: *const Word,
        low: *mut Word,
        high: *mut Word,
    ) {
        unsafe {
            let product: Uint<512, 8> = (*a).widening_mul(*b);
            let sum = product + U512::from(*c);
            *low = sum.wrapping_to::<Word>();
            *high = (sum >> 256usize).to::<Word>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::instructions::i256::{i256_div, i256_mod};
    use alloc::vec::Vec;

    /// Words around every limb boundary and power of two, plus pseudorandom words of every length.
    fn words() -> Vec<Word> {
        let mut out = Vec::new();
        for bit in (0..256).step_by(8).chain([1, 63, 65, 127, 129, 191, 193, 254, 255]) {
            let power = Word::ONE << bit;
            out.extend([power, power - Word::ONE, power + Word::ONE]);
            out.extend([power, power - Word::ONE].map(Word::wrapping_neg));
        }
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for bits in (1..=256).step_by(5) {
            let word = Word::from_limbs([next(), next(), next(), next()]);
            out.extend([word >> (256 - bits), word << (256 - bits)]);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    #[test]
    fn two_operands_match_ruint() {
        let words = words();
        for &a in &words {
            for &b in &words {
                let run = |f: fn(&mut [Word; 2])| {
                    let mut slots = [b, a];
                    f(&mut slots);
                    slots[0]
                };
                assert_eq!(run(mul), a.wrapping_mul(b), "{a} * {b}");
                assert_eq!(run(div), a.checked_div(b).unwrap_or_default(), "{a} / {b}");
                assert_eq!(run(rem), a.checked_rem(b).unwrap_or_default(), "{a} % {b}");
                assert_eq!(run(sdiv), i256_div(a, b), "signed {a} / {b}");
                assert_eq!(run(srem), i256_mod(a, b), "signed {a} % {b}");
            }
        }
    }

    #[test]
    fn exact_quotients_match() {
        let words = words();
        for &b in &words {
            for &q in &words {
                // The largest multiple of `b` with this quotient, if there is one, and its
                // neighbors.
                let Some(a) = b.checked_mul(q) else { continue };
                for a in [a, a.wrapping_sub(Word::ONE), a.wrapping_add(Word::ONE)] {
                    let mut slots = [b, a];
                    div(&mut slots);
                    assert_eq!(slots[0], a.checked_div(b).unwrap_or_default(), "{a} / {b}");
                }
            }
        }
    }

    #[test]
    fn three_operands_match_ruint() {
        let words: Vec<_> = words().into_iter().step_by(3).chain([Word::ZERO, Word::MAX]).collect();
        for &a in &words {
            for &b in &words {
                for &n in &words {
                    let run = |f: fn(&mut [Word; 3])| {
                        let mut slots = [n, b, a];
                        f(&mut slots);
                        slots[0]
                    };
                    assert_eq!(run(add_mod), a.add_mod(b, n), "({a} + {b}) % {n}");
                    assert_eq!(run(mul_mod), a.mul_mod(b, n), "({a} * {b}) % {n}");
                }
            }
        }
    }
}
