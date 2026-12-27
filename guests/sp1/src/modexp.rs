//! MODEXP (0x05) on SP1's 256-bit syscalls, with quotients supplied by the prover.
//!
//! One step computes `r = x * y mod m` over `n` limbs of 256 bits, with `B = 2^(256 n)`. The
//! prover supplies `q`. The guest computes `t = x * y + q * (B - m)` exactly and accepts only if
//! the high half of `t` equals `q`. Then `x * y = q * m + r`, where `r` is the low half of `t`, so
//! `r` is congruent to `x * y` modulo `m` for any accepted `q`. An intermediate `r` may be `m` or
//! more. The final one is compared with `m`, which leaves exactly one accepted result.

use alloy_primitives::ruint::algorithms::{addmul, cmp, div};

type Limb = [u64; 4];

/// `(base ^ exp) mod modulus` in big-endian, at most as long as `modulus`. Empty for a modulus of 0 or 1.
pub(super) fn modexp(base: &[u8], exp: &[u8], modulus: &[u8]) -> Vec<u8> {
    modexp_with(base, exp, modulus, |compute| hinted(compute))
}

/// `source` supplies the quotients and is not trusted. An honest one returns what its argument
/// computes.
pub(super) fn modexp_with<H: AsRef<[Limb]>>(
    base: &[u8],
    exp: &[u8],
    modulus: &[u8],
    source: impl FnOnce(&dyn Fn() -> Vec<Limb>) -> H,
) -> Vec<u8> {
    let (base, exp, modulus) = (trim(base), trim(exp), trim(modulus));
    if modulus.is_empty() || modulus == [1] {
        return Vec::new();
    }
    if exp.is_empty() {
        return vec![1];
    }
    let reduce = (base.len(), base) >= (modulus.len(), modulus);
    if exp == [1] && !reduce {
        return base.to_vec();
    }

    let n = base.len().max(modulus.len()).div_ceil(32);
    if n == 1 {
        return modexp_one_limb(base, exp, modulus, reduce);
    }
    let plan = Plan::new(exp, reduce);
    let mut arena = vec![[0u64; 4]; (plan.slots() + 3) * n];
    let (slots, rest) = arena.split_at_mut(plan.slots() * n);
    let (m, rest) = rest.split_at_mut(n);
    let (neg, high) = rest.split_at_mut(n);
    read_be(modulus, m);
    negate(m, neg);
    if reduce {
        read_be(base, &mut slots[plan.acc * n..][..n]);
        slots[(plan.acc + 1) * n][0] = 1;
    } else {
        read_be(base, &mut slots[..n]);
    }

    let hints = source(&|| quotients(&plan.steps, slots, m));
    let hints = hints.as_ref();
    if hints.len() != plan.steps.len() * n {
        reject();
    }
    // A constant limb count lets the compiler unroll the costliest size per unit of gas.
    if n == 2 {
        replay(2, &plan, slots, neg, high, hints);
    } else {
        replay(n, &plan, slots, neg, high, hints);
    }

    let result = slots[plan.last * n..][..n].as_flattened();
    if cmp(result, m.as_flattened()).is_ge() {
        reject();
    }
    write_be(result, modulus.len())
}

/// Base and modulus of at most 32 bytes take one modular multiplication syscall per step and no
/// hints. The syscall holds its quotient in 256 bits, so the base is first reduced in software.
fn modexp_one_limb(base: &[u8], exp: &[u8], modulus: &[u8], reduce: bool) -> Vec<u8> {
    let plan = Plan::new(exp, false);
    let mut slots = [[0u64; 4]; MAX_SLOTS];
    let mut y_and_m = [[0u64; 4]; 2];
    read_be(base, &mut slots[..1]);
    read_be(modulus, &mut y_and_m[1..]);
    if reduce {
        let mut rest = y_and_m[1];
        div(&mut slots[0], &mut rest);
        slots[0] = rest;
    }
    for step in &plan.steps {
        y_and_m[0] = slots[step.y as usize];
        slots[step.dst as usize] = slots[step.x as usize];
        mul_mod_256(&mut slots[step.dst as usize], &y_and_m);
    }
    write_be(&slots[plan.last], modulus.len())
}

/// Runs and checks every step on operands of `n` limbs.
#[inline(always)]
fn replay(
    n: usize,
    plan: &Plan,
    slots: &mut [Limb],
    neg: &[Limb],
    high: &mut [Limb],
    hints: &[Limb],
) {
    assert!(slots.len() == plan.slots() * n && neg.len() == n && high.len() == n);
    let slots = slots.as_mut_ptr();
    let mut scratch = Scratch::default();
    for (step, q) in plan.steps.iter().zip(hints.chunks_exact(n)) {
        // SAFETY: every slot number is below `plan.slots()`, and `dst` differs from `x` and `y`.
        let ok = unsafe {
            mul_mod(
                n,
                slots.add(step.x as usize * n),
                slots.add(step.y as usize * n),
                q.as_ptr(),
                neg.as_ptr(),
                slots.add(step.dst as usize * n),
                high.as_mut_ptr(),
                &mut scratch,
            )
        };
        if !ok {
            reject();
        }
    }
}

/// Syscall operands outside the slots. `zero` stays 0, and only the lowest word of `small` is set.
#[derive(Default)]
struct Scratch {
    h1: Limb,
    h2: Limb,
    carry: Limb,
    small: Limb,
    zero: Limb,
}

/// Computes `t = x * y + q * neg` column by column: the low `n` limbs go to `r`, the high `n` limbs
/// to `high`. True when `high == q` and `t < B^2`.
///
/// # Safety
/// `x`, `y`, `q`, `neg` are readable and `r`, `high` writable for `n` limbs; `r` and `high` overlap
/// nothing else.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn mul_mod(
    n: usize,
    x: *const Limb,
    y: *const Limb,
    q: *const Limb,
    neg: *const Limb,
    r: *mut Limb,
    high: *mut Limb,
    s: &mut Scratch,
) -> bool {
    let out = move |k: usize| if k < n { r.add(k) } else { high.add(k - n) };
    // Carries out of the additions of one column, due two limbs above it.
    let mut pending = 0;
    let mut start: *const Limb = &s.zero;
    for k in 0..2 * n - 1 {
        let (lo, hi) = (out(k), out(k + 1));
        s.small[0] = pending;
        pending = 0;
        let mut sum: *const Limb = &s.small;
        for i in k.saturating_sub(n - 1)..=k.min(n - 1) {
            mul_add(x.add(i), y.add(k - i), start, lo, &mut s.h1);
            mul_add(q.add(i), neg.add(k - i), lo, lo, &mut s.h2);
            add3(sum, &s.h1, &s.h2, hi, &mut s.carry);
            pending += s.carry[0];
            sum = hi;
            start = lo;
        }
        start = hi;
    }
    let mut diff = pending;
    for i in 0..n {
        for w in 0..4 {
            diff |= (*high.add(i))[w] ^ (*q.add(i))[w];
        }
    }
    diff == 0
}

/// One modular multiplication between numbered slots: `dst = x * y mod m`.
struct Step {
    dst: u8,
    x: u8,
    y: u8,
}

/// Sliding-window exponentiation. Slots `0..acc` hold the odd powers of the base. Slots `acc` and
/// `acc + 1` alternate as the accumulator.
struct Plan {
    steps: Vec<Step>,
    acc: usize,
    /// Slot of the result after the last step.
    last: usize,
}

/// Slots of the widest window.
const MAX_SLOTS: usize = (1 << 4) + 2;

impl Plan {
    /// `exp` has a nonzero first byte. With `reduce` the first step multiplies slot `acc`, the
    /// base, by slot `acc + 1`, the number 1, to put the reduced base into slot 0.
    fn new(exp: &[u8], reduce: bool) -> Self {
        let bits = 8 * exp.len() - exp[0].leading_zeros() as usize;
        let window = match bits {
            0..=5 => 1,
            6..=13 => 2,
            14..=49 => 3,
            50..=161 => 4,
            _ => 5,
        };
        let acc = 1usize << (window - 1);
        let mut steps = Vec::with_capacity(acc + bits + bits / window + 2);
        let mut mul = |dst: usize, x: usize, y: usize| {
            steps.push(Step {
                dst: dst as u8,
                x: x as u8,
                y: y as u8,
            });
        };
        if reduce {
            mul(0, acc, acc + 1);
        }
        if acc > 1 {
            mul(acc, 0, 0);
            for i in 1..acc {
                mul(i, i - 1, acc);
            }
        }

        let bit = |i: usize| (exp[exp.len() - 1 - i / 8] >> (i % 8)) as usize & 1;
        let (mut last, mut left) = (usize::MAX, bits);
        while left > 0 {
            // The next window ends at the lowest set bit within reach.
            let (mut value, mut take) = (bit(left - 1), 1);
            if value == 1 {
                let mut seen = 1;
                for len in 2..=window.min(left) {
                    seen = 2 * seen + bit(left - len);
                    if seen & 1 == 1 {
                        (value, take) = (seen, len);
                    }
                }
            }
            left -= take;
            if last == usize::MAX {
                last = value >> 1;
                continue;
            }
            let mut advance = |y: Option<usize>| {
                let to = if last == acc { acc + 1 } else { acc };
                mul(to, last, y.unwrap_or(last));
                last = to;
            };
            for _ in 0..take {
                advance(None);
            }
            if value != 0 {
                advance(Some(value >> 1));
            }
        }
        Self { steps, acc, last }
    }

    fn slots(&self) -> usize {
        self.acc + 2
    }
}

/// The honest quotient of every step.
fn quotients(steps: &[Step], slots: &[Limb], m: &[Limb]) -> Vec<Limb> {
    let w = 4 * m.len();
    let mut slots = slots.as_flattened().to_vec();
    let mut out = Vec::with_capacity(steps.len() * m.len());
    for step in steps {
        let mut t = vec![0u64; 2 * w];
        addmul(
            &mut t,
            &slots[step.x as usize * w..][..w],
            &slots[step.y as usize * w..][..w],
        );
        let r = &mut slots[step.dst as usize * w..][..w];
        r.copy_from_slice(m.as_flattened());
        div(&mut t, r);
        out.extend_from_slice(t[..w].as_chunks::<4>().0);
    }
    out
}

fn trim(bytes: &[u8]) -> &[u8] {
    let zeros = bytes.iter().take_while(|b| **b == 0).count();
    &bytes[zeros..]
}

fn read_be(bytes: &[u8], out: &mut [Limb]) {
    let join = |v: u64, b: &u8| v << 8 | u64::from(*b);
    let mut words = out.as_flattened_mut().iter_mut();
    let mut chunks = bytes.rchunks_exact(8);
    // `words` is second, so `zip` drops no word when the chunks run out.
    for (chunk, word) in chunks.by_ref().zip(&mut words) {
        // `from_be_bytes` takes twice as many instructions on this target.
        let chunk: &[u8; 8] = chunk.try_into().unwrap();
        *word = chunk.iter().fold(0, join);
    }
    if let Some(word) = words.next() {
        *word = chunks.remainder().iter().fold(0, join);
    }
}

fn write_be(words: &[u64], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    for (word, chunk) in words.iter().zip(out.rchunks_mut(8)) {
        for (i, byte) in chunk.iter_mut().rev().enumerate() {
            *byte = (word >> (8 * i)) as u8;
        }
    }
    out
}

/// `out = B - value` for a nonzero value.
fn negate(value: &[Limb], out: &mut [Limb]) {
    let mut carry = true;
    for (o, v) in out.as_flattened_mut().iter_mut().zip(value.as_flattened()) {
        (*o, carry) = (!v).overflowing_add(carry as u64);
    }
}

#[cfg(not(target_os = "zkvm"))]
use host::{add3, hinted, mul_add, mul_mod_256, reject};
#[cfg(target_os = "zkvm")]
use zkvm::{add3, hinted, mul_add, mul_mod_256, reject};

#[cfg(target_os = "zkvm")]
mod zkvm {
    use super::Limb;
    use sp1_zkvm::syscalls::{
        syscall_uint256_add_with_carry, syscall_uint256_mul_with_carry, syscall_uint256_mulmod,
    };

    /// `a * b + c = lo + 2^256 hi`.
    #[inline(always)]
    pub(super) unsafe fn mul_add(
        a: *const Limb,
        b: *const Limb,
        c: *const Limb,
        lo: *mut Limb,
        hi: *mut Limb,
    ) {
        syscall_uint256_mul_with_carry(a, b, c, lo, hi);
    }

    /// `a + b + c = lo + 2^256 hi`.
    #[inline(always)]
    pub(super) unsafe fn add3(
        a: *const Limb,
        b: *const Limb,
        c: *const Limb,
        lo: *mut Limb,
        hi: *mut Limb,
    ) {
        syscall_uint256_add_with_carry(a, b, c, lo, hi);
    }

    /// `x = x * y mod m` for `x` and `y` below `m`.
    #[inline(always)]
    pub(super) fn mul_mod_256(x: &mut Limb, y_and_m: &[Limb; 2]) {
        syscall_uint256_mulmod(x, y_and_m.as_ptr());
    }

    /// Runs `compute` outside the proof and returns its result as untrusted input.
    pub(super) fn hinted(compute: &dyn Fn() -> Vec<Limb>) -> &'static [Limb] {
        sp1_zkvm::lib::unconstrained! {
            let limbs = compute();
            // SAFETY: a limb is 32 initialized bytes without padding.
            let bytes = unsafe { core::slice::from_raw_parts(limbs.as_ptr().cast::<u8>(), 32 * limbs.len()) };
            sp1_zkvm::io::hint_slice(bytes);
        }
        let bytes = sp1_zkvm::io::read_vec().leak();
        if bytes.len() % 32 != 0 {
            reject();
        }
        // SAFETY: SP1 returns input in 8-byte aligned memory, and any bytes form a valid limb.
        unsafe { core::slice::from_raw_parts(bytes.as_ptr().cast(), bytes.len() / 32) }
    }

    #[cold]
    pub(super) fn reject() -> ! {
        sp1_zkvm::lib::halt_invalid_hint()
    }
}

#[cfg(not(target_os = "zkvm"))]
mod host {
    use super::{addmul, cmp, div, Limb};

    pub(super) unsafe fn mul_add(
        a: *const Limb,
        b: *const Limb,
        c: *const Limb,
        lo: *mut Limb,
        hi: *mut Limb,
    ) {
        let mut t = [0u64; 8];
        t[..4].copy_from_slice(&*c);
        addmul(&mut t, &*a, &*b);
        (*lo).copy_from_slice(&t[..4]);
        (*hi).copy_from_slice(&t[4..]);
    }

    pub(super) unsafe fn add3(
        a: *const Limb,
        b: *const Limb,
        c: *const Limb,
        lo: *mut Limb,
        hi: *mut Limb,
    ) {
        let (mut out, mut carry) = ([0u64; 4], 0u128);
        for (w, word) in out.iter_mut().enumerate() {
            carry += u128::from((*a)[w]) + u128::from((*b)[w]) + u128::from((*c)[w]);
            *word = carry as u64;
            carry >>= 64;
        }
        *lo = out;
        *hi = [carry as u64, 0, 0, 0];
    }

    pub(super) fn mul_mod_256(x: &mut Limb, [y, m]: &[Limb; 2]) {
        assert!(cmp(x, m).is_lt() && cmp(y, m).is_lt());
        let (mut t, mut r) = ([0u64; 8], *m);
        addmul(&mut t, x, y);
        div(&mut t, &mut r);
        *x = r;
    }

    pub(super) fn hinted(compute: &dyn Fn() -> Vec<Limb>) -> Vec<Limb> {
        compute()
    }

    #[cold]
    pub(super) fn reject() -> ! {
        panic!("invalid prover hint")
    }
}
