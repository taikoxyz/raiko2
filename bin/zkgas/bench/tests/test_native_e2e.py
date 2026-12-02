"""Small real fixture -> native JSON -> Python validator integration check."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

BENCH = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BENCH))
import unzen_guard_collector_parity as parity
import unzen_guard_formula as formula
import unzen_guard_corner_report as corner


REQUIRED_ENV = ('ZKGAS_FIXTURE_BIN', 'ZKGAS_NATIVE_BIN')
MISSING_ENV = [name for name in REQUIRED_ENV if not os.environ.get(name)]


@unittest.skipIf(MISSING_ENV, 'requires compiled fixture and native binaries')
class NativeValidatorIntegration(unittest.TestCase):
    def test_real_two_block_reports_validate_and_reprice(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            request = root / 'request.json'
            request.write_text(json.dumps(dict(schema_version=1, program=dict(
                code_hex='0x00', input_hex='0x', expected_route_counts={'opcode:0x00': 2},
                block_count=2))))
            source = root / 'input.bin'
            subprocess.run([os.environ['ZKGAS_FIXTURE_BIN'], '--input', str(request),
                            '--execution-profile', 'evm-gas-only', '--output', str(root / 'input.json'),
                            '--output-bincode', str(source), '--report', str(root / 'fixture.json')],
                           check=True, capture_output=True, timeout=60)
            native = Path(os.environ['ZKGAS_NATIVE_BIN'])
            manifest = dict(native_executable_sha256=hashlib.sha256(native.read_bytes()).hexdigest(),
                            reference_executable_sha256='0' * 64, execution_profile='evm-gas-only')
            row = dict(input_sha256=hashlib.sha256(source.read_bytes()).hexdigest(),
                       canonical_byte_length=source.stat().st_size)
            reports = {}
            for mode in ('disabled', 'reserves-only'):
                output = root / (mode + '.json')
                subprocess.run([str(native), '--input-bincode', str(source), '--collector', mode,
                                '--execution-profile', 'evm-gas-only', '--output', str(output)],
                               check=True, capture_output=True, timeout=60)
                reports[mode] = parity.parse_json(output.read_bytes())
                parity.validate_report(reports[mode], row, manifest, mode)
            reserve = reports['reserves-only']
            self.assertEqual(formula.check_report(reserve), 2)
            self.assertEqual(reports['disabled']['observations']['public_output'],
                             reserve['observations']['public_output'])
            self.assertEqual([b['raw_unzen'] for b in reports['disabled']['observations']['blocks']],
                             [b['raw_unzen'] for b in reserve['observations']['blocks']])
            profiles = {p['profile']: p for p in reserve['profiles']}
            normalized = dict(input_sha256=row['input_sha256'], block_count=2,
                              unzen_per_block=[b['raw_unzen'] for b in reserve['observations']['blocks']],
                              linear_per_block=[b['total_pgu_equivalent'] for b in profiles['linear-key']['blocks']],
                              pair_aware_per_block=[b['total_pgu_equivalent'] for b in profiles['pair-aware']['blocks']])
            checked = corner.validate_guard_quotes([normalized], {row['input_sha256']: reserve})
            self.assertEqual(checked['status'], 'complete')


if __name__ == '__main__':
    if MISSING_ENV:
        raise SystemExit(f"Missing required native test environment: {', '.join(MISSING_ENV)}")
    unittest.main()
