use alloy_primitives::hex;
use bls12_381::{
    fp::Fp, fp2::Fp2, hash_to_curve::MapToCurve, multi_miller_loop, G1Affine, G1Projective,
    G2Affine, G2Prepared, G2Projective, Gt, MillerLoopResult, Scalar,
};
use evm2::PrecompileHalt;
use std::sync::OnceLock;

// evm2's Crypto trait takes unpadded EIP-2537 coordinates. Its tuple aliases are private.
pub(super) type G1Point = ([u8; 48], [u8; 48]);
pub(super) type G2Point = ([u8; 48], [u8; 48], [u8; 48], [u8; 48]);
pub(super) type G1PointScalar = (G1Point, [u8; 32]);
pub(super) type G2PointScalar = (G2Point, [u8; 32]);

// On the prime-order subgroup, -psi(P) = [|x|]P. Since r = x^4 - x^2 + 1,
// four base-|x| digits suffice after reduction, including for 256-bit scalars.
const BLS_X_ABS: u128 = 0xd201_0000_0001_0000;

/// The second G2 point of the KZG setup, uncompressed. The first one is the generator.
pub(super) const TAU_G2: [u8; 192] = hex!(
    "15bfd7dd8cdeb128843bc287230af38926187075cbfbefa81009a2ce615ac53d2914e5870cb452d2afaaab24f3499f72"
    "185cbfee53492714734429b7b38608e23926c911cceceac9a36851477ba4c60b087041de621000edc98edada20c1def2"
    "1666c54b0a32529503432fcae0181b4bef79de09fc63671fda5ed1ba9bfa07899495346f3d7ac9cd23048ef30d0a154f"
    "014353bdb96b626dd7d5ee8599d1fca2131569490e28de18e82451a496a9c9794ce26d105941f383ee689bfbbb832a99"
);

fn scalar_digits(mut scalar: [u8; 32]) -> [u64; 4] {
    scalar.reverse();
    let mut wide = [0u8; 64];
    wide[..32].copy_from_slice(&scalar);
    let le = Scalar::from_bytes_wide(&wide).to_bytes();
    let mut limbs: [u64; 4] =
        std::array::from_fn(|i| u64::from_le_bytes(le[i * 8..i * 8 + 8].try_into().unwrap()));
    let mut out = [0; 4];
    for digit in &mut out {
        let mut rem = 0u128;
        for limb in limbs.iter_mut().rev() {
            let n = rem << 64 | u128::from(*limb);
            *limb = (n / BLS_X_ABS) as u64;
            rem = n % BLS_X_ABS;
        }
        *digit = rem as u64;
    }
    assert_eq!(limbs, [0; 4]);
    out
}

fn multiply_g2(p: G2Affine, scalar: [u8; 32]) -> G2Projective {
    let digits = scalar_digits(scalar);
    let mut table = [G2Projective::identity(); 16];
    let mut base = G2Projective::from(p);
    for j in [1, 2, 4, 8] {
        table[j] = base;
        for i in 1..j {
            table[j + i] = table[i] + base;
        }
        if j != 8 {
            base = -base.psi();
        }
    }
    let mut acc = G2Projective::identity();
    for bit in (0..64).rev() {
        acc = acc.double();
        let idx = digits
            .iter()
            .enumerate()
            .fold(0usize, |v, (j, d)| v | (((d >> bit) as usize & 1) << j));
        if idx != 0 {
            acc += table[idx];
        }
    }
    acc
}

fn encode_g1(point: G1Affine) -> [u8; 96] {
    if bool::from(point.is_identity()) {
        [0; 96]
    } else {
        point.to_uncompressed()
    }
}

fn encode_g2(point: G2Affine) -> [u8; 192] {
    if bool::from(point.is_identity()) {
        return [0; 192];
    }
    // The library serializes Fp2 as c1 || c0. EIP-2537 uses c0 || c1.
    let mut raw = point.to_uncompressed();

    let limbs = raw.as_chunks_mut::<48>().0;
    limbs.swap(0, 1);
    limbs.swap(2, 3);
    raw
}

// ADD checks curve membership only. MSM and pairing additionally check the subgroup.
// Reject library serialization flags before decoding even though infinity is allowed as all zeroes.
fn decode_g2((x0, x1, y0, y1): G2Point) -> Result<G2Affine, PrecompileHalt> {
    let mut raw = [0; 192];
    raw.as_chunks_mut::<48>()
        .0
        .copy_from_slice(&[x1, x0, y1, y0]);
    if raw == [0; 192] {
        return Ok(G2Affine::identity());
    }
    if raw[0] & 0xe0 != 0 {
        return Err(PrecompileHalt::NonCanonicalFp);
    }
    let point = Option::<G2Affine>::from(G2Affine::from_uncompressed_unchecked(&raw))
        .ok_or(PrecompileHalt::NonCanonicalFp)?;
    if !bool::from(point.is_on_curve()) {
        return Err(PrecompileHalt::Bls12381G2NotOnCurve);
    }
    Ok(point)
}

fn checked_g2(coords: G2Point) -> Result<G2Affine, PrecompileHalt> {
    let point = decode_g2(coords)?;
    if !bool::from(point.is_torsion_free()) {
        return Err(PrecompileHalt::Bls12381G2NotInSubgroup);
    }
    Ok(point)
}

fn decode_g1((x, y): G1Point) -> Result<G1Affine, PrecompileHalt> {
    let mut raw = [0; 96];
    raw[..48].copy_from_slice(&x);
    raw[48..].copy_from_slice(&y);
    if raw == [0; 96] {
        return Ok(G1Affine::identity());
    }
    if raw[0] & 0xe0 != 0 {
        return Err(PrecompileHalt::NonCanonicalFp);
    }
    let point = Option::<G1Affine>::from(G1Affine::from_uncompressed_unchecked(&raw))
        .ok_or(PrecompileHalt::NonCanonicalFp)?;
    if !bool::from(point.is_on_curve()) {
        return Err(PrecompileHalt::Bls12381G1NotOnCurve);
    }
    Ok(point)
}

fn checked_g1(coords: G1Point) -> Result<G1Affine, PrecompileHalt> {
    let point = decode_g1(coords)?;
    if !bool::from(point.is_torsion_free()) {
        return Err(PrecompileHalt::Bls12381G1NotInSubgroup);
    }
    Ok(point)
}

pub(super) fn g1_add(a: G1Point, b: G1Point) -> Result<[u8; 96], PrecompileHalt> {
    Ok(encode_g1(decode_g1(a)?.add_affine(&decode_g1(b)?)))
}

pub(super) fn g2_add(a: G2Point, b: G2Point) -> Result<[u8; 192], PrecompileHalt> {
    Ok(encode_g2(
        (G2Projective::from(decode_g2(a)?) + decode_g2(b)?).into(),
    ))
}

fn field(bytes: &[u8; 48]) -> Result<Fp, PrecompileHalt> {
    Option::<Fp>::from(Fp::from_bytes(bytes)).ok_or(PrecompileHalt::NonCanonicalFp)
}

pub(super) fn map_g1(bytes: &[u8; 48]) -> Result<[u8; 96], PrecompileHalt> {
    Ok(encode_g1(
        G1Projective::map_to_curve(&field(bytes)?).clear_h().into(),
    ))
}

pub(super) fn map_g2((c0, c1): ([u8; 48], [u8; 48])) -> Result<[u8; 192], PrecompileHalt> {
    // At u=0 the patched SWU implementation accepts the zero second candidate.
    // Use the canonical EIP-2537 image of zero, checked against evm2 in bls_tests.
    if c0 == [0; 48] && c1 == [0; 48] {
        return Ok(hex!(
        "018320896ec9eef9d5e619848dc29ce266f413d02dd31d9b9d44ec0c79cd61f18b075ddba6d7bd20b7ff27a4b324bfce"
        "0a67d12118b5a35bb02d2e86b3ebfa7e23410db93de39fb06d7025fa95e96ffa428a7a27c3ae4dd4b40bd251ac658892"
        "0260e03644d1a2c321256b3246bad2b895cad13890cbe6f85df55106a0d334604fb143c7a042d878006271865bc35941"
        "04c69777a43f0bda07679d5805e63f18cf4e0e7c6112ac7f70266d199b4f76ae27c6269a3ceebdae30806e9a76aadf5c"
        ));
    }
    let input = Fp2 {
        c0: field(&c0)?,
        c1: field(&c1)?,
    };
    Ok(encode_g2(
        G2Projective::map_to_curve(&input).clear_h().into(),
    ))
}

pub(super) fn g2_msm(
    it: &mut dyn Iterator<Item = Result<G2PointScalar, PrecompileHalt>>,
) -> Result<[u8; 192], PrecompileHalt> {
    let mut sum = G2Projective::identity();
    for row in it {
        let (coords, s) = row?;
        let p = checked_g2(coords)?;
        if !bool::from(p.is_identity()) && s != [0; 32] {
            sum += multiply_g2(p, s);
        }
    }
    Ok(encode_g2(sum.into()))
}

type G1Table = [G1Affine; 16];

fn g1_table(p: &G1Affine) -> G1Table {
    let mut table = [G1Affine::identity(); 16];
    for i in 1..16 {
        table[i] = table[i - 1].add_affine(p);
    }
    table
}

/// Sum of `scalar * table[1]`, with the doublings shared between the terms.
fn multiply_g1(terms: &[(&G1Table, &[u8; 32])]) -> G1Affine {
    let mut sum = G1Affine::identity();
    for i in 0..32 {
        for shift in [4, 0] {
            for _ in 0..4 {
                sum = sum.double();
            }
            for (table, scalar) in terms {
                let digit = scalar[i] >> shift & 15;
                if digit != 0 {
                    sum = sum.add_affine(&table[digit as usize]);
                }
            }
        }
    }
    sum
}

/// Checks `e(C - y G1 + z proof, G2) = e(proof, tau G2)`, the usual KZG equation with the `z` term
/// moved to G1. Both G2 points are then constants, so their line coefficients are computed once.
pub(super) fn verify_kzg(
    z: &[u8; 32],
    y: &[u8; 32],
    commitment: &[u8; 48],
    proof: &[u8; 48],
) -> Result<(), PrecompileHalt> {
    const ORDER: [u8; 32] =
        hex!("73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000001");
    static SETUP: OnceLock<([G2Prepared; 2], G1Table)> = OnceLock::new();

    let decode = |bytes| Option::<G1Affine>::from(G1Affine::from_compressed(bytes));
    let (Some(commitment), Some(proof)) = (decode(commitment), decode(proof)) else {
        return Err(PrecompileHalt::BlobVerifyKzgProofFailed);
    };
    if *z >= ORDER || *y >= ORDER {
        return Err(PrecompileHalt::BlobVerifyKzgProofFailed);
    }

    let ([g2, tau_g2], minus_g1) = SETUP.get_or_init(|| {
        let tau_g2 = G2Affine::from_uncompressed_unchecked(&TAU_G2).unwrap();
        (
            [G2Affine::generator(), tau_g2].map(G2Prepared::from),
            g1_table(&-G1Affine::generator()),
        )
    });
    let left = commitment.add_affine(&multiply_g1(&[(minus_g1, y), (&g1_table(&proof), z)]));
    let product = multi_miller_loop(&[(&left, g2), (&-proof, tau_g2)]);
    if product.final_exponentiation() == Gt::identity() {
        Ok(())
    } else {
        Err(PrecompileHalt::BlobVerifyKzgProofFailed)
    }
}

pub(super) fn g1_msm(
    it: &mut dyn Iterator<Item = Result<G1PointScalar, PrecompileHalt>>,
) -> Result<[u8; 96], PrecompileHalt> {
    let mut sum = G1Affine::identity();
    for row in it {
        let (coords, s) = row?;
        let p = checked_g1(coords)?;
        if bool::from(p.is_identity()) || s == [0; 32] {
            continue;
        }
        let term = multiply_g1(&[(&g1_table(&p), &s)]);
        sum = sum.add_affine(&term);
    }
    Ok(encode_g1(sum))
}

pub(super) fn pairing(pairs: &[(G1Point, G2Point)]) -> Result<bool, PrecompileHalt> {
    let mut product = MillerLoopResult::default();
    // Bound the live G2Prepared tables while amortizing the final exponentiation.
    for group in pairs.chunks(8) {
        let mut valid = Vec::with_capacity(group.len());
        for &(a, b) in group {
            let p = checked_g1(a)?;
            let q = checked_g2(b)?;
            if !bool::from(p.is_identity()) && !bool::from(q.is_identity()) {
                valid.push((p, G2Prepared::from(q)));
            }
        }
        if !valid.is_empty() {
            let inputs: Vec<_> = valid.iter().map(|(p, q)| (p, q)).collect();
            product += multi_miller_loop(&inputs);
        }
    }
    Ok(product.final_exponentiation() == Gt::identity())
}
