use sha2::{Digest, Sha256};
use zisk_zkvm_interface::zkvm_kzg_point_eval;
use ziskos::syscalls::{syscall_arith256_mod, SyscallArith256ModParams};

use crate::{Blob, Bytes48, KzgError, KzgSettings, Scalar, NUM_FIELD_ELEMENTS_PER_BLOB};

const MODULUS: [u64; 4] = [
    0xffffffff00000001,
    0x53bda402fffe5bfe,
    0x3339d80809a1d805,
    0x73eda753299d7d48,
];
/// Inverse of the 4096th root of unity that defines the blob domain.
const INVERSE_ROOT: Scalar = Scalar([
    0x961a252dd8543362,
    0x5046d17864183203,
    0x4ae25ffab9dc5986,
    0x391b2856c609b478,
]);
/// Inverse of 4096.
const INVERSE_SIZE: Scalar = Scalar([
    0x400fffff00100001,
    0xd3686828bfce5c19,
    0x5eb6a46a89213de7,
    0x73e66878b46ae370,
]);
const LOG_HALF_SIZE: usize = 11;

fn limbs_from_be(bytes: &[u8; 32]) -> [u64; 4] {
    core::array::from_fn(|i| {
        u64::from_be_bytes(bytes[24 - 8 * i..32 - 8 * i].try_into().expect("8 bytes"))
    })
}

/// `a * b + c` modulo the scalar field order. The inputs may be any 256-bit values.
fn mul_add(a: &[u64; 4], b: &[u64; 4], c: &[u64; 4]) -> Scalar {
    let mut d = [0; 4];
    syscall_arith256_mod(&mut SyscallArith256ModParams {
        a,
        b,
        c,
        module: &MODULUS,
        d: &mut d,
    });
    Scalar(d)
}

/// `a + b` for two reduced scalars. The sum is below twice the modulus, so it fits.
fn add_unreduced(a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
    let mut carry = false;
    core::array::from_fn(|i| {
        let (sum, first) = a[i].overflowing_add(b[i]);
        let (sum, second) = sum.overflowing_add(carry as u64);
        carry = first | second;
        sum
    })
}

/// `a - b + modulus` for two reduced scalars.
fn sub_unreduced(a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
    let mut borrow = false;
    let negated = core::array::from_fn(|i| {
        let (difference, first) = MODULUS[i].overflowing_sub(b[i]);
        let (difference, second) = difference.overflowing_sub(borrow as u64);
        borrow = first | second;
        difference
    });
    add_unreduced(a, &negated)
}

impl Scalar {
    pub(crate) fn from_canonical_be(bytes: &[u8; 32]) -> Option<Self> {
        let limbs = limbs_from_be(bytes);
        limbs
            .iter()
            .rev()
            .lt(MODULUS.iter().rev())
            .then_some(Self(limbs))
    }

    fn to_be_bytes(self) -> [u8; 32] {
        let mut bytes = [0; 32];
        for (chunk, limb) in bytes.chunks_exact_mut(8).zip(self.0.iter().rev()) {
            chunk.copy_from_slice(&limb.to_be_bytes());
        }
        bytes
    }

    fn mul(&self, other: &Self) -> Self {
        mul_add(&self.0, &other.0, &[0; 4])
    }
}

pub fn scalar_from_bytes_unchecked(bytes: [u8; 32]) -> Scalar {
    mul_add(&limbs_from_be(&bytes), &[1, 0, 0, 0], &[0; 4])
}

pub fn safe_g1_affine_from_bytes(bytes: &Bytes48) -> Result<Bytes48, KzgError> {
    Ok(bytes.clone())
}

/// Evaluates a blob polynomial, given by its values on the bit-reversed domain, at `x`.
///
/// Neighbours hold the values at `w` and `-w`. One fold maps them to
/// `f(w) + f(-w) + (x / w) * (f(w) - f(-w))`, which is twice the value at `w^2` of the polynomial
/// of half the size that has the same value at `x^2`. Twelve folds leave `4096 * f(x)`.
pub fn evaluate_polynomial_in_evaluation_form(
    mut values: Vec<Scalar>,
    x: Scalar,
    _settings: &KzgSettings,
) -> Result<Scalar, KzgError> {
    if values.len() != NUM_FIELD_ELEMENTS_PER_BLOB {
        return Err("The polynomial length is incorrect");
    }

    let mut steps = [INVERSE_ROOT; LOG_HALF_SIZE];
    for i in (0..LOG_HALF_SIZE - 1).rev() {
        steps[i] = steps[i + 1].mul(&steps[i + 1]);
    }
    // `ratios[j]` is `x / w` for the pair `j`.
    let mut ratios = Vec::with_capacity(NUM_FIELD_ELEMENTS_PER_BLOB / 2);
    ratios.push(x);
    for step in &steps {
        for j in 0..ratios.len() {
            ratios.push(ratios[j].mul(step));
        }
    }

    let mut half = NUM_FIELD_ELEMENTS_PER_BLOB / 2;
    while half > 0 {
        for j in 0..half {
            let (a, b) = (values[2 * j].0, values[2 * j + 1].0);
            values[j] = mul_add(&ratios[j].0, &sub_unreduced(&a, &b), &add_unreduced(&a, &b));
        }
        half /= 2;
        for j in 0..half {
            ratios[j] = ratios[2 * j].mul(&ratios[2 * j]);
        }
    }
    Ok(values[0].mul(&INVERSE_SIZE))
}

pub fn verify_kzg_proof_impl(
    commitment: Bytes48,
    z: Scalar,
    y: Scalar,
    proof: Bytes48,
    _settings: &KzgSettings,
) -> Result<bool, KzgError> {
    let (z, y) = (z.to_be_bytes(), y.to_be_bytes());
    let mut verified = false;
    // SAFETY: every pointer refers to a live buffer of the size that the interface defines.
    let status = unsafe {
        zkvm_kzg_point_eval(
            commitment.0.as_ptr().cast(),
            z.as_ptr().cast(),
            y.as_ptr().cast(),
            proof.0.as_ptr().cast(),
            &mut verified,
        )
    };
    Ok(status == 0 && verified)
}

fn compute_challenge(blob: &Blob, commitment: &Bytes48) -> Scalar {
    let mut hasher = Sha256::new();
    hasher.update(b"FSBLOBVERIFY_V1_");
    hasher.update((NUM_FIELD_ELEMENTS_PER_BLOB as u128).to_be_bytes());
    hasher.update(blob.as_slice());
    hasher.update(commitment.0);
    scalar_from_bytes_unchecked(hasher.finalize().into())
}

pub struct KzgProof;

impl KzgProof {
    pub fn verify_blob_kzg_proof(
        blob: Blob,
        commitment: &Bytes48,
        proof: &Bytes48,
        settings: &KzgSettings,
    ) -> Result<bool, KzgError> {
        let z = compute_challenge(&blob, commitment);
        let y = evaluate_polynomial_in_evaluation_form(blob.as_polynomial()?, z, settings)?;
        verify_kzg_proof_impl(commitment.clone(), z, y, proof.clone(), settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{get_kzg_settings, BYTES_PER_BLOB};
    use c_kzg::ethereum_kzg_settings;

    const MODULUS_BE: [u8; 32] = [
        0x73, 0xed, 0xa7, 0x53, 0x29, 0x9d, 0x7d, 0x48, 0x33, 0x39, 0xd8, 0x08, 0x09, 0xa1, 0xd8,
        0x05, 0x53, 0xbd, 0xa4, 0x02, 0xff, 0xfe, 0x5b, 0xfe, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00,
        0x00, 0x01,
    ];

    /// The largest canonical field element, `-1`.
    fn minus_one() -> [u8; 32] {
        let mut bytes = MODULUS_BE;
        bytes[31] = 0;
        bytes
    }

    fn one() -> [u8; 32] {
        let mut bytes = [0; 32];
        bytes[31] = 1;
        bytes
    }

    /// A blob of canonical field elements from a hash chain.
    fn pseudo_random_blob(seed: u8) -> Vec<u8> {
        let mut element: [u8; 32] = Sha256::digest([seed]).into();
        let mut blob = Vec::with_capacity(BYTES_PER_BLOB);
        while blob.len() < BYTES_PER_BLOB {
            element = Sha256::digest(element).into();
            element[0] &= 0x3f;
            blob.extend_from_slice(&element);
        }
        blob
    }

    fn blobs() -> Vec<Vec<u8>> {
        vec![
            vec![0; BYTES_PER_BLOB],
            minus_one().repeat(NUM_FIELD_ELEMENTS_PER_BLOB),
            pseudo_random_blob(1),
            pseudo_random_blob(2),
        ]
    }

    fn verify(blob: &[u8], commitment: &[u8], proof: &[u8]) -> Result<bool, KzgError> {
        KzgProof::verify_blob_kzg_proof(
            Blob::from_slice(blob)?,
            &Bytes48::from_slice(commitment)?,
            &Bytes48::from_slice(proof)?,
            &get_kzg_settings(),
        )
    }

    #[test]
    fn evaluation_matches_c_kzg_on_and_off_the_domain() {
        // `1` and `-1` are the first two points of the blob domain.
        let points = [
            [0; 32],
            one(),
            minus_one(),
            pseudo_random_blob(3)[..32].try_into().unwrap(),
        ];
        for raw in blobs() {
            let reference = c_kzg::Blob::from_bytes(&raw).unwrap();
            for point in points {
                let (_, expected) = ethereum_kzg_settings(0)
                    .compute_kzg_proof(&reference, &c_kzg::Bytes32::new(point))
                    .unwrap();
                let values = Blob::from_slice(&raw).unwrap().as_polynomial().unwrap();
                let value = evaluate_polynomial_in_evaluation_form(
                    values,
                    scalar_from_bytes_unchecked(point),
                    &get_kzg_settings(),
                )
                .unwrap();
                assert_eq!(value.to_be_bytes(), *expected, "point={point:02x?}");
            }
        }
    }

    #[test]
    fn accepts_c_kzg_proofs_and_rejects_changed_ones() {
        for raw in blobs() {
            let reference = c_kzg::Blob::from_bytes(&raw).unwrap();
            let settings = ethereum_kzg_settings(0);
            let commitment = settings
                .blob_to_kzg_commitment(&reference)
                .unwrap()
                .to_bytes();
            let proof = settings
                .compute_blob_kzg_proof(&reference, &commitment)
                .unwrap()
                .to_bytes();
            assert_eq!(verify(&raw, &commitment[..], &proof[..]), Ok(true));

            let mut changed = raw.clone();
            changed[1] ^= 1;
            assert_eq!(verify(&changed, &commitment[..], &proof[..]), Ok(false));

            // The generator is a valid point, but not the commitment or the proof of any of these blobs.
            let generator = g1_generator();
            assert_eq!(verify(&raw, &generator, &proof[..]), Ok(false));
            assert_eq!(verify(&raw, &commitment[..], &generator), Ok(false));

            // Without the compression flag the bytes are not a point.
            let mut malformed = commitment.to_vec();
            malformed[0] &= 0x7f;
            assert_eq!(verify(&raw, &malformed, &proof[..]), Ok(false));
        }
    }

    #[test]
    fn rejects_a_field_element_that_is_not_canonical() {
        let mut raw = vec![0; BYTES_PER_BLOB];
        raw[BYTES_PER_BLOB - 32..].copy_from_slice(&MODULUS_BE);
        let blob = Blob::from_slice(&raw).unwrap();
        assert!(blob.as_polynomial().is_err());
    }

    /// The commitment to the constant polynomial 1 is the G1 generator.
    fn g1_generator() -> [u8; 48] {
        let blob = c_kzg::Blob::from_bytes(&one().repeat(NUM_FIELD_ELEMENTS_PER_BLOB)).unwrap();
        *ethereum_kzg_settings(0)
            .blob_to_kzg_commitment(&blob)
            .unwrap()
            .to_bytes()
    }
}
