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
