//! Blob KZG verification for the ZisK guest, with the names that `raiko2-primitives` imports.
//!
//! The upstream crate computes in software field arithmetic. Here the 256-bit modular circuit
//! evaluates the blob polynomial and the ZisK KZG routine checks the opening.

pub mod kzg_proof;

pub use kzg_proof::KzgProof;

pub const BYTES_PER_FIELD_ELEMENT: usize = 32;
pub const NUM_FIELD_ELEMENTS_PER_BLOB: usize = 4096;
pub const BYTES_PER_BLOB: usize = NUM_FIELD_ELEMENTS_PER_BLOB * BYTES_PER_FIELD_ELEMENT;

pub type KzgError = &'static str;

/// Little-endian limbs of a BLS12-381 scalar, always below the modulus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scalar(pub(crate) [u64; 4]);

/// Compressed G1 point. The ZisK KZG routine checks the encoding and the subgroup.
#[derive(Clone, Debug)]
pub struct Bytes48(pub(crate) [u8; 48]);

impl Bytes48 {
    pub fn from_slice(bytes: &[u8]) -> Result<Self, KzgError> {
        bytes
            .try_into()
            .map(Self)
            .map_err(|_| "Invalid slice length")
    }
}

#[derive(Clone)]
pub struct Blob(Vec<u8>);

impl Blob {
    pub fn from_slice(bytes: &[u8]) -> Result<Self, KzgError> {
        if bytes.len() != BYTES_PER_BLOB {
            return Err("Invalid slice length");
        }
        Ok(Self(bytes.to_vec()))
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub fn as_polynomial(&self) -> Result<Vec<Scalar>, KzgError> {
        self.0
            .chunks_exact(BYTES_PER_FIELD_ELEMENT)
            .map(|bytes| {
                Scalar::from_canonical_be(bytes.try_into().expect("32-byte chunk"))
                    .ok_or("Blob field element is not canonical")
            })
            .collect()
    }
}

/// The trusted setup is a constant inside the ZisK KZG routine, so these fields stay empty.
pub struct KzgSettings {
    pub roots_of_unity: &'static [Scalar],
    pub g1_points: &'static [Bytes48],
    pub g2_points: &'static [Bytes48],
}

pub fn get_roots_of_unity() -> &'static [Scalar] {
    &[]
}

pub fn get_g2_verification_points() -> &'static [Bytes48] {
    &[]
}

pub fn get_kzg_settings() -> KzgSettings {
    KzgSettings {
        roots_of_unity: &[],
        g1_points: &[],
        g2_points: &[],
    }
}
