use super::Sp1GuestCrypto;
use alloy_primitives::hex;
use revm_precompile::{
    bls12_381::{G1Point, G2Point},
    Crypto, PrecompileHalt,
};

#[derive(Debug)]
struct Reference;
impl Crypto for Reference {}

const ZERO: [u8; 48] = [0; 48];
const MODULUS: [u8; 48] = hex!(
    "1a0111ea397fe69a4b1ba7b6434bacd764774b84f38512bf6730d2a0f6b0f6241eabfffeb153ffffb9feffffffffaaab"
);

fn field(n: u8) -> [u8; 48] {
    let mut out = ZERO;
    out[47] = n;
    out
}

fn points(seed: u8) -> (G1Point, G2Point) {
    let a = Reference.bls12_381_fp_to_g1(&field(seed)).unwrap();
    let b = Reference
        .bls12_381_fp2_to_g2((field(seed), field(seed + 1)))
        .unwrap();
    let [x, y]: [[u8; 48]; 2] = a.as_chunks::<48>().0.try_into().unwrap();
    let [x0, x1, y0, y1]: [[u8; 48]; 4] = b.as_chunks::<48>().0.try_into().unwrap();
    ((x, y), (x0, x1, y0, y1))
}

#[test]
fn maps_match_revm_for_zero_noncanonical_and_distinct_fp2_limbs() {
    let mut largest = MODULUS;
    largest[47] -= 1;
    for a in [ZERO, field(1), field(17), largest, MODULUS, [0xff; 48]] {
        assert_eq!(
            Sp1GuestCrypto.bls12_381_fp_to_g1(&a),
            Reference.bls12_381_fp_to_g1(&a)
        );
        for pair in [(a, ZERO), (field(1), a), (a, field(2))] {
            assert_eq!(
                Sp1GuestCrypto.bls12_381_fp2_to_g2(pair),
                Reference.bls12_381_fp2_to_g2(pair)
            );
        }
    }
}

#[test]
fn addition_accepts_curve_points_outside_the_subgroup_but_msm_and_pairing_do_not() {
    let small = (ZERO, field(2));
    let zero_g2 = (ZERO, ZERO, ZERO, ZERO);
    let expected = Reference.bls12_381_g1_add(small, small).unwrap();
    assert_eq!(
        Sp1GuestCrypto.bls12_381_g1_add(small, small).unwrap(),
        expected
    );
    assert_eq!(
        Sp1GuestCrypto.bls12_381_g1_msm(&mut [Ok((small, [0; 32]))].into_iter()),
        Err(PrecompileHalt::Bls12381G1NotInSubgroup)
    );
    assert_eq!(
        Sp1GuestCrypto.bls12_381_pairing_check(&[(small, zero_g2)]),
        Err(PrecompileHalt::Bls12381G1NotInSubgroup)
    );

    let outside = (
        hex!("12acc41318438de3fc03d7736c10f191fb7c42ceea4b974612c42e500e9fdb954670df579e272a69c5f44792f4365dfd"),
        hex!("04667af2fb19066b4ac8e0565d898947e39c8ec1f2ffc728004912fa2bb991b0078e333bf95e9e8da5eb4462a37213d4"),
        hex!("05be4d5e6271492e3ae1857a685f3df3f866f2a8835efef5bd47b2eab9fe0da2f9fec70cdc3628899a7a4e7e60ffcab8"),
        hex!("144849640c04cdda4221398250bd67234ba8b607b40a3f216b2d395a73a8dd71a3b75175ffdae657276bf9df37c0f5ce"),
    );
    assert_eq!(
        Sp1GuestCrypto.bls12_381_g2_add(outside, zero_g2).unwrap(),
        Reference.bls12_381_g2_add(outside, zero_g2).unwrap()
    );
    assert_eq!(
        Sp1GuestCrypto.bls12_381_g2_msm(&mut [Ok((outside, [0; 32]))].into_iter()),
        Err(PrecompileHalt::Bls12381G2NotInSubgroup)
    );
    assert_eq!(
        Sp1GuestCrypto.bls12_381_pairing_check(&[((ZERO, ZERO), outside)]),
        Err(PrecompileHalt::Bls12381G2NotInSubgroup)
    );
}

#[test]
fn addition_matches_revm_on_identity_doubling_and_invalid_coordinates() {
    let (p, q) = points(1);
    let (r, s) = points(2);
    let mut flags = ZERO;
    flags[0] = 0x40;
    for other in [
        (ZERO, ZERO),
        p,
        r,
        (flags, ZERO),
        (ZERO, field(1)),
        (p.0, MODULUS),
    ] {
        assert_eq!(
            Sp1GuestCrypto.bls12_381_g1_add(p, other),
            Reference.bls12_381_g1_add(p, other)
        );
    }
    for other in [
        (ZERO, ZERO, ZERO, ZERO),
        q,
        s,
        (ZERO, flags, ZERO, ZERO),
        (ZERO, ZERO, field(1), ZERO),
        (q.0, q.1, q.2, MODULUS),
    ] {
        assert_eq!(
            Sp1GuestCrypto.bls12_381_g2_add(q, other),
            Reference.bls12_381_g2_add(q, other)
        );
    }
}

#[test]
fn msm_matches_revm_for_full_width_scalars_cancellation_and_multiple_bases() {
    let order = hex!("73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000001");
    let mut minus = order;
    minus[31] -= 1;
    let mut plus = order;
    plus[31] += 1;
    let mut one = [0; 32];
    one[31] = 1;
    let (p, q) = points(1);
    let (r, s) = points(2);
    let scalars = [[0; 32], one, minus, order, plus, [0xff; 32], [0x5a; 32]];
    for k in scalars {
        let a = [Ok((p, k))];
        let b = [Ok((q, k))];
        assert_eq!(
            Sp1GuestCrypto.bls12_381_g1_msm(&mut a.clone().into_iter()),
            Reference.bls12_381_g1_msm(&mut a.into_iter())
        );
        assert_eq!(
            Sp1GuestCrypto.bls12_381_g2_msm(&mut b.clone().into_iter()),
            Reference.bls12_381_g2_msm(&mut b.into_iter())
        );
    }
    let mut a = [Ok((p, one)), Ok((p, minus))].into_iter();
    let mut b = [Ok((q, one)), Ok((q, minus))].into_iter();
    assert_eq!(Sp1GuestCrypto.bls12_381_g1_msm(&mut a).unwrap(), [0; 96]);
    assert_eq!(Sp1GuestCrypto.bls12_381_g2_msm(&mut b).unwrap(), [0; 192]);
    let a = [Ok((p, [0x57; 32])), Ok((r, [0xa1; 32]))];
    let b = [Ok((q, [0x57; 32])), Ok((s, [0xa1; 32]))];
    assert_eq!(
        Sp1GuestCrypto.bls12_381_g1_msm(&mut a.clone().into_iter()),
        Reference.bls12_381_g1_msm(&mut a.into_iter())
    );
    assert_eq!(
        Sp1GuestCrypto.bls12_381_g2_msm(&mut b.clone().into_iter()),
        Reference.bls12_381_g2_msm(&mut b.into_iter())
    );
}

#[test]
fn pairing_combines_multiple_chunks_before_testing_the_identity() {
    let (p, q) = points(4);
    let mut minus = hex!("73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000001");
    minus[31] -= 1;
    let bytes = Reference
        .bls12_381_g1_msm(&mut [Ok((p, minus))].into_iter())
        .unwrap();
    let neg = (
        bytes[..48].try_into().unwrap(),
        bytes[48..].try_into().unwrap(),
    );
    let mut pairs = vec![(p, q); 5];
    pairs.extend([(neg, q); 5]);
    assert!(Sp1GuestCrypto.bls12_381_pairing_check(&pairs).unwrap());
    pairs.pop();
    assert!(!Sp1GuestCrypto.bls12_381_pairing_check(&pairs).unwrap());
}
