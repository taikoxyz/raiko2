use super::{
    modexp::{modexp, modexp_with},
    Sp1GuestCrypto,
};
use revm_precompile::Crypto;

#[derive(Debug)]
struct Reference;
impl Crypto for Reference {}

/// Deterministic bytes (SplitMix64).
struct Bytes(u64);

impl Bytes {
    fn word(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn take(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.word() as u8).collect()
    }
}

fn value(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.iter().take_while(|b| **b == 0).count()..]
}

fn check(base: &[u8], exp: &[u8], modulus: &[u8]) {
    let got = Sp1GuestCrypto.modexp(base, exp, modulus).unwrap();
    let want = Reference.modexp(base, exp, modulus).unwrap();
    assert!(got.len() <= modulus.len());
    assert_eq!(
        value(&got),
        value(&want),
        "base={base:02x?} exp={exp:02x?} modulus={modulus:02x?}"
    );
}

#[test]
fn matches_revm_across_operand_lengths() {
    let mut bytes = Bytes(1);
    let lengths = [1, 8, 9, 31, 32, 33, 40, 63, 64, 65, 72, 96, 97, 128, 256];
    for base in lengths {
        for modulus in lengths {
            for exp in [1, 2, 3, 7, 21, 32] {
                check(&bytes.take(base), &bytes.take(exp), &bytes.take(modulus));
            }
        }
    }
    check(&bytes.take(1024), &bytes.take(5), &bytes.take(1024));
}

#[test]
fn matches_revm_on_edge_values() {
    let mut power = vec![0; 40];
    power[0] = 1;
    let mut above = vec![0; 33];
    (above[0], above[32]) = (1, 1);
    let mut padded = vec![0; 64];
    padded[63] = 7;
    let values = [
        vec![],
        vec![0],
        vec![1],
        vec![2],
        vec![3],
        vec![0; 40],
        vec![0xff; 32],
        vec![0xff; 33],
        vec![0xff; 64],
        vec![0xff; 65],
        power,
        above,
        padded,
    ];
    for base in &values {
        for exp in &values {
            for modulus in &values {
                check(base, exp, modulus);
            }
        }
    }
}

#[test]
fn matches_revm_for_every_short_exponent() {
    let mut bytes = Bytes(2);
    let (base, modulus) = (bytes.take(48), bytes.take(48));
    let (short_base, short_modulus) = (bytes.take(20), bytes.take(20));
    for exp in 0..=0x1fff_u16 {
        check(&base, &exp.to_be_bytes(), &modulus);
        check(&short_base, &exp.to_be_bytes(), &short_modulus);
    }
}

#[test]
fn a_dishonest_prover_cannot_change_the_result() {
    let mut bytes = Bytes(3);
    for len in [40, 72, 128] {
        let (base, exp, modulus) = (bytes.take(len), [0x2f], bytes.take(len));
        let honest = modexp(&base, &exp, &modulus);
        let run = |change: &dyn Fn(&mut Vec<[u64; 4]>)| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                modexp_with(&base, &exp, &modulus, |compute| {
                    let mut hints = compute();
                    change(&mut hints);
                    hints
                })
            }))
        };
        let count = std::cell::Cell::new(0);
        assert_eq!(run(&|hints| count.set(hints.len())).unwrap(), honest);

        assert!(run(&|hints| hints.push([0; 4])).is_err());
        assert!(run(&|hints| hints.truncate(hints.len() - 1)).is_err());
        for at in 0..count.get() {
            for delta in [1, u64::MAX, 1 << 63] {
                let result = run(&|hints| hints[at][0] = hints[at][0].wrapping_add(delta));
                assert!(result.is_err(), "len={len} limb={at} delta={delta}");
            }
        }
    }
}
