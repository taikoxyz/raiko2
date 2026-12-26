use crate::crypto::install_guest_crypto;
use evm2::{
    interpreter::GasTracker,
    precompiles::{
        blake2, bls12_381, bn254, hash, identity, kzg_point_evaluation, modexp, secp256k1,
        PrecompileResult,
    },
};
use raiko2_primitives::PrecompileLabInput;

const BLS12_G1ADD: u8 = 0x0b;
const BLS12_G1MSM: u8 = 0x0c;
const BLS12_G2ADD: u8 = 0x0d;
const BLS12_G2MSM: u8 = 0x0e;
const BLS12_PAIRING: u8 = 0x0f;
const BLS12_MAP_FP_TO_G1: u8 = 0x10;
const BLS12_MAP_FP2_TO_G2: u8 = 0x11;

pub fn execute_precompile(input: &PrecompileLabInput) -> u64 {
    install_guest_crypto();
    assert_eq!(
        input.input.len(),
        usize::try_from(input.input_size).expect("input size too large"),
        "precompile input length does not match input_size"
    );

    // Measure the precompile body without charging transaction or CALL overhead.
    let run: fn(&[u8], &mut GasTracker) -> PrecompileResult = match input.address {
        0x01 => secp256k1::run,
        0x02 => hash::run_sha256,
        0x03 => hash::run_ripemd160,
        0x04 => identity::run,
        0x05 => modexp::run_osaka,
        0x06 => bn254::add::run_istanbul,
        0x07 => bn254::mul::run_istanbul,
        0x08 => bn254::pair::run_istanbul,
        0x09 => blake2::run,
        0x0a => kzg_point_evaluation::run,
        BLS12_G1ADD => bls12_381::g1_add::run,
        BLS12_G1MSM => bls12_381::g1_msm::run,
        BLS12_G2ADD => bls12_381::g2_add::run,
        BLS12_G2MSM => bls12_381::g2_msm::run,
        BLS12_PAIRING => bls12_381::pairing::run,
        BLS12_MAP_FP_TO_G1 => bls12_381::map_fp_to_g1::run,
        BLS12_MAP_FP2_TO_G2 => bls12_381::map_fp2_to_g2::run,
        address => panic!("unsupported precompile address 0x{address:02x}"),
    };
    let mut accumulator = 0u64;
    for _ in 0..input.target_count {
        let mut gas = GasTracker::new(input.target_raw_gas);
        let output = run(&input.input, &mut gas).expect("precompile lab execution");
        fold_bytes(&mut accumulator, &gas.spent().to_be_bytes());
        fold_bytes(&mut accumulator, output.bytes());
    }
    accumulator
}

fn fold_bytes(accumulator: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *accumulator = accumulator
            .wrapping_mul(16_777_619)
            .wrapping_add(u64::from(*byte));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        execute_precompile, BLS12_G1ADD, BLS12_G1MSM, BLS12_G2ADD, BLS12_G2MSM,
        BLS12_MAP_FP2_TO_G2, BLS12_MAP_FP_TO_G1, BLS12_PAIRING,
    };
    use alloy_primitives::{hex, Address};
    use evm2::{
        interpreter::GasTracker,
        precompiles::{self, kzg_point_evaluation as kzg},
        PrecompileHalt,
    };
    use raiko2_primitives::PrecompileLabInput;

    const GAS_COST: u64 = 50_000;
    const RETURN_VALUE: [u8; 64] = hex!(
        "0000000000000000000000000000000000000000000000000000000000001000"
        "73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000001"
    );

    fn kzg_to_versioned_hash(commitment: &[u8]) -> [u8; 32] {
        let mut hash = evm2::crypto().sha256(commitment);
        hash[0] = 1;
        hash
    }

    fn kzg_halt(input: &[u8], limit: u64) -> PrecompileHalt {
        kzg::run(input, &mut GasTracker::new(limit))
            .unwrap_err()
            .as_halt()
            .unwrap()
            .clone()
    }

    #[test]
    fn point_evaluation_preserves_evm_output_and_halts() {
        super::install_guest_crypto();
        let mut input = kzg_input();
        let mut gas = GasTracker::new(GAS_COST);
        let result = kzg::run(&input, &mut gas).unwrap();
        assert_eq!(gas.spent(), GAS_COST);
        assert_eq!(result.bytes(), RETURN_VALUE);
        assert_eq!(kzg_halt(&input, GAS_COST - 1), PrecompileHalt::OutOfGas);
        assert_eq!(
            kzg_halt(&input[1..], GAS_COST),
            PrecompileHalt::BlobInvalidInputLength
        );
        input[0] ^= 1;
        assert_eq!(
            kzg_halt(&input, GAS_COST),
            PrecompileHalt::BlobMismatchedVersion
        );
        input[0] ^= 1;
        input[95] ^= 1; // Change y, leaving the commitment and proof well formed.
        assert_eq!(
            kzg_halt(&input, GAS_COST),
            PrecompileHalt::BlobVerifyKzgProofFailed
        );
    }

    #[test]
    fn point_evaluation_checks_canonical_encodings_even_for_zero_polynomial() {
        super::install_guest_crypto();
        let mut input = [0u8; 192];
        // The zero polynomial has both commitment and proof at infinity.
        input[96] = 0xc0;
        input[144] = 0xc0;
        let hash = kzg_to_versioned_hash(&input[96..144]);
        input[..32].copy_from_slice(&hash);
        kzg::run(&input, &mut GasTracker::new(GAS_COST)).unwrap();

        // Reducing either field element modulo r would incorrectly accept these cases.
        for offset in [32, 64] {
            let mut invalid = input;
            invalid[offset..offset + 32].copy_from_slice(&RETURN_VALUE[32..]);
            assert_eq!(
                kzg_halt(&invalid, GAS_COST),
                PrecompileHalt::BlobVerifyKzgProofFailed
            );
        }
        for offset in [96, 144] {
            let mut invalid = input;
            invalid[offset + 47] = 1; // Nonzero payload on the infinity encoding.
            let hash = kzg_to_versioned_hash(&invalid[96..144]);
            invalid[..32].copy_from_slice(&hash);
            assert_eq!(
                kzg_halt(&invalid, GAS_COST),
                PrecompileHalt::BlobVerifyKzgProofFailed
            );
        }
    }

    #[test]
    fn executes_identity_precompile() {
        let input = PrecompileLabInput {
            case: "identity".to_string(),
            scenario: "precompile".to_string(),
            address: 0x04,
            target_count: 2,
            input_size: 4,
            target_raw_gas: 18,
            input: vec![1, 2, 3, 4],
        };

        assert_eq!(execute_precompile(&input), 17_038_852_816_345_152_088);
    }

    #[test]
    fn executes_sha256_precompile() {
        let input = PrecompileLabInput {
            case: "sha256".to_string(),
            scenario: "precompile".to_string(),
            address: 0x02,
            target_count: 2,
            input_size: 4,
            target_raw_gas: 72,
            input: vec![1, 2, 3, 4],
        };

        assert_eq!(execute_precompile(&input), 9_642_285_179_492_196_210);
    }

    #[test]
    fn bls12_lab_addresses_match_eip2537() {
        let entries: [(u8, precompiles::Precompile); 7] = [
            (BLS12_G1ADD, precompiles::BLS12_381_G1_ADD()),
            (BLS12_G1MSM, precompiles::BLS12_381_G1_MSM()),
            (BLS12_G2ADD, precompiles::BLS12_381_G2_ADD()),
            (BLS12_G2MSM, precompiles::BLS12_381_G2_MSM()),
            (BLS12_PAIRING, precompiles::BLS12_381_PAIRING()),
            (BLS12_MAP_FP_TO_G1, precompiles::BLS12_381_MAP_FP_TO_G1()),
            (BLS12_MAP_FP2_TO_G2, precompiles::BLS12_381_MAP_FP2_TO_G2()),
        ];
        for (address, precompile) in entries {
            assert_eq!(precompile.address(), Address::with_last_byte(address));
        }
    }

    #[test]
    #[should_panic(expected = "unsupported precompile address 0x12")]
    fn rejects_legacy_bls12_map_fp_to_g1_address() {
        execute_precompile(&precompile_input(0x12));
    }

    #[test]
    #[should_panic(expected = "unsupported precompile address 0x13")]
    fn rejects_legacy_bls12_map_fp2_to_g2_address() {
        execute_precompile(&precompile_input(0x13));
    }

    #[test]
    fn executes_all_direct_body_precompiles() {
        for (case, address, target_raw_gas, input) in [
            ("ecrecover", 0x01, 3_000, ecrecover_input()),
            ("sha256", 0x02, 72, vec![0u8; 32]),
            ("ripemd160", 0x03, 720, vec![0u8; 32]),
            ("identity", 0x04, 18, vec![0u8; 32]),
            ("modexp", 0x05, 500, modexp_input()),
            ("bn128_add", 0x06, 150, vec![0u8; 128]),
            ("bn128_mul", 0x07, 6_000, vec![0u8; 96]),
            ("bn128_pairing", 0x08, 79_000, vec![0u8; 192]),
            ("blake2f", 0x09, 12, blake2f_input()),
            ("point_evaluation", 0x0a, 50_000, kzg_input()),
            ("bls12_g1add", BLS12_G1ADD, 375, vec![0u8; 256]),
            ("bls12_g1msm", BLS12_G1MSM, 12_000, vec![0u8; 160]),
            ("bls12_g2add", BLS12_G2ADD, 600, vec![0u8; 512]),
            ("bls12_g2msm", BLS12_G2MSM, 22_500, vec![0u8; 288]),
            ("bls12_pairing", BLS12_PAIRING, 70_300, vec![0u8; 384]),
            (
                "bls12_map_fp_to_g1",
                BLS12_MAP_FP_TO_G1,
                5_500,
                vec![0u8; 64],
            ),
            (
                "bls12_map_fp2_to_g2",
                BLS12_MAP_FP2_TO_G2,
                23_800,
                vec![0u8; 128],
            ),
        ] {
            let input = PrecompileLabInput {
                case: case.to_string(),
                scenario: "precompile".to_string(),
                address,
                target_count: 1,
                input_size: input.len() as u64,
                target_raw_gas,
                input,
            };

            execute_precompile(&input);
        }
    }

    fn ecrecover_input() -> Vec<u8> {
        let mut input = Vec::new();
        input.extend([
            0x6b, 0x6f, 0x6f, 0x74, 0x68, 0x65, 0x6e, 0x65, 0x76, 0x65, 0x72, 0x67, 0x6f, 0x6e,
            0x6e, 0x61, 0x67, 0x69, 0x76, 0x65, 0x79, 0x6f, 0x75, 0x72, 0x6d, 0x69, 0x6e, 0x64,
            0x6f, 0x6e, 0x6e, 0x61,
        ]);
        input.extend([0u8; 31]);
        input.push(27);
        input.extend([
            0xb5, 0x0b, 0xb6, 0x79, 0x5f, 0x31, 0x74, 0x8a, 0x4d, 0x37, 0xc3, 0xa9, 0x7e, 0xbd,
            0x06, 0xa2, 0x2e, 0xa3, 0x37, 0x71, 0x04, 0x0f, 0x5c, 0x05, 0xd6, 0xe2, 0xbb, 0x2d,
            0x38, 0xc6, 0x22, 0x7c, 0x34, 0x3b, 0x66, 0x59, 0xdb, 0x96, 0x99, 0x59, 0xd9, 0xfd,
            0xdb, 0x44, 0xbd, 0x0d, 0xd9, 0xb9, 0xdd, 0x47, 0x66, 0x6a, 0xb5, 0x28, 0x71, 0x90,
            0x1d, 0x17, 0x61, 0xeb, 0x82, 0xec, 0x87, 0x22,
        ]);
        input
    }

    fn precompile_input(address: u8) -> PrecompileLabInput {
        PrecompileLabInput {
            case: "unsupported".to_string(),
            scenario: "precompile".to_string(),
            address,
            target_count: 1,
            ..Default::default()
        }
    }

    fn modexp_input() -> Vec<u8> {
        let mut input = Vec::new();
        for len in [1u8, 1, 1] {
            input.extend([0u8; 31]);
            input.push(len);
        }
        input.extend([2, 3, 5]);
        input
    }

    fn blake2f_input() -> Vec<u8> {
        let mut input = vec![0u8; 213];
        input[..4].copy_from_slice(&12u32.to_be_bytes());
        input[212] = 1;
        input
    }

    fn kzg_input() -> Vec<u8> {
        let mut input = Vec::new();
        input.extend(hex_bytes(
            "01e798154708fe7789429634053cbf9f99b619f9f084048927333fce637f549b",
        ));
        input.extend(hex_bytes(
            "73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000000",
        ));
        input.extend(hex_bytes(
            "1522a4a7f34e1ea350ae07c29c96c7e79655aa926122e95fe69fcbd932ca49e9",
        ));
        input.extend(hex_bytes(
            "8f59a8d2a1a625a17f3fea0fe5eb8c896db3764f3185481bc22f91b4aaffcca25f26936857bc3a7c2539ea8ec3a952b7",
        ));
        input.extend(hex_bytes(
            "a62ad71d14c5719385c0686f1871430475bf3a00f0aa3f7b8dd99a9abc2160744faf0070725e00b60ad9a026a15b1a8c",
        ));
        input
    }

    fn hex_bytes(value: &str) -> Vec<u8> {
        (0..value.len())
            .step_by(2)
            .map(|idx| u8::from_str_radix(&value[idx..idx + 2], 16).expect("hex byte"))
            .collect()
    }
}
