use super::{G1Point, G2Point, Sp1GuestCrypto};
use alloy_primitives::hex;
use bls12_381::{G1Affine, G1Projective, G2Affine, Scalar};
use evm2::{Crypto, PrecompileHalt};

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
fn maps_match_evm2_for_zero_noncanonical_and_distinct_fp2_limbs() {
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
fn addition_matches_evm2_on_identity_doubling_and_invalid_coordinates() {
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
fn msm_matches_evm2_for_full_width_scalars_cancellation_and_multiple_bases() {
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

#[test]
fn kzg_setup_matches_the_trusted_setup() {
    let setup = kzg_rs::get_g2_verification_points();
    assert_eq!(
        setup[0].to_uncompressed(),
        G2Affine::generator().to_uncompressed()
    );
    assert_eq!(setup[1].to_uncompressed(), super::bls::TAU_G2);
}

#[test]
fn kzg_matches_evm2_on_valid_and_broken_openings() {
    const ORDER: [u8; 32] =
        hex!("73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000001");
    let g1 = G1Affine::generator();
    let bytes = |s: Scalar| {
        let mut out = s.to_bytes();
        out.reverse();
        out
    };
    let compress = |p: G1Projective| G1Affine::from(p).to_compressed();
    // p(X) = 1 has the identity as its proof at every z.
    let one = bytes(Scalar::one());
    // A c-kzg-4844 test vector, scaled and shifted below.
    let z = hex!("73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000000");
    let mut y = hex!("1522a4a7f34e1ea350ae07c29c96c7e79655aa926122e95fe69fcbd932ca49e9");
    y.reverse();
    let y = Scalar::from_bytes(&y).unwrap();
    let c = G1Affine::from_compressed(&hex!("8f59a8d2a1a625a17f3fea0fe5eb8c896db3764f3185481bc22f91b4aaffcca25f26936857bc3a7c2539ea8ec3a952b7")).unwrap();
    let pi = G1Affine::from_compressed(&hex!("a62ad71d14c5719385c0686f1871430475bf3a00f0aa3f7b8dd99a9abc2160744faf0070725e00b60ad9a026a15b1a8c")).unwrap();

    let mut valid = vec![
        (
            z,
            [0; 32],
            compress(G1Projective::identity()),
            compress(G1Projective::identity()),
        ),
        (
            [0; 32],
            one,
            compress(g1.into()),
            compress(G1Projective::identity()),
        ),
        (
            z,
            one,
            compress(g1.into()),
            compress(G1Projective::identity()),
        ),
    ];
    for (scale, shift) in
        [(1, 0), (1, 5), (7, 0), (3, 11)].map(|(a, b)| (Scalar::from(a), Scalar::from(b)))
    {
        valid.push((
            z,
            bytes(y * scale + shift),
            compress(c * scale + g1 * shift),
            compress(pi * scale),
        ));
    }
    valid.push((z, [0; 32], compress(c - g1 * y), compress(pi.into())));

    let check = |z: &_, y: &_, c: &_, pi: &_| {
        let got = Sp1GuestCrypto.verify_kzg_proof(z, y, c, pi);
        assert_eq!(
            got,
            Reference.verify_kzg_proof(z, y, c, pi),
            "{z:02x?} {y:02x?} {c:02x?} {pi:02x?}"
        );
        got.is_ok()
    };
    let negate = |mut p: [u8; 48]| {
        p[0] ^= 0x20;
        p
    };
    // x = 0 is on the curve and outside the subgroup, x = 1 is not on the curve. Then come three bad
    // encodings and two valid points.
    let compressed = |x| {
        let mut p = field(x);
        p[0] = 0x80;
        p
    };
    let points = [
        compressed(0),
        compressed(1),
        field(1),
        ZERO,
        [0xff; 48],
        negate(compress(g1.into())),
        compress(g1.into()),
    ];
    for (z, y, c, pi) in &valid {
        assert!(check(z, y, c, pi));
        let mut next = *y;
        next[31] ^= 1;
        assert!(!check(z, &next, c, pi));
        for scalar in [ORDER, [0xff; 32]] {
            assert!(!check(&scalar, y, c, pi));
            assert!(!check(z, &scalar, c, pi));
        }
        check(&next, y, c, pi);
        check(z, y, &negate(*c), pi);
        check(z, y, c, &negate(*pi));
        for point in &points {
            check(z, y, point, pi);
            check(z, y, c, point);
        }
    }
}
