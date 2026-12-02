from concurrent.futures import ThreadPoolExecutor
import gzip
import hashlib
import json
import multiprocessing
from functools import wraps
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import artifacts
import process_guard
import shared_memory


def isolated_worker_test(method):
    """Inject deterministic test hooks into a dedicated worker, as run() would spawn."""
    @wraps(method)
    def test(case):
        def exercise():
            with patch.object(process_guard, 'run', process_guard._supervise):
                method(case)
        child = multiprocessing.get_context('fork').Process(target=exercise)
        child.start()
        child.join(10)
        if child.is_alive():
            child.terminate()
            child.join(3)
            case.fail('injected worker test timed out')
        case.assertEqual(child.exitcode, 0)
    return test


class ArtifactTests(unittest.TestCase):
    def test_roundtrip_corruption_limit_and_no_clobber(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            path = root / 'input.bin'
            path.write_bytes(bytes(range(256)) * 500)
            original = artifacts.identity(path)
            record = artifacts.compress(path)
            self.assertFalse(path.exists())
            archive = root / record['path']
            artifacts.restore(archive, path, record)
            self.assertEqual(artifacts.identity(path), original)
            with self.assertRaises(FileExistsError):
                artifacts.restore(archive, path, record)
            with self.assertRaises(ValueError):
                artifacts.identity(archive, compressed=True, limit=10)
            archive.write_bytes(b'bad')
            with self.assertRaisesRegex(ValueError, 'archive identity'):
                artifacts.restore(archive, root / 'new.bin', record)


class SharedMemoryTests(unittest.TestCase):
    def objects(self, root):
        sid = 'sp1_AAAAAAAAAAAAAAAAAAAAAA=='
        records = []
        for name in (sid+'_m', sid+'_t', 'sem.'+sid+'_t_filled', 'sem.'+sid+'_t_empty'):
            path = root / name
            path.write_bytes(b'owned pages')
            info = path.stat()
            records.append({'name': name, 'device': info.st_dev, 'inode': info.st_ino, 'uid': info.st_uid})
        return records

    def test_exact_receipted_objects_only_and_idempotent_cleanup(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            resources = self.objects(root)
            unknown = root / 'unrelated-object'
            unknown.write_bytes(b'preserve')
            path = root / 'receipt.json'
            artifacts.exclusive_json(path, {'schema_version': 1, 'stage': 'sp1_owned_shared_memory',
                'producer_pid': 123, 'resources': resources})
            self.assertEqual(shared_memory.cleanup(path, 123, root)['status'], 'verified')
            self.assertTrue(all(not (root / item['name']).exists() for item in resources))
            self.assertEqual(unknown.read_bytes(), b'preserve')
            self.assertEqual(shared_memory.cleanup(path, 123, root)['objects'][0]['status'], 'already_removed')

    def test_changed_identity_or_producer_cannot_delete_any_objects(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            resources = self.objects(root)
            resources[1]['inode'] += 1
            receipt = root / 'receipt.json'
            artifacts.exclusive_json(receipt, {'schema_version': 1, 'stage': 'sp1_owned_shared_memory',
                                               'producer_pid': 123, 'resources': resources})
            with self.assertRaisesRegex(ValueError, 'producer mismatch'):
                shared_memory.cleanup(receipt, 124, root)
            with self.assertRaisesRegex(ValueError, 'identity changed'):
                shared_memory.cleanup(receipt, 123, root)
            self.assertTrue(all((root / item['name']).exists() for item in resources))

    def test_empty_incomplete_and_mixed_resource_sets_never_unlink(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            complete = self.objects(root)
            mixed = [dict(item) for item in complete]
            mixed[-1]['name'] = 'sem.sp1_BBBBBBBBBBBBBBBBBBBBBB==_t_empty'
            for index, records in enumerate(([], complete[:1], complete[:3], mixed)):
                path = root / f'incomplete-{index}.json'
                artifacts.exclusive_json(path, {'schema_version': 1, 'stage': 'sp1_owned_shared_memory',
                                               'producer_pid': 123, 'resources': records})
                with self.assertRaises(ValueError):
                    shared_memory.cleanup(path, 123, root)
                self.assertTrue(all((root / item['name']).exists() for item in complete))


class GuardTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.limits = dict(process_guard.DEFAULT_LIMITS, timeout_seconds=.3)

    @isolated_worker_test
    def test_missing_pidfd_permission_prevents_stage_start(self):
        marker = self.root / 'started'
        with patch.object(signal, 'pidfd_send_signal', side_effect=PermissionError):
            with self.assertRaises(PermissionError):
                process_guard.run(['touch', str(marker)], self.root, 'unsupported', self.limits)
        self.assertFalse(marker.exists())

    def test_unrelated_non_utf8_proc_comm_keeps_timeout_cleanup_available(self):
        script = ("import ctypes,time; ctypes.CDLL(None).prctl(15, ('é'*8).encode(), 0,0,0); "
                  "print('ready',flush=True); time.sleep(20)")
        with subprocess.Popen([sys.executable, '-c', script], stdout=subprocess.PIPE) as sibling:
            try:
                self.assertEqual(sibling.stdout.readline(), b'ready\n')
                self.assertIn(b'\xc3)', Path(f'/proc/{sibling.pid}/stat').read_bytes())
                pidfile = self.root / 'stage-pid'
                stage = f'import os,time,pathlib; pathlib.Path({str(pidfile)!r}).write_text(str(os.getpid())); time.sleep(2)'
                with self.assertRaisesRegex(process_guard.StageFailure, 'wall_time_limit'):
                    process_guard.run([sys.executable, '-c', stage], self.root, 'non-utf8', self.limits)
                self.assertFalse(Path(f'/proc/{int(pidfile.read_text())}').exists())
                self.assertIsNone(sibling.poll())
            finally:
                sibling.terminate()

    def test_existing_unrelated_child_survives_success_and_timeout(self):
        sibling = subprocess.Popen(['sleep', '30'], start_new_session=True)
        try:
            process_guard.run(['true'], self.root, 'success', self.limits)
            self.assertIsNone(sibling.poll())
            with self.assertRaisesRegex(process_guard.StageFailure, 'wall_time_limit'):
                process_guard.run(['sleep', '2'], self.root, 'timeout', self.limits)
            self.assertIsNone(sibling.poll())
        finally:
            sibling.terminate()
            sibling.wait(timeout=3)

    def test_concurrent_runs_do_not_claim_each_others_children(self):
        with ThreadPoolExecutor(max_workers=2) as pool:
            long = pool.submit(process_guard.run, ['sleep', '.6'], self.root, 'long',
                               dict(self.limits, timeout_seconds=3))
            short = pool.submit(process_guard.run, ['sleep', '5'], self.root, 'short', self.limits)
            with self.assertRaisesRegex(process_guard.StageFailure, 'wall_time_limit'):
                short.result(timeout=4)
            self.assertEqual(long.result(timeout=4)['exit_code'], 0)

    def test_timeout_terminates_descendants(self):
        pidfile = self.root / 'child.pid'
        script = ('import subprocess,time,pathlib; '
                  'p=subprocess.Popen(["sleep","30"]); '
                  f'pathlib.Path({str(pidfile)!r}).write_text(str(p.pid)); time.sleep(30)')
        with self.assertRaisesRegex(process_guard.StageFailure, 'wall_time_limit'):
            process_guard.run([sys.executable, '-c', script], self.root, 'timeout', self.limits)
        pid = int(pidfile.read_text())
        self.assertFalse(Path(f'/proc/{pid}').exists())
        self.assertEqual(artifacts.read_json(self.root / 'timeout-outcome.json')['failure'], 'wall_time_limit')

    def test_detached_child_surviving_leader_is_failure_and_is_killed(self):
        pidfile = self.root / 'child.pid'
        script = ('import subprocess,pathlib; '
                  'p=subprocess.Popen(["sleep","30"],start_new_session=True); '
                  f'pathlib.Path({str(pidfile)!r}).write_text(str(p.pid))')
        with self.assertRaisesRegex(process_guard.StageFailure, 'descendants_survived_leader'):
            process_guard.run([sys.executable, '-c', script], self.root, 'orphan', self.limits)
        self.assertFalse(Path(f'/proc/{int(pidfile.read_text())}').exists())

    @isolated_worker_test
    def test_detached_child_born_after_last_resource_snapshot_is_killed(self):
        release, pidfile, ready = (self.root / name for name in ('release', 'late.pid', 'ready'))
        script = ('import subprocess,pathlib,time; '
                  f'pathlib.Path({str(ready)!r}).touch(); '
                  f'release=pathlib.Path({str(release)!r}); '
                  'exec("while not release.exists(): time.sleep(.005)"); '
                  'p=subprocess.Popen(["sleep","30"],start_new_session=True); '
                  f'pathlib.Path({str(pidfile)!r}).write_text(str(p.pid)); time.sleep(30)')
        original = process_guard.tree

        def late_snapshot(known):
            deadline = time.monotonic() + 3
            while not ready.exists() and time.monotonic() < deadline:
                time.sleep(.005)
            self.assertTrue(ready.exists())
            captured, live, pss = original(known)
            release.touch()
            while not pidfile.exists() and time.monotonic() < deadline:
                time.sleep(.005)
            self.assertTrue(pidfile.exists())
            # Force termination using the snapshot from before the detached child existed.
            return captured, live, 7000 * artifacts.MIB

        with patch.object(process_guard, 'tree', side_effect=late_snapshot):
            with self.assertRaisesRegex(process_guard.StageFailure, 'process_tree_pss_limit'):
                process_guard.run([sys.executable, '-c', script], self.root, 'late', self.limits)
        self.assertFalse(Path(f'/proc/{int(pidfile.read_text())}').exists())

    def test_output_size_is_enforced(self):
        self.limits['output_mib'] = 1
        output = self.root / 'large.bin'
        script = f'import pathlib,time; pathlib.Path({str(output)!r}).write_bytes(b"x"*2000000); time.sleep(10)'
        with self.assertRaisesRegex(process_guard.StageFailure, 'output_size_limit'):
            process_guard.run([sys.executable, '-c', script], self.root, 'large', self.limits, [output])

    def test_sp1_sparse_shared_memory_is_not_subject_to_artifact_fsize_limit(self):
        script = ('import os; fd=os.memfd_create("sp1-sparse-memory"); '
                  'os.ftruncate(fd, 4*1024**3); os.close(fd); print("sparse allocation completed")')
        process_guard.run([sys.executable, '-c', script], self.root, 'sp1', self.limits)
        record = artifacts.read_json(self.root / 'sp1-outcome.json')
        self.assertEqual(record['exit_code'], 0)
        self.assertFalse(record['kernel_file_size_cap'])
        self.assertIn(b'sparse allocation completed', (self.root / 'sp1.log').read_bytes())

    def test_sp1_log_cap_is_strict_without_kernel_fsize_limit(self):
        self.limits.update(log_mib=1, timeout_seconds=5)
        script = 'import os; [os.write(1,b"x"*65536) for _ in range(64)]'
        with self.assertRaisesRegex(process_guard.StageFailure, 'log_size_limit'):
            process_guard.run([sys.executable, '-c', script], self.root, 'sp1', self.limits)
        self.assertEqual((self.root / 'sp1.log').stat().st_size, artifacts.MIB)

    @isolated_worker_test
    def test_forced_stop_removes_only_full_receipted_owned_resources(self):
        resource_path = self.root / 'sp1-resources.json'
        unknown = self.root / 'unrelated-shared-object'
        unknown.write_bytes(b'preserve')
        script = f'''import os,json,pathlib,time
root=pathlib.Path({str(self.root)!r})
sid="sp1_AAAAAAAAAAAAAAAAAAAAAA=="
records=[]
for name in (sid+'_m',sid+'_t','sem.'+sid+'_t_filled','sem.'+sid+'_t_empty'):
    path=root/name
    path.write_bytes(b'owned pages')
    info=path.stat()
    records.append({{'name':name,'device':info.st_dev,'inode':info.st_ino,'uid':info.st_uid}})
pathlib.Path({str(resource_path)!r}).write_text(json.dumps({{"schema_version":1,"stage":"sp1_owned_shared_memory","producer_pid":os.getpid(),"resources":records}}))
time.sleep(30)
'''
        with patch.object(process_guard, 'cleanup_shared_memory',
                          side_effect=lambda path, pid: shared_memory.cleanup(path, pid, self.root)):
            with self.assertRaisesRegex(process_guard.StageFailure, 'wall_time_limit'):
                process_guard.run([sys.executable, '-c', script], self.root, 'sp1', self.limits,
                                  resource_receipt=resource_path)
        outcome = artifacts.read_json(self.root / 'sp1-outcome.json')
        self.assertEqual(outcome['shared_memory_cleanup']['status'], 'verified')
        self.assertEqual([obj['status'] for obj in outcome['shared_memory_cleanup']['objects']], ['unlinked'] * 4)
        self.assertEqual(unknown.read_bytes(), b'preserve')

    @isolated_worker_test
    def test_closed_stdout_does_not_busy_poll_resource_accounting(self):
        script = 'import os,time; os.close(1); os.close(2); time.sleep(.3)'
        with patch.object(process_guard, 'tree', return_value=({}, set(), 0)) as monitor:
            process_guard.run([sys.executable, '-c', script], self.root, 'quiet',
                              dict(self.limits, timeout_seconds=2))
        self.assertLess(monitor.call_count, 20)

    @isolated_worker_test
    def test_fast_exit_retains_final_stdout_and_stderr_after_resource_sample(self):
        original = process_guard.tree
        for code in (0, 4):
            calls = []

            def delayed_snapshot(known):
                result = original(known)
                if not calls:
                    calls.append(True)
                    time.sleep(.2)
                return result

            script = ('import sys,time; time.sleep(.05); print("FINAL_STDOUT"); '
                      f'print("FINAL_ERROR_EXPLANATION",file=sys.stderr); sys.exit({code})')
            stage = f'fast-{code}'
            with patch.object(process_guard, 'tree', side_effect=delayed_snapshot):
                if code:
                    with self.assertRaisesRegex(process_guard.StageFailure, 'nonzero_exit'):
                        process_guard.run([sys.executable, '-c', script], self.root, stage, self.limits)
                else:
                    process_guard.run([sys.executable, '-c', script], self.root, stage, self.limits)
            self.assertIn(b'FINAL_STDOUT', (self.root / f'{stage}.log').read_bytes())
            self.assertIn(b'FINAL_ERROR_EXPLANATION', (self.root / f'{stage}.log').read_bytes())

    @isolated_worker_test
    def test_child_born_during_last_sample_cannot_escape_success_path(self):
        release, pidfile = self.root / 'release-success', self.root / 'success-child.pid'
        script = ('import subprocess,pathlib,time; '
                  f'release=pathlib.Path({str(release)!r}); '
                  'exec("while not release.exists(): time.sleep(.005)"); '
                  'p=subprocess.Popen(["sleep","30"],start_new_session=True); '
                  f'pathlib.Path({str(pidfile)!r}).write_text(str(p.pid))')
        original = process_guard.tree
        calls = []

        def delayed_snapshot(known):
            result = original(known)
            if not calls:
                calls.append(True)
                release.touch()
                time.sleep(.2)
            return result

        with patch.object(process_guard, 'tree', side_effect=delayed_snapshot):
            with self.assertRaisesRegex(process_guard.StageFailure, 'descendants_survived_leader'):
                process_guard.run([sys.executable, '-c', script], self.root, 'last-sample', self.limits)
        self.assertFalse(Path(f'/proc/{int(pidfile.read_text())}').exists())

    @isolated_worker_test
    def test_pss_failure(self):
        with patch.object(process_guard, 'tree', return_value=({}, set(), 7000 * artifacts.MIB)):
            with self.assertRaisesRegex(process_guard.StageFailure, 'process_tree_pss_limit'):
                process_guard.run([sys.executable, '-c', 'import time; time.sleep(10)'],
                                  self.root, 'memory', self.limits)

    def test_caller_death_cleans_a_detached_grandchild(self):
        pidfile = self.root / 'detached.pid'
        outcome = self.root / 'parent-death-outcome.json'
        stage = ('import pathlib,subprocess,time; p=subprocess.Popen(["sleep","30"],start_new_session=True); '
                 f'pathlib.Path({str(pidfile)!r}).write_text(str(p.pid)); time.sleep(30)')
        supervisor = ('import sys; from pathlib import Path; '
                      f'sys.path.insert(0, {str(Path(process_guard.__file__).parent)!r}); import process_guard; '
                      f'process_guard.run([sys.executable, "-c", {stage!r}], Path({str(self.root)!r}), '
                      '"parent-death", process_guard.DEFAULT_LIMITS)')
        caller = subprocess.Popen([sys.executable, '-c', supervisor], stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 5
            while not pidfile.exists() and time.monotonic() < deadline:
                time.sleep(.01)
            self.assertTrue(pidfile.exists())
            caller.kill()
            caller.wait(timeout=3)
            while not outcome.exists() and time.monotonic() < deadline:
                time.sleep(.01)
            self.assertIn('InterruptedError', artifacts.read_json(outcome)['failure'])
            self.assertFalse(Path(f'/proc/{int(pidfile.read_text())}').exists())
        finally:
            if caller.poll() is None:
                caller.kill()
                caller.wait()

    def test_sigterm_cleanup(self):
        pidfile = self.root / 'cancel.pid'
        script = self.root / 'supervisor.py'
        script.write_text('import sys\n' +
            f'sys.path.insert(0, {str(Path(process_guard.__file__).parent)!r})\n' +
            'from pathlib import Path\nimport process_guard\n' +
            f'root=Path({str(self.root)!r})\n' +
            f'code="import os,time,pathlib; pathlib.Path({str(pidfile)!r}).write_text(str(os.getpid())); time.sleep(30)"\n' +
            'process_guard.run([sys.executable,"-c",code],root,"cancel",dict(process_guard.DEFAULT_LIMITS))\n')
        parent = subprocess.Popen([sys.executable, str(script)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 3
            while not pidfile.exists() and time.monotonic() < deadline:
                time.sleep(.02)
            self.assertTrue(pidfile.exists())
            parent.send_signal(signal.SIGTERM)
            self.assertNotEqual(parent.wait(timeout=5), 0)
            self.assertFalse(Path(f'/proc/{int(pidfile.read_text())}').exists())
            self.assertIn('InterruptedError', artifacts.read_json(self.root / 'cancel-outcome.json')['failure'])
        finally:
            if parent.poll() is None:
                parent.kill()
                parent.wait()


if __name__ == '__main__':
    unittest.main()
