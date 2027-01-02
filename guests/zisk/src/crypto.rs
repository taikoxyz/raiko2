//! EVM precompiles and transaction signatures on the ZisK accelerator functions.

use std::sync::Arc;

use alloy_consensus::crypto::{install_default_provider, CryptoProvider, RecoveryError};
use alloy_primitives::{keccak256, Address};
use evm2::{install_crypto, Crypto, PrecompileHalt};
use zisk_zkvm_interface::*;
use ziskos::{
    syscalls::{syscall_arith384_mod, SyscallArith384ModParams},
    zisklib::modexp_u64_c,
};

// evm2's Crypto trait takes unpadded EIP-2537 coordinates. Its tuple aliases are private.
type G1Point = ([u8; 48], [u8; 48]);
type G2Point = ([u8; 48], [u8; 48], [u8; 48], [u8; 48]);
type G1PointScalar = (G1Point, [u8; 32]);
type G2PointScalar = (G2Point, [u8; 32]);

#[derive(Debug)]
struct ZiskCrypto;

/// Routes the precompiles and the transaction signatures of this guest to `ZiskCrypto`.
pub fn install_guest_crypto() {
    assert!(
        install_crypto(ZiskCrypto),
        "precompile crypto is already set"
    );
    install_default_provider(Arc::new(ZiskCrypto)).expect("signature crypto is already set");
}

/// Every accelerator function returns 0 for success. A failure is an invalid EVM input.
fn check(status: zkvm_status, halt: PrecompileHalt) -> Result<(), PrecompileHalt> {
    if status == 0 {
        Ok(())
    } else {
        Err(halt)
    }
}

fn recover_public_key(sig: &[u8; 64], recid: u8, msg: &[u8; 32]) -> Option<[u8; 64]> {
    let mut key = zkvm_secp256k1_pubkey { data: [0; 64] };
    // SAFETY: the inputs are plain byte arrays of the lengths that the C types declare.
    let status = unsafe {
        zkvm_secp256k1_ecrecover(msg.as_ptr().cast(), sig.as_ptr().cast(), recid, &mut key)
    };
    (status == 0).then_some(key.data)
}

/// Little-endian words of a big-endian number, without leading zero words. Zero is one word.
fn words(bytes: &[u8]) -> Vec<u64> {
    let mut words: Vec<u64> = bytes
        .rchunks(8)
        .map(|chunk| {
            let mut word = [0; 8];
            word[8 - chunk.len()..].copy_from_slice(chunk);
            u64::from_be_bytes(word)
        })
        .collect();
    let len = words
        .iter()
        .rposition(|&word| word != 0)
        .map_or(1, |top| top + 1);
    words.resize(len, 0);
    words
}

/// `base ^ exp mod modulus` for a modulus of five or six words, one 384-bit modular circuit call
/// per step. The ZisK library would take its multi-word path for these sizes.
fn modexp_384(base: &[u64], exp: &[u8], modulus: &[u64]) -> [u64; 6] {
    let mut module = [0; 6];
    module[..modulus.len()].copy_from_slice(modulus);
    let mul_add = |a: &[u64; 6], b: &[u64; 6], c: &[u64; 6]| {
        let mut d = [0; 6];
        syscall_arith384_mod(&mut SyscallArith384ModParams {
            a,
            b,
            c,
            module: &module,
            d: &mut d,
        });
        d
    };
    let zero = [0; 6];
    let two_pow_64 = [0, 1, 0, 0, 0, 0];
    let reduced = base.iter().rev().fold(zero, |acc, &word| {
        mul_add(&acc, &two_pow_64, &[word, 0, 0, 0, 0, 0])
    });
    let mut bits = exp
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |i| byte >> i & 1 == 1))
        .skip_while(|&bit| !bit);
    if bits.next().is_none() {
        return mul_add(&zero, &zero, &[1, 0, 0, 0, 0, 0]);
    }
    bits.fold(reduced, |acc, bit| {
        let square = mul_add(&acc, &acc, &zero);
        if bit {
            mul_add(&square, &reduced, &zero)
        } else {
            square
        }
    })
}

/// `base ^ exp mod modulus` on the ZisK library, for words without leading zero words.
fn modexp_words(base: &[u64], exp: &[u64], modulus: &[u64]) -> Vec<u64> {
    let mut result = vec![0; modulus.len()];
    // SAFETY: every pointer covers the length passed with it, and the result does not overlap
    // an input.
    unsafe {
        modexp_u64_c(
            base.as_ptr(),
            base.len(),
            exp.as_ptr(),
            exp.len(),
            modulus.as_ptr(),
            modulus.len(),
            result.as_mut_ptr(),
        )
    };
    result
}

fn g1_bytes((x, y): &G1Point) -> [u8; 96] {
    let mut bytes = [0; 96];
    bytes[..48].copy_from_slice(x);
    bytes[48..].copy_from_slice(y);
    bytes
}

fn g2_bytes((x0, x1, y0, y1): &G2Point) -> [u8; 192] {
    let mut bytes = [0; 192];
    for (to, from) in bytes.chunks_exact_mut(48).zip([x0, x1, y0, y1]) {
        to.copy_from_slice(from);
    }
    bytes
}

// SAFETY of every `unsafe` block below: the pointers cover the byte lengths that the C types
// declare, all C types are byte arrays, and the output does not overlap an input.
impl Crypto for ZiskCrypto {
    fn sha256(&self, input: &[u8]) -> [u8; 32] {
        let mut output = zkvm_sha256_hash { data: [0; 32] };
        unsafe { zkvm_sha256(input.as_ptr(), input.len(), &mut output) };
        output.data
    }

    fn ripemd160(&self, input: &[u8]) -> [u8; 32] {
        let mut output = zkvm_ripemd160_hash { data: [0; 32] };
        unsafe { zkvm_ripemd160(input.as_ptr(), input.len(), &mut output) };
        output.data
    }

    fn blake2_compress(&self, rounds: u32, h: &mut [u64; 8], m: &[u64; 16], t: &[u64; 2], f: bool) {
        unsafe {
            zkvm_blake2f(
                rounds,
                h.as_mut_ptr().cast(),
                m.as_ptr().cast(),
                t.as_ptr().cast(),
                f.into(),
            )
        };
    }

    fn modexp(&self, base: &[u8], exp: &[u8], modulus: &[u8]) -> Result<Vec<u8>, PrecompileHalt> {
        let modulus_words = words(modulus);
        let result = match modulus_words.len() {
            1 if modulus_words[0] == 0 => return Ok(vec![0; modulus.len()]),
            5 | 6 => modexp_384(&words(base), exp, &modulus_words).to_vec(),
            _ => modexp_words(&words(base), &words(exp), &modulus_words),
        };
        let mut bytes = vec![0; modulus.len()];
        for (to, word) in bytes.rchunks_mut(8).zip(result) {
            to.copy_from_slice(&word.to_be_bytes()[8 - to.len()..]);
        }
        Ok(bytes)
    }

    fn secp256k1_ecrecover(
        &self,
        sig: &[u8; 64],
        recid: u8,
        msg: &[u8; 32],
    ) -> Result<[u8; 32], PrecompileHalt> {
        let key =
            recover_public_key(sig, recid, msg).ok_or(PrecompileHalt::Secp256k1RecoverFailed)?;
        let mut hash = keccak256(key).0;
        hash[..12].fill(0);
        Ok(hash)
    }

    fn secp256r1_verify_signature(&self, msg: &[u8; 32], sig: &[u8; 64], pk: &[u8; 64]) -> bool {
        let mut verified = false;
        let status = unsafe {
            zkvm_secp256r1_verify(
                msg.as_ptr().cast(),
                sig.as_ptr().cast(),
                pk.as_ptr().cast(),
                &mut verified,
            )
        };
        status == 0 && verified
    }

    fn bn254_g1_add(&self, p1: &[u8], p2: &[u8]) -> Result<[u8; 64], PrecompileHalt> {
        assert!(p1.len() == 64 && p2.len() == 64);
        let mut result = zkvm_bn254_g1_point { data: [0; 64] };
        let status =
            unsafe { zkvm_bn254_g1_add(p1.as_ptr().cast(), p2.as_ptr().cast(), &mut result) };
        check(status, PrecompileHalt::Bn254AffineGFailedToCreate)?;
        Ok(result.data)
    }

    fn bn254_g1_mul(&self, point: &[u8], scalar: &[u8]) -> Result<[u8; 64], PrecompileHalt> {
        assert!(point.len() == 64 && scalar.len() == 32);
        let mut result = zkvm_bn254_g1_point { data: [0; 64] };
        let status = unsafe {
            zkvm_bn254_g1_mul(point.as_ptr().cast(), scalar.as_ptr().cast(), &mut result)
        };
        check(status, PrecompileHalt::Bn254AffineGFailedToCreate)?;
        Ok(result.data)
    }

    fn bn254_pairing_check(&self, pairs: &[(&[u8], &[u8])]) -> Result<bool, PrecompileHalt> {
        let mut bytes = Vec::with_capacity(pairs.len() * 192);
        for (g1, g2) in pairs {
            assert!(g1.len() == 64 && g2.len() == 128);
            bytes.extend_from_slice(g1);
            bytes.extend_from_slice(g2);
        }
        let mut verified = false;
        let status =
            unsafe { zkvm_bn254_pairing(bytes.as_ptr().cast(), pairs.len(), &mut verified) };
        check(status, PrecompileHalt::Bn254AffineGFailedToCreate)?;
        Ok(verified)
    }

    fn verify_kzg_proof(
        &self,
        z: &[u8; 32],
        y: &[u8; 32],
        commitment: &[u8; 48],
        proof: &[u8; 48],
    ) -> Result<(), PrecompileHalt> {
        let mut verified = false;
        let status = unsafe {
            zkvm_kzg_point_eval(
                commitment.as_ptr().cast(),
                z.as_ptr().cast(),
                y.as_ptr().cast(),
                proof.as_ptr().cast(),
                &mut verified,
            )
        };
        if status == 0 && verified {
            Ok(())
        } else {
            Err(PrecompileHalt::BlobVerifyKzgProofFailed)
        }
    }

    fn bls12_381_g1_add(&self, a: G1Point, b: G1Point) -> Result<[u8; 96], PrecompileHalt> {
        let (a, b) = (g1_bytes(&a), g1_bytes(&b));
        let mut result = zkvm_bls12_381_g1_point { data: [0; 96] };
        let status =
            unsafe { zkvm_bls12_g1_add(a.as_ptr().cast(), b.as_ptr().cast(), &mut result) };
        check(status, PrecompileHalt::Bls12381G1NotOnCurve)?;
        Ok(result.data)
    }

    fn bls12_381_g1_msm(
        &self,
        pairs: &mut dyn Iterator<Item = Result<G1PointScalar, PrecompileHalt>>,
    ) -> Result<[u8; 96], PrecompileHalt> {
        let mut bytes = Vec::new();
        for pair in pairs {
            let (point, scalar) = pair?;
            bytes.extend_from_slice(&g1_bytes(&point));
            bytes.extend_from_slice(&scalar[..]);
        }
        let mut result = zkvm_bls12_381_g1_point { data: [0; 96] };
        let status =
            unsafe { zkvm_bls12_g1_msm(bytes.as_ptr().cast(), bytes.len() / 128, &mut result) };
        check(status, PrecompileHalt::Bls12381G1NotOnCurve)?;
        Ok(result.data)
    }

    fn bls12_381_g2_add(&self, a: G2Point, b: G2Point) -> Result<[u8; 192], PrecompileHalt> {
        let (a, b) = (g2_bytes(&a), g2_bytes(&b));
        let mut result = zkvm_bls12_381_g2_point { data: [0; 192] };
        let status =
            unsafe { zkvm_bls12_g2_add(a.as_ptr().cast(), b.as_ptr().cast(), &mut result) };
        check(status, PrecompileHalt::Bls12381G2NotOnCurve)?;
        Ok(result.data)
    }

    fn bls12_381_g2_msm(
        &self,
        pairs: &mut dyn Iterator<Item = Result<G2PointScalar, PrecompileHalt>>,
    ) -> Result<[u8; 192], PrecompileHalt> {
        let mut bytes = Vec::new();
        for pair in pairs {
            let (point, scalar) = pair?;
            bytes.extend_from_slice(&g2_bytes(&point));
            bytes.extend_from_slice(&scalar[..]);
        }
        let mut result = zkvm_bls12_381_g2_point { data: [0; 192] };
        let status =
            unsafe { zkvm_bls12_g2_msm(bytes.as_ptr().cast(), bytes.len() / 224, &mut result) };
        check(status, PrecompileHalt::Bls12381G2NotOnCurve)?;
        Ok(result.data)
    }

    fn bls12_381_pairing_check(
        &self,
        pairs: &[(G1Point, G2Point)],
    ) -> Result<bool, PrecompileHalt> {
        let mut bytes = Vec::with_capacity(pairs.len() * 288);
        for (g1, g2) in pairs {
            bytes.extend_from_slice(&g1_bytes(g1));
            bytes.extend_from_slice(&g2_bytes(g2));
        }
        let mut verified = false;
        let status =
            unsafe { zkvm_bls12_pairing(bytes.as_ptr().cast(), pairs.len(), &mut verified) };
        check(status, PrecompileHalt::Bls12381G1NotOnCurve)?;
        Ok(verified)
    }

    fn bls12_381_fp_to_g1(&self, fp: &[u8; 48]) -> Result<[u8; 96], PrecompileHalt> {
        let mut result = zkvm_bls12_381_g1_point { data: [0; 96] };
        let status = unsafe { zkvm_bls12_map_fp_to_g1(fp.as_ptr().cast(), &mut result) };
        check(status, PrecompileHalt::NonCanonicalFp)?;
        Ok(result.data)
    }

    fn bls12_381_fp2_to_g2(&self, fp2: ([u8; 48], [u8; 48])) -> Result<[u8; 192], PrecompileHalt> {
        let bytes = g1_bytes(&fp2);
        let mut result = zkvm_bls12_381_g2_point { data: [0; 192] };
        let status = unsafe { zkvm_bls12_map_fp2_to_g2(bytes.as_ptr().cast(), &mut result) };
        check(status, PrecompileHalt::NonCanonicalFp)?;
        Ok(result.data)
    }
}

impl CryptoProvider for ZiskCrypto {
    fn recover_signer_unchecked(
        &self,
        sig: &[u8; 65],
        msg: &[u8; 32],
    ) -> Result<Address, RecoveryError> {
        let (rs, recid) = sig.split_first_chunk().expect("65-byte signature");
        let key = recover_public_key(rs, recid[0], msg).ok_or_else(RecoveryError::new)?;
        Ok(Address::from_raw_public_key(&key))
    }

    fn verify_and_compute_signer_unchecked(
        &self,
        pubkey: &[u8; 65],
        sig: &[u8; 64],
        msg: &[u8; 32],
    ) -> Result<Address, RecoveryError> {
        let mut verified = false;
        let status = unsafe {
            zkvm_secp256k1_verify(
                msg.as_ptr().cast(),
                sig.as_ptr().cast(),
                pubkey[1..].as_ptr().cast(),
                &mut verified,
            )
        };
        if status == 0 && verified {
            Ok(Address::from_raw_public_key(&pubkey[1..]))
        } else {
            Err(RecoveryError::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ZiskCrypto;
    use evm2::{precompiles::DefaultCrypto, utils::left_pad_vec_be, Crypto};

    /// Deterministic bytes (SplitMix64).
    struct Bytes(u64);

    impl Bytes {
        fn take(&mut self, len: usize) -> Vec<u8> {
            (0..len)
                .map(|_| {
                    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
                    let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                    (z ^ (z >> 27))
                        .wrapping_mul(0x94d0_49bb_1331_11eb)
                        .to_le_bytes()[7]
                })
                .collect()
        }
    }

    /// `len` zero bytes, except for one.
    fn single(len: usize, index: usize, value: u8) -> Vec<u8> {
        let mut bytes = vec![0; len];
        bytes[index] = value;
        bytes
    }

    #[test]
    fn modexp_matches_evm2_for_every_modulus_length() {
        let mut bytes = Bytes(384);
        // Moduli of 33 to 48 bytes take the 384-bit circuit. The others take the ZisK library.
        for len in (1..=72).chain([96, 128, 200]) {
            let mut even = bytes.take(len);
            even[len - 1] &= 0xfe;
            let mut padded = bytes.take(len);
            padded[..len / 2].fill(0);
            let moduli = [
                vec![0; len],
                single(len, len - 1, 1),
                single(len, 0, 0x80),
                vec![0xff; len],
                bytes.take(len),
                even,
                padded,
            ];
            for modulus in &moduli {
                let bases = [
                    vec![],
                    vec![0; len],
                    single(len, len - 1, 2),
                    modulus.clone(),
                    vec![0xff; len],
                    bytes.take(2 * len + 1),
                ];
                let exps = [
                    vec![],
                    vec![0; 9],
                    vec![1],
                    vec![0, 0, 2],
                    vec![1, 0, 1],
                    bytes.take(9),
                ];
                for base in &bases {
                    for exp in &exps {
                        // The precompile pads what the crypto provider returns to the modulus length.
                        let output = |crypto: &dyn Crypto| {
                            let value = crypto.modexp(base, exp, modulus).unwrap();
                            left_pad_vec_be(&value, len).into_owned()
                        };
                        assert_eq!(
                            output(&ZiskCrypto),
                            output(&DefaultCrypto::new()),
                            "base={base:02x?} exp={exp:02x?} modulus={modulus:02x?}"
                        );
                    }
                }
            }
        }
    }
}
