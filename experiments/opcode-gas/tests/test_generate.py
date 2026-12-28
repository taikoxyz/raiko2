import pathlib
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "experiments" / "opcode-gas"))

import opcode_gas


class GenerateTests(unittest.TestCase):
    def test_opcode_templates_count_the_target_opcode(self):
        for opcode in opcode_gas.PURE_OPCODE_DEFAULTS:
            case = opcode_gas.default_opcode_case(opcode)
            for count in (0, 3):
                with self.subTest(name=case.name, template=case.template, count=count):
                    generated = opcode_gas.build_bytecode(case, count)

                    self.assertEqual(generated.opcode_counts.get(opcode, 0), count)
                    self.assertTrue(generated.bytes_hex.endswith("00"))

    def test_precompile_templates_emit_expected_input_sizes(self):
        cases = [
            ("ecrecover", 0x01, "precompile_ecrecover_valid", 128),
            ("ripemd160", 0x03, "precompile_fixed_32", 32),
            ("modexp", 0x05, "precompile_modexp_small", 99),
            ("bn128_add", 0x06, "precompile_bn254_add", 128),
            ("bn128_mul", 0x07, "precompile_bn254_mul", 96),
            ("bn128_pairing", 0x08, "precompile_bn254_pairing", 192),
            ("blake2f", 0x09, "precompile_blake2f_12_rounds", 213),
            ("point_evaluation", 0x0A, "precompile_kzg_point_evaluation", 192),
            ("bls12_g1add", 0x0B, "precompile_bls12_g1add_zero", 256),
            ("bls12_g1msm", 0x0C, "precompile_bls12_g1msm_zero", 160),
            ("bls12_g2add", 0x0D, "precompile_bls12_g2add_zero", 512),
            ("bls12_g2msm", 0x0E, "precompile_bls12_g2msm_zero", 288),
            ("bls12_pairing", 0x0F, "precompile_bls12_pairing_zero", 384),
            ("bls12_map_fp_to_g1", 0x10, "precompile_bls12_map_fp_to_g1_zero", 64),
            ("bls12_map_fp2_to_g2", 0x11, "precompile_bls12_map_fp2_to_g2_zero", 128),
        ]

        for name, address, template, input_size in cases:
            with self.subTest(name=name):
                case = opcode_gas.default_precompile_case(address)

                encoded = opcode_gas.build_precompile_input(case)

                self.assertEqual(case.name, name)
                self.assertEqual(case.template, template)
                self.assertEqual(case.input_size, input_size)
                self.assertEqual(len(bytes.fromhex(encoded.removeprefix("0x"))), input_size)


if __name__ == "__main__":
    unittest.main()
