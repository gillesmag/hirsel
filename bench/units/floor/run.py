"""Interleave fresh-process floor trials. All emitted rows are independent evidence."""
import argparse
from contextlib import ExitStack, contextmanager
import ctypes
import hashlib
import json
import os
from pathlib import Path
import platform
import socket
from statistics import median
import struct
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / 'core/tools'))
import timing_shield

ARMS = ['R-epoll', 'R-uring', 'H-main', 'H-spin0', 'H-spin10', 'H-spin50', 'H-spin100', 'H-tape']
LOADS = ['sparse', '5', '30', '60', '85']
CPUS = Path('/sys/devices/system/cpu')
WARM = 1000


def throttling():
    root = Path('/sys/fs/cgroup')
    group = timing_shield.cgroup()
    values = []
    while True:
        stats = dict(line.split() for line in (group / 'cpu.stat').read_text().splitlines())
        if 'nr_throttled' in stats:
            values.append(int(stats['nr_throttled']))
        elif 'cpu' in (group / 'cgroup.controllers').read_text().split() or (group / 'cpu.max').exists():
            raise RuntimeError('missing throttle counters')
        else:
            values.append(None)  # No bandwidth controller at this level.
        if group == root:
            break
        group = group.parent
    if any(values) or 0 not in values:
        raise RuntimeError(f'throttled scope or ancestor {values}')
    return values


def topology(cpu):
    path = CPUS / f'cpu{cpu}'
    return dict(cpu=cpu, siblings=(path / 'topology/thread_siblings_list').read_text().strip(),
                governor=(path / 'cpufreq/scaling_governor').read_text().strip(),
                khz=int((path / 'cpufreq/scaling_cur_freq').read_text()),
                nodes=[p.name for p in path.glob('node[0-9]*')],
                idle=[(p / 'name').read_text().strip() for p in (path / 'cpuidle').glob('state*')
                      if (p / 'disable').read_text().strip() == '0'])


def host():
    cpus = [topology(i) for i in [16, 17, 18]]
    if len({c['siblings'] for c in cpus}) != 3 or not all(c['governor'] for c in cpus):
        raise RuntimeError('missing or shared CPU placement')
    return dict(kernel=platform.release(), version=platform.version(), cpus=cpus,
                smt=int((CPUS / 'smt/active').read_text()),
                isolated=(CPUS / 'isolated').read_text().strip() or 'none',
                shield=timing_shield.in_timing_slice(), nr_throttled=throttling())


def siblings():
    return {f[0]: int(f[7]) for f in map(str.split, Path('/proc/schedstat').read_text().splitlines())
            if f[0] in ('cpu0', 'cpu1', 'cpu2')}


def meters(stack, tid):
    # perf_event_attr v0, pinned counters for the owner thread only.
    libc = ctypes.CDLL(None, use_errno=True)
    fds = []
    for config in [0, 1]:
        attr = struct.pack('II7Q', 0, 64, config, 0, 0, 0, 4, 0, 0)
        fd = libc.syscall(298, attr, tid, -1, -1, 0)
        if fd < 0:
            raise OSError(ctypes.get_errno(), 'perf_event_open')
        stack.callback(os.close, fd)
        fds.append(fd)
    return fds


def listening(server, port, hirsel):
    root = Path(f'/proc/{server.pid}')
    while server.poll() is None:
        if any(fields[1].endswith(f':{port:04X}') and fields[3] == '0A'
               for fields in map(str.split, Path('/proc/net/tcp').read_text().splitlines()[1:])):
            if not hirsel:
                return server.pid
            if sum(os.readlink(f) == 'anon_inode:[io_uring]' for f in (root / 'fd').iterdir()) < 2:
                raise RuntimeError('dedicated io_uring missing')
            for task in (root / 'task').iterdir():
                if (task / 'comm').read_text().strip() == 'hirsel-d0':
                    tid = int(task.name)
                    if os.sched_getaffinity(tid) != {16}:
                        raise RuntimeError('unpinned shard')
                    return tid
            raise RuntimeError('missing shard')
        time.sleep(0.001)
    raise RuntimeError(f'no listener, exit {server.returncode}')


@contextmanager
def echo_process(cmd, work, env):
    server = subprocess.Popen(cmd, cwd=work, env=env)
    try:
        yield server
    finally:
        if server.poll() is None:
            name = subprocess.check_output(['ps', '-o', 'comm=', '-p', str(server.pid)], text=True).strip()
            if name in ('echo', 'floor', 'taskset') and server.poll() is None:
                server.terminate()
        server.wait()


def trial(bins, dst, arm, rate, count, seed, trace):
    hirsel = arm.startswith('H-')
    tape = arm == 'H-tape'
    spin = int(arm[6:]) if arm.startswith('H-spin') else 50
    with socket.socket() as reservation:
        reservation.bind(('127.0.0.1', 0))
        port = reservation.getsockname()[1]
    addr = f'127.0.0.1:{port}'
    env = os.environ.copy()
    for key in ['HIRSEL_RECORD', 'HIRSEL_RECORD_ID', 'HIRSEL_RECORD_KEEP_EPOCHS', 'FLOOR_ROWS']:
        env.pop(key, None)
    if trace:
        env['FLOOR_ROWS'] = str(count + WARM)
    with tempfile.TemporaryDirectory() as tmp, ExitStack() as stack:
        work = Path(tmp)
        if hirsel:
            placement = work / 'placement'
            placement.write_text(f'{spin}\n16\n18\n')
            env['HIRSEL_CORES_SETTINGS'] = str(placement)
            mode = ('trace-' if trace else '') + ('tape' if tape else 'live')
            if tape:
                env['HIRSEL_RECORD'] = 'echo.tape'
            cmd = ['taskset', '-c', '16,18', bins / mode / 'echo', addr]
        else:
            cmd = ['taskset', '-c', '16', bins / 'floor', arm, addr]
        with echo_process(cmd, work, env) as server:
            tid = listening(server, port, hirsel)
            fds = meters(stack, tid)
            data = subprocess.check_output(
                ['taskset', '-c', '17', bins / 'floor', 'load', addr, str(count), str(rate),
                 str(seed), str(server.pid)], cwd=work, text=True, pass_fds=fds,
                env=env | {'FLOOR_METERS': ' '.join(map(str, fds))})
            if server.wait():
                raise RuntimeError(f'{arm} exit {server.returncode}')
        cycles, instructions, done, short, wall, cpu, idle, idle_wall, *rtt = map(int, data.split())
        recording = work / 'echo.tape'
        size = recording.stat().st_size if recording.exists() else 0
        if done != count or len(rtt) != 3 or tape != bool(size) or (tape and size < count * 64):
            raise RuntimeError(f'incomplete trial {done}/{count}, tape {size}')
        if trace:
            for name in ['owner', 'generator']:
                (dst / f'{arm}.{name}').write_bytes((work / name).read_bytes())
        return dict(arm=arm, spin=spin if hirsel else None, tape_bytes=size, rate=rate,
                    offered=count, completed=done, refused=0, gaps=0, loss=0, partial=short,
                    wall_ns=wall, cpu_ns=cpu, idle_ns=idle, idle_wall_ns=idle_wall, rtt=rtt,
                    cycles=cycles, instructions=instructions, seed=seed, trace=trace)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('bins', type=Path)
    parser.add_argument('out', type=Path)
    parser.add_argument('load', choices=['smoke', 'calibrate', *LOADS])
    args = parser.parse_args()
    bins = args.bins.resolve()
    dst = args.out / args.load
    dst.mkdir(parents=True)
    smoke = args.load == 'smoke'
    calibrate = args.load == 'calibrate'
    rate = 0 if calibrate else 9000
    if args.load in LOADS[1:]:
        capacity = int((args.out / 'calibrate/capacity').read_text())
        rate = round(int(args.load) * capacity / 100)
    arms = ['R-uring'] if calibrate else ARMS
    rounds = 1 if smoke else 3 if calibrate else 10
    hashes = {p: hashlib.sha256((bins / p).read_bytes()).hexdigest()
              for p in ('live/echo', 'tape/echo', 'trace-live/echo', 'trace-tape/echo', 'floor')}
    build = json.loads((bins / 'build.json').read_text())
    if hashes != build['sha256']:
        raise RuntimeError('floor executable changed since build')
    revision = build['revision']
    if 'pub const DEFAULT_DEDICATED_SPIN_US: u32 = 50;' not in (
            ROOT / 'crates/hirsel-rt-kernel/src/units_plan.rs').read_text():
        raise RuntimeError('check default spin and A/A pair')
    if platform.machine() != 'x86_64' or not timing_shield.local_host():
        raise RuntimeError('requires x86_64 Linux timing shield')
    capacity = []
    with (dst / 'rows.jsonl').open('x') as out:
        for index in range(rounds + int(not calibrate)):
            with timing_shield.hold(timing_shield.REGIMES, timing_shield.BOARD,
                                    '/tmp/hirsel-ccd0.lock', memory_bytes=2**31):
                os.sched_setaffinity(0, {19})
                trace = index == rounds
                count = 2000 if smoke else 10000 if trace else 100000
                for step in range(len(arms)):
                    arm = arms[(index + step) % len(arms)]
                    before = host()
                    t0, s0 = time.monotonic_ns(), siblings()
                    row = trial(bins, dst, arm, rate, count, index + 1, trace)
                    elapsed = time.monotonic_ns() - t0
                    share = {k: (v - s0[k]) / elapsed for k, v in siblings().items()}
                    row.update(host=before, after=throttling(), revision=revision, sha256=hashes,
                               load=args.load, sibling_share=share, round=index, position=step)
                    print(json.dumps(row), file=out, flush=True)
                    if calibrate:
                        capacity.append(count * 1e9 / row['wall_ns'])
                print(args.load, index, 'trace' if trace else 'plain', flush=True)
    if calibrate:
        (dst / 'capacity').write_text(str(round(median(capacity))))


if __name__ == '__main__':
    main()
