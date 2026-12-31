//! Evaluation of a blob polynomial at any point.
//!
//! The blob holds the values of a polynomial `p` at the 4096th roots of unity, in bit-reversed
//! order. Four neighbours are the values at `w`, `-w`, `iw` and `-iw`. They determine
//! `q(w^4) = sum z^k p_k(w^4)`, where `p(X) = sum X^k p_k(X^4)` for `k < 4`. So one pass over the
//! blob gives a polynomial with a quarter of the values and `q(z^4) = p(z)`. Six passes leave one
//! value. There are no divisions, so `z` can also be a root of unity.

// A call costs the guest more than the few instructions of these functions.
#![allow(clippy::inline_always)]

use self::field::Factor;
use alloy_primitives::{U256, uint};

/// Field elements of a blob.
const LEN: usize = 4096;

/// Order of the BLS12-381 scalar field.
const MODULUS: U256 =
    uint!(0x73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000001_U256);
const TWICE_MODULUS: U256 =
    uint!(0xe7db4ea6533afa906673b0101343b00aa77b4805fffcb7fdfffffffe00000002_U256);
/// `1 / ROOT` for the primitive 4096th root of unity `ROOT` of the KZG setup.
const INVERSE_ROOT: U256 =
    uint!(0x391b2856c609b4784ae25ffab9dc59865046d17864183203961a252dd8543362_U256);
/// `1 / 4096`.
const INVERSE_LEN: U256 =
    uint!(0x73e66878b46ae3705eb6a46a89213de7d3686828bfce5c19400fffff00100001_U256);

/// Reduces any word to a canonical field element.
pub(super) fn reduce(mut value: U256) -> U256 {
    while value >= MODULUS {
        value = value.wrapping_sub(MODULUS);
    }
    value
}

/// Evaluates the polynomial of `blob` at `z`, which is reduced.
///
/// Returns `None` unless `blob` consists of 4096 canonical big-endian field elements.
pub(super) fn evaluate(blob: &[u8], z: U256) -> Option<U256> {
    let (elements, []) = blob.as_chunks::<32>() else {
        return None;
    };
    if elements.len() != LEN {
        return None;
    }

    // `roots[k] = ROOT^-(2^k)`.
    let mut roots = [Factor::new(INVERSE_ROOT); 11];
    for k in 1..roots.len() {
        roots[k] = roots[k - 1].square();
    }
    // The first group under child `r` of a node `level + 1` starts `r * 4^level` groups after the
    // first group of the node. Its `w` differs by this root of unity.
    let steps = core::array::from_fn(|level| {
        let (one, two) = (roots[9 - 2 * level], roots[8 - 2 * level]);
        [one, two, one.times(&two)]
    });
    let tree = Tree {
        elements,
        steps,
        inverse_i: roots[10],
    };
    let (mut value, _) = tree.fold(steps.len(), 0, Factor::new(z))?;
    Factor::new(INVERSE_LEN).mul_assign(&mut value);
    Some(value)
}

struct Tree<'a> {
    elements: &'a [[u8; 32]],
    steps: [[Factor; 3]; 5],
    inverse_i: Factor,
}

impl Tree<'_> {
    /// Folds the `4^(level + 1)` elements from `start` into one value.
    ///
    /// `ratio` is `z / w` for the first four of them. The second result is the ratio of the last
    /// step, `(z / w)^(4^level)`.
    fn fold(&self, level: usize, start: usize, ratio: Factor) -> Option<(U256, Factor)> {
        let Some(below) = level.checked_sub(1) else {
            let mut values = [U256::ZERO; 4];
            for (value, element) in values.iter_mut().zip(&self.elements[start..start + 4]) {
                *value = read_element(element);
                if *value >= MODULUS {
                    return None;
                }
            }
            return Some((self.step(values, &ratio), ratio));
        };
        let size = 4 << (2 * below);
        let (first, first_ratio) = self.fold(below, start, ratio)?;
        let mut values = [first; 4];
        for (child, root) in (1..4).zip(&self.steps[below]) {
            (values[child], _) = self.fold(below, start + child * size, ratio.times(root))?;
        }
        let ratio = first_ratio.square().square();
        Some((self.step(values, &ratio), ratio))
    }

    /// Four times `q(w^4)` for the values of `p` at `w`, `-w`, `iw` and `-iw`.
    fn step(&self, [a, b, c, d]: [U256; 4], ratio: &Factor) -> U256 {
        let (sum, difference) = (add(a, b), sub(a, b));
        let (sum_i, mut difference_i) = (add(c, d), sub(c, d));
        self.inverse_i.mul_assign(&mut difference_i);

        let mut value = sub(difference, difference_i);
        ratio.mul_assign(&mut value);
        value = add(value, sub(sum, sum_i));
        ratio.mul_assign(&mut value);
        value = add(value, add(difference, difference_i));
        ratio.mul_assign(&mut value);
        add(value, add(sum, sum_i))
    }
}

/// Reads a big-endian word.
///
/// The zkVM has no instruction for byte swaps. One load and one store for each byte cost half as
/// much as swapping the bytes of a limb with shifts and masks.
#[inline(always)]
fn read_element(bytes: &[u8; 32]) -> U256 {
    let mut word = [0; 32];
    for (i, target) in word.iter_mut().rev().enumerate() {
        // SAFETY: `i < 32`. A volatile read keeps the compiler from merging the bytes.
        #[allow(unsafe_code)]
        unsafe {
            *target = bytes.as_ptr().add(i).read_volatile();
        }
    }
    U256::from_le_bytes(word)
}

/// `a + b` in the field. Operands and result are any representatives below `2^256`.
#[inline(always)]
const fn add(a: U256, b: U256) -> U256 {
    let (mut sum, mut overflow) = a.overflowing_add(b);
    while overflow {
        let borrow;
        (sum, borrow) = sum.overflowing_sub(TWICE_MODULUS);
        overflow = !borrow;
    }
    sum
}

/// `a - b` in the field. Operands and result are any representatives below `2^256`.
#[inline(always)]
const fn sub(a: U256, b: U256) -> U256 {
    let (mut difference, mut underflow) = a.overflowing_sub(b);
    while underflow {
        let carry;
        (difference, carry) = difference.overflowing_add(TWICE_MODULUS);
        underflow = !carry;
    }
    difference
}

/// Multiplication with the SP1 `uint256` precompile.
#[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
mod field {
    use super::{MODULUS, U256};

    /// A canonical field element and the modulus, as the precompile reads them.
    #[derive(Clone, Copy)]
    #[repr(C)]
    pub(super) struct Factor {
        value: U256,
        modulus: U256,
    }

    impl Factor {
        #[inline(always)]
        pub(super) const fn new(value: U256) -> Self {
            Self {
                value,
                modulus: MODULUS,
            }
        }

        /// `value * self` for any `value` below `2^256`. The result is canonical.
        #[inline(always)]
        pub(super) fn mul_assign(&self, value: &mut U256) {
            const UINT256_MUL: u64 = 0x0001_011D;
            // SAFETY: The precompile reads 64 bytes at `a1` and updates the 32 bytes at `a0`. Both
            // are aligned. The quotient fits in 256 bits because `self.value` is reduced.
            #[allow(unsafe_code)]
            unsafe {
                core::arch::asm!(
                    "ecall",
                    in("t0") UINT256_MUL,
                    in("a0") value,
                    in("a1") self,
                    options(nostack, preserves_flags),
                );
            }
        }

        #[inline(always)]
        pub(super) fn times(&self, other: &Self) -> Self {
            let mut product = *self;
            other.mul_assign(&mut product.value);
            product
        }

        #[inline(always)]
        pub(super) fn square(&self) -> Self {
            self.times(self)
        }
    }
}

/// Montgomery multiplication.
#[cfg(not(all(target_os = "zkvm", target_arch = "riscv64")))]
mod field {
    use super::{MODULUS, U256, reduce, uint};

    /// `2^512` in the field.
    const R2: U256 = uint!(0x0748d9d99f59ff1105d314967254398f2b6cedcb87925c23c999e990f3f29c6d_U256);
    /// `-1 / MODULUS` modulo `2^64`.
    const INVERSE: u64 = 0xffff_fffe_ffff_ffff;

    /// `value * 2^256` in the field, so that a Montgomery product with it is a plain product.
    #[derive(Clone, Copy)]
    pub(super) struct Factor(U256);

    impl Factor {
        pub(super) fn new(value: U256) -> Self {
            Self(value.mul_redc(R2, MODULUS, INVERSE))
        }

        /// `value * self` for any `value` below `2^256`. The result is canonical.
        pub(super) fn mul_assign(&self, value: &mut U256) {
            *value = reduce(*value).mul_redc(self.0, MODULUS, INVERSE);
        }

        pub(super) fn times(&self, other: &Self) -> Self {
            Self(self.0.mul_redc(other.0, MODULUS, INVERSE))
        }

        pub(super) fn square(&self) -> Self {
            Self(self.0.square_redc(MODULUS, INVERSE))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kzg_rs::{
        Blob,
        kzg_proof::{evaluate_polynomial_in_evaluation_form, scalar_from_bytes_unchecked},
    };

    fn random_words(seed: u8) -> impl Iterator<Item = U256> {
        let mut state = alloy_primitives::B256::repeat_byte(seed);
        core::iter::from_fn(move || {
            state = alloy_primitives::keccak256(state);
            Some(U256::from_be_bytes(state.0))
        })
    }

    fn to_blob(values: impl Iterator<Item = U256>) -> Vec<u8> {
        values
            .take(LEN)
            .flat_map(|v| v.to_be_bytes::<32>())
            .collect()
    }

    fn reference(blob: &[u8], z: U256) -> [u8; 32] {
        let polynomial = Blob::from_slice(blob).unwrap().as_polynomial().unwrap();
        let mut value = evaluate_polynomial_in_evaluation_form(
            polynomial,
            scalar_from_bytes_unchecked(z.to_be_bytes()),
            &kzg_rs::get_kzg_settings(),
        )
        .unwrap()
        .to_bytes();
        value.reverse();
        value
    }

    #[test]
    fn matches_the_barycentric_formula() {
        let max = MODULUS - U256::ONE;
        let blobs = [
            to_blob(random_words(1).map(reduce)),
            to_blob(random_words(2).map(|v| v >> 250)),
            // The largest and smallest elements in all positions of a step.
            to_blob(random_words(3).map(|v| if v.bit(0) { max } else { U256::ZERO })),
            to_blob(core::iter::repeat(max)),
            to_blob(core::iter::repeat(U256::ZERO)),
        ];
        let roots = kzg_rs::get_roots_of_unity();
        let root = |i: usize| {
            let mut bytes = roots[i].to_bytes();
            bytes.reverse();
            U256::from_be_bytes(bytes)
        };
        let points = [U256::ZERO, U256::ONE, max]
            .into_iter()
            .chain([0, 1, 2, 3, 4, 5, 1023, 2048, 4095].map(root))
            .chain(random_words(4).map(reduce).take(8));
        for z in points {
            for (i, blob) in blobs.iter().enumerate() {
                let value = evaluate(blob, z).unwrap();
                assert_eq!(
                    value.to_be_bytes::<32>(),
                    reference(blob, z),
                    "blob {i}, z {z}"
                );
            }
        }
    }

    #[test]
    fn a_root_of_unity_selects_its_element() {
        let blob = to_blob(random_words(5).map(reduce));
        for (i, root) in kzg_rs::get_roots_of_unity().iter().enumerate().step_by(97) {
            let mut z = root.to_bytes();
            z.reverse();
            let value = evaluate(&blob, U256::from_be_bytes(z)).unwrap();
            assert_eq!(value.to_be_bytes::<32>(), blob[32 * i..32 * i + 32]);
        }
    }

    #[test]
    fn rejects_malformed_blobs() {
        let blob = to_blob(core::iter::repeat(MODULUS - U256::ONE));
        assert!(evaluate(&blob, U256::ONE).is_some());
        for i in [0, 1, 2, 3, 4, 2047, LEN - 1] {
            for value in [MODULUS, MODULUS + U256::ONE, U256::MAX] {
                let mut blob = blob.clone();
                blob[32 * i..32 * i + 32].copy_from_slice(&value.to_be_bytes::<32>());
                assert!(evaluate(&blob, U256::ONE).is_none());
            }
        }
        for len in [0, 31, 32, blob.len() - 32, blob.len() - 1] {
            assert!(evaluate(&blob[..len], U256::ONE).is_none());
        }
        assert!(evaluate(&[blob, vec![0; 32]].concat(), U256::ONE).is_none());
    }

    #[test]
    fn loose_operations_keep_the_residue() {
        let mut words: Vec<U256> = random_words(6).take(40).collect();
        for near in [U256::ZERO, MODULUS, TWICE_MODULUS, U256::MAX] {
            words.extend([
                near.wrapping_sub(U256::ONE),
                near,
                near.wrapping_add(U256::ONE),
            ]);
        }
        for &a in &words {
            for &b in &words {
                let (x, y) = (reduce(a), reduce(b));
                assert_eq!(reduce(add(a, b)), x.add_mod(y, MODULUS));
                assert_eq!(reduce(sub(a, b)), x.add_mod(MODULUS - y, MODULUS));
                let mut product = a;
                Factor::new(y).mul_assign(&mut product);
                assert_eq!(product, x.mul_mod(y, MODULUS));
            }
        }
    }
}
