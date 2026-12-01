"""Linux sequential process supervisor, including orphaned/escaped descendants."""
from contextlib import contextmanager
import ctypes
import errno
import json
import os
from pathlib import Path
import resource
import select
import shutil
import signal
import subprocess
import sys
import threading
import time

from artifacts import MIB, exclusive_json, require
from shared_memory import cleanup as cleanup_shared_memory


DEFAULT_LIMITS = dict(pss_mib=6144, min_free_mib=256, output_mib=192, log_mib=16, timeout_seconds=600)


class _CallerInterrupted(Exception):
    # selectors retries InterruptedError from its underlying poll syscall.
    pass


class StageFailure(RuntimeError):
    def __init__(self, stage, failure, exit_code=None):
        self.stage, self.failure, self.exit_code = stage, failure, exit_code
        super().__init__(f'{stage}: {failure} (exit={exit_code})')


def process_stat(pid):
    fields = Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')', 1)[1].split()
    return int(fields[1]), int(fields[19]), fields[0]


def process_table():
    table = {}
    for entry in Path('/proc').iterdir():
        if not entry.name.isdigit():
            continue
        try:
            table[int(entry.name)] = process_stat(entry.name)
        except (FileNotFoundError, ProcessLookupError):
            continue
    return table


def ownership(known):
    table = process_table()
    # This interpreter is dedicated to one invocation. Its only direct children are
    # the stage leader and descendants orphaned into this subreaper. Group/leader
    # numbers may be reused after exit and confer no ownership.
    owned = {pid for pid, row in table.items() if row[0] == os.getpid()}
    owned.update(pid for pid, start in known.items() if pid in table and table[pid][1] == start)
    while True:
        expanded = owned | {pid for pid, row in table.items() if row[0] in owned}
        if expanded == owned:
            break
        owned = expanded
    known.update({pid: table[pid][1] for pid in owned if pid in table})
    live = {pid for pid in owned if pid in table and table[pid][2] != b'Z'}
    return known, live, table


def tree(known):
    known, live, _ = ownership(known)
    pss = 0
    for pid in live | {os.getpid()}:
        try:
            rows = Path(f'/proc/{pid}/smaps_rollup').read_text().splitlines()
        except (FileNotFoundError, ProcessLookupError):
            continue
        values = [line.split() for line in rows if line.startswith('Pss:')]
        require(len(values) == 1 and values[0][2] == 'kB', 'PSS accounting unavailable')
        pss += int(values[0][1]) * 1024
    return known, live, pss


def terminate(process, known):
    # A child can fork/detach after the last resource sample. Repeated ownership scans
    # discover those children through their parent or the runner's subreaper adoption.
    # Cleanup must remain available even when reading PSS itself failed.
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        known, _, table = ownership(known)
        for pid, started in known.items():
            if pid not in table or table[pid][1] != started:
                continue
            # An fd addresses this process instance even when its numeric PID is
            # reused between checking /proc and sending the signal.
            try:
                fd = os.pidfd_open(pid)
                try:
                    if process_stat(pid)[1] == started:
                        signal.pidfd_send_signal(fd, signal.SIGKILL)
                finally:
                    os.close(fd)
            except (FileNotFoundError, ProcessLookupError):
                pass
        process.poll()
        # Reap adopted descendants; their parents may exit during any iteration.
        for pid in known:
            if pid == process.pid and process.returncode is None:
                continue
            try:
                os.waitpid(pid, os.WNOHANG)
            except ChildProcessError:
                pass
        known, live, remaining = ownership(known)
        retained = {pid for pid, started in known.items()
                    if pid in remaining and remaining[pid][1] == started}
        if process.poll() is not None and not live and not retained:
            return
        time.sleep(.02)
    raise RuntimeError('owned descendants survived SIGKILL cleanup')


@contextmanager
def interruption_handlers(defer=False):
    previous = {}
    pending = None

    def interrupted(number, frame):
        nonlocal pending
        if defer:
            pending = number
            return
        raise _CallerInterrupted(f'received signal {number}')

    try:
        for number in (signal.SIGTERM, signal.SIGHUP):
            previous[number] = signal.signal(number, interrupted)
        def check():
            if pending is not None:
                raise InterruptedError(f'received signal {pending}')
        yield check
    finally:
        for number, handler in previous.items():
            signal.signal(number, handler)


def _supervise(command, folder, stage, limits, growing=(), resource_receipt=None):
    require(Path('/proc/self/smaps_rollup').is_file(), 'Linux /proc PSS is required')
    # Verify PID-bound signaling before creating any processes we would need to stop.
    fd = os.pidfd_open(os.getpid())
    try:
        signal.pidfd_send_signal(fd, 0)
    finally:
        os.close(fd)
    require(ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0) == 0,
            'cannot enable child subreaper')
    started, peak, failure = time.monotonic(), 0, None
    record = {'stage': stage, 'command': command, 'limits': limits,
              'memory_accounting': 'sampled runner + full descendant PSS',
              'artifact_accounting': 'sampled output/disk bounds; strict retained log byte cap',
              'kernel_file_size_cap': stage != 'sp1'}
    exclusive_json(folder / f'{stage}-command.json', record)
    process, known = None, {}

    def child_limits():
        # Native/quote ordinary files can use a kernel cap. SP1 reserves large sparse
        # POSIX shared-memory buffers via ftruncate; RLIMIT_FSIZE also covers those
        # descriptors, so it cannot represent an on-disk artifact limit for SP1.
        if stage == 'sp1':
            return
        ceiling = max(limits['output_mib'], limits['log_mib']) * MIB
        resource.setrlimit(resource.RLIMIT_FSIZE, (ceiling, ceiling))

    with (folder / f'{stage}.log').open('xb') as log, interruption_handlers(defer=True) as check_interrupt:
        try:
            process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                       start_new_session=True, preexec_fn=child_limits)
            os.set_blocking(process.stdout.fileno(), False)

            stdout_eof = False

            def drain_log(final=False):
                nonlocal stdout_eof
                overflow = False
                # Bound work per sample so a continuously writing process cannot starve
                # memory/time/disk monitoring. The pipe also applies backpressure.
                reads = 0
                while final or reads < 16:
                    reads += 1
                    try:
                        block = os.read(process.stdout.fileno(), 65536)
                    except BlockingIOError:
                        break
                    if not block:
                        stdout_eof = True
                        break
                    remaining = limits['log_mib'] * MIB - log.tell()
                    log.write(block[:remaining])
                    if len(block) > remaining:
                        overflow = True
                        break
                log.flush()
                return overflow

            while True:
                check_interrupt()
                log_overflow = drain_log()
                known, live, pss = tree(known)
                peak = max(peak, pss)
                if pss > limits['pss_mib'] * MIB:
                    failure = 'process_tree_pss_limit'
                elif time.monotonic() - started > limits['timeout_seconds']:
                    failure = 'wall_time_limit'
                elif shutil.disk_usage(folder).free < limits['min_free_mib'] * MIB:
                    failure = 'minimum_free_disk_guard'
                elif sum(p.stat().st_size for p in growing if p.exists()) > limits['output_mib'] * MIB:
                    failure = 'output_size_limit'
                elif log_overflow:
                    failure = 'log_size_limit'
                code = process.poll()
                if failure:
                    terminate(process, known)
                    drain_log(final=True)
                    break
                if code is not None:
                    # A leader may fork/detach after the resource snapshot and then exit.
                    # poll() reaps it, so adopted children are discoverable now.
                    known, live, _ = ownership(known)
                    if live:
                        failure = 'descendants_survived_leader'
                        terminate(process, known)
                        drain_log(final=True)
                    elif drain_log(final=True):
                        failure = 'log_size_limit'
                    elif code != 0:
                        failure = 'file_size_limit' if code == -signal.SIGXFSZ else 'nonzero_exit'
                    break
                # EOF stays readable forever; retain the bounded sampling interval.
                select.select([] if stdout_eof else [process.stdout], [], [], .1)
        except BaseException as error:
            failure = f'{type(error).__name__}: {error}'
            if process is not None:
                try:
                    known, _, _ = tree(known)
                finally:
                    terminate(process, known)
            raise
        finally:
            if resource_receipt is not None and process is not None and process.poll() is not None:
                try:
                    known, live, _ = ownership(known)
                    require(not live, 'cannot clean resources while owned processes survive')
                    cleanup = cleanup_shared_memory(resource_receipt, process.pid)
                    record['shared_memory_cleanup'] = cleanup
                    if cleanup['status'] != 'verified' and failure is None:
                        failure = 'shared_memory_receipt_missing'
                except Exception as error:
                    record['shared_memory_cleanup'] = {'status': 'failed', 'error': str(error)}
                    failure = failure or 'shared_memory_cleanup_failed'
            record.update(exit_code=process.poll() if process else None, failure=failure,
                          peak_process_tree_pss_bytes=peak,
                          wall_time_seconds=time.monotonic() - started)
            exclusive_json(folder / f'{stage}-outcome.json', record)
            if process is not None:
                process.stdout.close()
    if failure:
        raise StageFailure(stage, failure, process.returncode)
    return record

def _worker():
    # A caller that dies outside Python's exception handling still cancels the
    # private supervisor (including callers from non-main threads).
    parent = int(sys.argv[1])
    # The caller can legitimately ignore these signals. Before admission the
    # parent-death signal must terminate this worker; the active stage installs
    # its cleanup handler, and child exit status must remain waitable.
    signal.signal(signal.SIGTERM, signal.SIG_DFL)
    signal.signal(signal.SIGCHLD, signal.SIG_DFL)
    require(ctypes.CDLL(None, use_errno=True).prctl(1, signal.SIGTERM, 0, 0, 0) == 0,
            'cannot configure supervisor parent-death signal')
    require(os.getppid() == parent, 'caller exited before supervision')
    args = json.load(sys.stdin)
    args['folder'] = Path(args['folder'])
    args['growing'] = [Path(path) for path in args['growing']]
    if args['resource_receipt'] is not None:
        args['resource_receipt'] = Path(args['resource_receipt'])
    try:
        reply = {'record': _supervise(**args)}
    except StageFailure as error:
        reply = {'failure': error.failure, 'exit_code': error.exit_code}
    except OSError as error:
        reply = {'errno': error.errno or errno.EIO, 'error': str(error)}
    except ValueError as error:
        reply = {'error': str(error)}
    json.dump(reply, sys.stdout)


def run(command, folder, stage, limits, growing=(), resource_receipt=None):
    """Run each stage inside its own Linux subreaper, isolated from other caller children."""
    request = json.dumps(dict(command=command, folder=folder, stage=stage, limits=limits,
                              growing=list(growing), resource_receipt=resource_receipt), default=os.fspath)
    with subprocess.Popen([sys.executable, __file__, str(os.getpid())], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, start_new_session=True) as worker:
        try:
            # A worker thread cannot install signal handlers. Parent-death signaling
            # still applies, and Python exceptions cancel this invocation below.
            if threading.current_thread() is threading.main_thread():
                with interruption_handlers():
                    reply, _ = worker.communicate(request)
            else:
                reply, _ = worker.communicate(request)
        except BaseException as error:
            worker.terminate()
            worker.wait()
            if isinstance(error, _CallerInterrupted):
                raise InterruptedError(str(error)) from error
            raise
    if worker.returncode:
        raise StageFailure(stage, 'supervisor_exit', worker.returncode)
    result = json.loads(reply)
    if 'failure' in result:
        raise StageFailure(stage, result['failure'], result['exit_code'])
    if 'errno' in result:
        raise OSError(result['errno'], result['error'])
    if 'error' in result:
        raise ValueError(result['error'])
    return result['record']


if __name__ == '__main__':
    _worker()
