#!/usr/bin/env python3
"""G4: time one wake of a parked Unit with Intel PT (docs/spec/packing.md, G4).

Build the parked-units fixture from an extracted release kit (`//:hirsel-toolchain-base`
built with `--target-platforms //tools/buck2:release`), from the repository root:
  python3 crates/hirsel-core-rt/measure-wake.py build <kit dir> <fixture>
Trace it on an Intel host with Intel PT and `sudo -n perf`, in a drained window:
  python3 crates/hirsel-core-rt/measure-wake.py trace <fixture> [--wakes 1024] [--cpus 0-15]
Decode a kept trace again (TMPDIR/single-wake.perf, saved by `trace`):
  python3 crates/hirsel-core-rt/measure-wake.py decode <fixture>

One sample runs from the publishing CAS in `Port::publish`, entered from
`UnitCtx::publish_item`, to the woken helper's generated entry bridge. A trace
gap reported by the decoder (Intel PT overflow) drops the wake in flight; the
wakes not timed are reported as `lost`, and p50 and p99 are of the timed ones.
Each sample records the committing CPU and the woken CPU (`cpu`).

On hybrid hosts the sender and the woken Unit usually share one CPU, so the
sample reflects that core's speed. Check which CPUs belong to the P-core and
E-core PMUs on the measurement host and record the `--cpus` used.
"""
import argparse
from decimal import Decimal
import fcntl
import json
import math
import os
from pathlib import Path
import re
import runpy
import select
import shutil
import subprocess as sp
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / 'crates/hirsel-core-rt/measure/parked-units'


def run(*command):
    return sp.check_output(command, text=True)


def build(kit, exe):
    bench = runpy.run_path(str(ROOT / 'crates/hirsel-core-rt/measure-isolate-call.py'))
    runtimes = json.loads((kit / 'hirsel-core-toolchain.json').read_text())['runtimes']
    runtime = kit / next(r['path'] for r in runtimes
                         if r['observation'] == 'none' and not r['record'] and not r['embedded'])
    exe.parent.mkdir(parents=True, exist_ok=True)
    try:
        bench['build_program'](kit / 'hirsel', runtime, FIXTURE, 'llvm', exe,
                               bench['measure_env'](exe.parent), 512 << 20,
                               ('Tasks', 'Stdin', 'Stdout', 'Clock'), runner=True)
    finally:
        shutil.rmtree(exe.with_suffix('.store'), ignore_errors=True)


class Image:
    """The traced addresses, as offsets in the fixture's executable segment."""

    def __init__(self, binary):
        rows = {}
        for line in run('nm', '-CSn', binary).splitlines():
            fields = line.split(maxsplit=3)
            if len(fields) == 4 and re.fullmatch('[0-9a-f]+', fields[1]):
                rows[fields[3]] = tuple(int(word, 16) for word in fields[:2])
        entry = rows[one(name for name in rows if name.endswith('$spawn_entry'))][0]
        self.bridge = one(int(f[3], 16) for line in run('readelf', '-rW', binary).splitlines()
                          if (f := line.split()) and f[0] == f'{entry:016x}' and f[2] == 'R_X86_64_RELATIVE')
        port, size = rows['<hirsel_rt_kernel::unit::ledger::Port>::publish']
        item, item_size = rows['<hirsel_rt_kernel::unit::ledger::UnitCtx>::publish_item']
        p = instructions(binary, port, size)
        # Each publishing CAS commits where its success path continues: the
        # instruction after a `jne` back to the retry, or the target of a `je`.
        self.commits = set()
        for i, (_, insn) in enumerate(p):
            if not insn.startswith('lock cmpxchg'):
                continue
            branch = p[i + 1][1]
            if branch.startswith(('jne', 'jnz')):
                self.commits.add(p[i + 2][0])
            else:
                assert branch.startswith(('je', 'jz')), branch
                self.commits.add(int(branch.split()[1], 16))
        assert self.commits
        self.invoke = one(addr for addr, insn in instructions(binary, item, item_size)
                          if re.match(r'(?:call|jmp)\s+' + f'{port:x} ', insn))
        low, high = min(port, item), max(port + size, item + item_size)
        seg = one(f for line in run('readelf', '-lW', binary).splitlines()
                  if (f := line.split()) and f[0] == 'LOAD' and 'E' in f)
        self.bias = int(seg[2], 16) - int(seg[1], 16)
        self.filters = ', '.join(f'filter {start - self.bias:#x}/{length:#x}@{binary}'
                                 for start, length in ((low, high - low), (self.bridge, 16)))


def one(matches):
    found = list(matches)
    assert len(found) == 1, found
    return found[0]


def instructions(binary, start, size):
    lines = run('objdump', '-d', '--no-show-raw-insn', f'--start-address={start}',
                f'--stop-address={start + size}', binary)
    return [(int(m[1], 16), m[2]) for m in re.finditer(r'^\s*([a-f0-9]+):\s+(.+)$', lines, re.M)]


def record(binary, image, data, wakes, cpus):
    scratch = data.parent
    lock = open(f'/run/user/{os.getuid()}/hirsel-mc-regimes.lock', 'a')
    fcntl.flock(lock, fcntl.LOCK_EX)
    data.unlink(missing_ok=True)
    data.touch()
    guest_command = [binary, '0', str(wakes)]
    if cpus:
        guest_command = ['taskset', '-c', cpus, *guest_command]
    with sp.Popen(guest_command, stdin=sp.PIPE, stdout=sp.PIPE, text=True) as guest:
        assert guest.stdout.readline() == 'ready\n'
        time.sleep(1)
        base = one(int(f[0].split('-')[0], 16) for line in Path(f'/proc/{guest.pid}/maps').read_text().splitlines()
                   if (f := line.split()) and f[-1] == str(binary) and f[2] == '00000000')
        ctl, ack = [scratch / f'pt-{x}' for x in ('ctl', 'ack')]
        for fifo in (ctl, ack):
            fifo.unlink(missing_ok=True)
            os.mkfifo(fifo)
        tx = os.open(ctl, os.O_RDWR)
        rx = os.open(ack, os.O_RDWR)
        command = ['sudo', '-n', 'perf', 'record', '-q', '--no-buildid-cache', '-D', '-1',
                   '-e', 'intel_pt/tsc=1,mtc=1,mtc_period=0,cyc=1,cyc_thresh=0/u',
                   '--filter', image.filters, '-m', '32,2048', '--control', f'fifo:{ctl},{ack}',
                   '-o', data, '-p', str(guest.pid)]
        with sp.Popen(command, stderr=sp.PIPE, text=True) as perf:
            os.write(tx, b'enable\n')
            if not select.select([rx], [], [], 10)[0]:
                guest.stdin.close()
                if perf.poll() is None:
                    os.write(tx, b'stop\n')
                raise RuntimeError(perf.communicate()[1])
            assert os.read(rx, 32).startswith(b'ack')
            guest.stdin.write('\n')
            guest.stdin.flush()
            assert guest.stdout.readline() == 'woken\n' and guest.wait() == 0
            err = perf.communicate()[1]
            assert perf.returncode == 0, err
        os.close(tx)
        os.close(rx)
    fcntl.flock(lock, fcntl.LOCK_UN)
    return base


def mapped_base(binary, image, data):
    events = run('sudo', '-n', 'perf', 'script', '-f', '-i', data, '--show-mmap-events',
                 '--itrace=b', '-F', 'tid,time,ip')
    # The executable mapping starts at a page boundary: `start` maps file
    # offset `pgoff`, which sits `bias` below its virtual address.
    start, pgoff = one(set(re.search(r'\[(0x[0-9a-f]+)\(0x[0-9a-f]+\) @ (0x[0-9a-f]+) ', line).groups()
                           for line in events.splitlines()
                           if 'PERF_RECORD_MMAP2' in line and line.endswith(str(binary))))
    return int(start, 16) - int(pgoff, 16) - image.bias


SAMPLE = re.compile(r'\s*(\d+)\s+\[(\d+)\]\s+([\d.]+):\s+(?:0x)?([a-fA-F0-9]+)\s*')
GAP = re.compile(r'\s*instruction trace error')


def decode(image, data, base):
    """Pair each traced commit with the next guest entry on the woken side.

    A commit counts only on a thread that entered `Port::publish` from
    `publish_item`. A decoder gap (overflow, lost packets) on any thread drops
    the commit in flight, so a wake whose start was not seen is not timed;
    the wakes not timed are reported as `lost`. Each sample also records the
    CPU that committed and the CPU that entered the woken Unit.
    """
    command = ['sudo', '-n', 'perf', 'script', '-f', '--ns', '--itrace=i1ie', '-F', 'tid,cpu,time,ip', '-i', data]
    samples, calls, commit = [], set(), None
    with sp.Popen(command, stdout=sp.PIPE, stderr=sp.PIPE, text=True) as script:
        for line in script.stdout:
            if GAP.match(line):
                calls.clear()
                commit = None
                continue
            m = SAMPLE.fullmatch(line)
            if not m:
                continue
            tid, cpu, t, address = m.groups()
            ip = int(address, 16) - base
            if ip == image.invoke:
                calls.add(tid)
            elif ip in image.commits and tid in calls:
                calls.remove(tid)
                commit = (Decimal(t), int(cpu))
            elif ip == image.bridge and commit is not None:
                elapsed = int((Decimal(t) - commit[0]) * 10**9)
                assert elapsed >= 0, elapsed
                samples.append((elapsed, commit[1], int(cpu)))
                commit = None
        diag = script.stderr.read()
        assert script.wait() == 0, diag
    return samples, diag.strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest='command', required=True)
    b = sub.add_parser('build')
    b.add_argument('kit', type=Path)
    b.add_argument('fixture', type=Path)
    for name in ('trace', 'decode'):
        t = sub.add_parser(name)
        t.add_argument('fixture', type=Path)
        t.add_argument('--wakes', type=int, default=1024)
        t.add_argument('--cpus', help='taskset CPU list for the fixture, e.g. 0-15 (performance cores)')
    args = parser.parse_args()
    if args.command == 'build':
        build(args.kit.resolve(), args.fixture.resolve())
        return
    binary = args.fixture.resolve()
    image = Image(binary)
    data = Path(os.environ.get('TMPDIR', '/tmp')) / 'single-wake.perf'
    if args.command == 'trace':
        base = record(binary, image, data, args.wakes, args.cpus)
    else:
        base = mapped_base(binary, image, data)
    assert data.stat().st_size
    samples, diag = decode(image, data, base)
    assert samples, diag
    ordered = sorted(ns for ns, _, _ in samples)
    pick = lambda q: ordered[math.ceil(len(ordered) * q) - 1]
    print(json.dumps(dict(wakes=args.wakes, count=len(samples), lost=args.wakes - len(samples), cpus=args.cpus,
                          decoder=diag or None, port_commit=sorted(map(hex, image.commits)),
                          generated_bridge=hex(image.bridge), commit_caller=hex(image.invoke),
                          instrument='Intel PT', p50_ns=pick(.50), p99_ns=pick(.99),
                          ns=[ns for ns, _, _ in samples],
                          cpu=[[sender, woken] for _, sender, woken in samples])))


if __name__ == '__main__':
    main()
