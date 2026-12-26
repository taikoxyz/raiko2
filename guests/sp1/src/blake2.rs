//! EIP-152 compression on SP1 RV64IM. IV and SIGMA follow RFC 7693 §2.6–2.7.
const IV: [u64; 8] = [
    0x6A09E667F3BCC908,
    0xBB67AE8584CAA73B,
    0x3C6EF372FE94F82B,
    0xA54FF53A5F1D36F1,
    0x510E527FADE682D1,
    0x9B05688C2B3E6C1F,
    0x1F83D9ABFB41BD6B,
    0x5BE0CD19137E2179,
];

const SIGMA: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

#[inline(always)]
fn add(x: u64, y: u64) -> u64 {
    #[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
    {
        let value;
        // SAFETY: a single wrapping register addition, with no memory effects.
        unsafe {
            core::arch::asm!("add {value}, {x}, {y}", value = lateout(reg) value,
                x = in(reg) x, y = in(reg) y, options(pure, nomem, nostack));
        }
        value
    }
    #[cfg(not(all(target_os = "zkvm", target_arch = "riscv64")))]
    x.wrapping_add(y)
}

/// The top bit of `x`. SP1 charges less for SLT than for SRL.
#[inline(always)]
fn sign(x: u64) -> u64 {
    #[cfg(all(target_os = "zkvm", target_arch = "riscv64"))]
    {
        let value;
        // SAFETY: a single register comparison, with no memory effects.
        unsafe {
            core::arch::asm!("slt {value}, {x}, zero", value = lateout(reg) value,
                x = in(reg) x, options(pure, nomem, nostack));
        }
        value
    }
    #[cfg(not(all(target_os = "zkvm", target_arch = "riscv64")))]
    x.wrapping_shr(63)
}

#[inline(always)]
fn rotate<const N: u32>(x: u64) -> u64 {
    // The halves do not overlap. SP1 charges less for ADD than OR; spelling
    // this as a Rust sum lets LLVM fold it back into a shift/shift/OR rotate.
    if N == 63 {
        add(add(x, x), sign(x))
    } else {
        add(x << (64 - N), x >> N)
    }
}

#[inline(always)]
fn round<const N: usize>(v: &mut [u64; 16], m: &[u64; 16]) {
    let schedule = SIGMA[N];
    macro_rules! mix {
        ($i:literal, $a:literal, $b:literal, $c:literal, $d:literal) => {{
            v[$a] = v[$a].wrapping_add(v[$b]).wrapping_add(m[schedule[$i]]);
            v[$d] = rotate::<32>(v[$d] ^ v[$a]);
            v[$c] = v[$c].wrapping_add(v[$d]);
            v[$b] = rotate::<24>(v[$b] ^ v[$c]);
            v[$a] = v[$a].wrapping_add(v[$b]).wrapping_add(m[schedule[$i + 1]]);
            v[$d] = rotate::<16>(v[$d] ^ v[$a]);
            v[$c] = v[$c].wrapping_add(v[$d]);
            v[$b] = rotate::<63>(v[$b] ^ v[$c]);
        }};
    }
    mix!(0, 0, 4, 8, 12);
    mix!(2, 1, 5, 9, 13);
    mix!(4, 2, 6, 10, 14);
    mix!(6, 3, 7, 11, 15);
    mix!(8, 0, 5, 10, 15);
    mix!(10, 1, 6, 11, 12);
    mix!(12, 2, 7, 8, 13);
    mix!(14, 3, 4, 9, 14);
}

pub(super) fn compress(mut rounds: u32, h: &mut [u64; 8], m: &[u64; 16], t: &[u64; 2], f: bool) {
    let mut v = [0; 16];
    v[..8].copy_from_slice(h);
    v[8..].copy_from_slice(&IV);
    v[12] ^= t[0];
    v[13] ^= t[1];
    if f {
        v[14] = !v[14];
    }
    macro_rules! cycle {
        ($($n:literal),+) => {
            $(
                if rounds == 0 { break; }
                round::<$n>(&mut v, m);
                rounds -= 1;
            )+
        };
    }
    loop {
        cycle!(0, 1, 2, 3, 4, 5, 6, 7, 8, 9);
    }
    for i in 0..8 {
        h[i] ^= v[i] ^ v[i + 8];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evm2::{precompiles::DefaultCrypto, Crypto};
    #[test]
    fn matches_evm2_across_schedule_boundaries() {
        let m = core::array::from_fn(|i| u64::MAX.wrapping_sub((i as u64).pow(7)));
        let t = [u64::MAX, 0x1234_5678_9abc_def0];
        for rounds in [0, 1, 2, 9, 10, 11, 12, 19, 20, 21, 127, 4096] {
            for f in [false, true] {
                let mut expected = IV;
                let mut actual = expected;
                DefaultCrypto::new().blake2_compress(rounds, &mut expected, &m, &t, f);
                compress(rounds, &mut actual, &m, &t, f);
                assert_eq!(actual, expected, "rounds={rounds}, f={f}");
            }
        }
    }
}
