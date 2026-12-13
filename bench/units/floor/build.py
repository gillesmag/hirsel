"""Build the release echo cell. Only diagnostic binaries use instrumented copies."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / 'bench/multicore'))
from build import hirsel_inputs

ARCHIVES = ['hirsel-core-rt-archives[x86_64]', 'hirsel-core-rt-record-archives[x86_64]']
CLI = 'hirsel-cli-bin-hirsel'


def buck(targets, *options):
    output = subprocess.check_output([
        '.buck2/bin/buck2', 'build', '-j2', '--target-platforms', '//tools/buck2:release',
        '--show-json-output', *options, *['//:' + t for t in targets]], cwd=ROOT)
    return {k.split(':')[-1]: ROOT / v for k, v in json.loads(output).items()}


def instrument(directory):
    # The alternate build file changes source roots only. Use the same feature
    # graph and release flags as the production archive. Refuse stale probes.
    graph = (ROOT / 'BUCK').read_text()
    for name in ('rt-reactor', 'rt-kernel', 'rt-host', 'core-rt'):
        source = f'crates/hirsel-{name}/src'
        target = directory / name
        shutil.copytree(ROOT / source, target)
        graph = graph.replace(source + '/', str(target.relative_to(ROOT)) + '/')
    shutil.copy(HERE / 'trace.rs', directory / 'rt-reactor/floor.rs')

    def replace(name, old, new):
        path = directory / name
        body = path.read_text()
        if body.count(old) != 1:
            raise ValueError(f'check floor probe in {name} at {old}')
        path.write_text(body.replace(old, new))

    lib = directory / 'rt-reactor/lib.rs'
    lib.write_text(lib.read_text() + '\npub mod floor;\n')
    for file, line, probe in [
        ('rt-kernel/units_dedicated.rs', 'run_dedicated_slot(p, ix);', 'start()'),
        ('rt-kernel/units_dedicated.rs', 'if p.slots[ix].poller().drain_files()', 'finish()'),
        ('rt-kernel/units_dedicated.rs', 'crate::code::worker_park();', 'count(4)'),
        ('rt-kernel/units.rs', 'if let Some((job, deadline)) = job.turn() {', 'resume()'),
        ('rt-kernel/units.rs', 'u.set_dispatch(Dispatch::Job(job));', 'park()'),
        ('rt-kernel/units_poll.rs', 'let mut published = 0;', 'turn(n == 0)'),
        ('rt-kernel/mailbox.rs', 'pub fn post(&self, pending: &AtomicBool, refund: Refund) -> bool {', 'count(6)'),
        ('rt-reactor/reactor/uring.rs', 'let Some(cqe) = (unsafe { self.ring.next() }) else {', 'look()'),
        ('rt-reactor/reactor/uring.rs', 'let entry = io_uring::opcode::MsgRingData', 'count(5)'),
        ('rt-reactor/reactor/uring/ring.rs', 'let rc = unsafe {\n            libc::syscall(\n                libc::SYS_io_uring_enter,', 'count(0)'),
        ('rt-host/os_net.rs', 'send_pair(fd, b, tail)', 'count(2)'),
        ('rt-host/os_net.rs', 'libc::recv(fd, b.data.add(b.len).cast()', 'count(1)'),
        ('core-rt/standalone_allocator.rs', 'if pointer.is_null() {', 'allocated()'),
    ]:
        module = 'crate' if file.startswith('rt-reactor/') else 'hirsel_rt_reactor'
        call = f'{module}::floor::{probe};'
        replace(file, line, line + call if file.endswith('mailbox.rs') else call + line)
    replace("rt-reactor/reactor/uring/ring.rs", "crate::floor::count(0);", "crate::floor::count(0); if want > 0 { crate::floor::blocking(); }")
    replace('rt-kernel/units.rs', 'leave(u, After::Wait(deadline));',
            'hirsel_rt_reactor::floor::park(); leave(u, After::Wait(deadline)); hirsel_rt_reactor::floor::resume();')
    replace('rt-reactor/reactor/uring.rs', 'let res = cqe.result();',
            'let res = cqe.result(); if res > 0 && res & libc::POLLIN as i32 != 0 { crate::floor::ready(); }')
    replace('rt-host/os_net.rs', 'let rc = send_or_receive();',
            'let rc = send_or_receive(); if let Ok(n) = rc && n > 0 { '
            'if receiving { hirsel_rt_reactor::floor::received(); } '
            'else { hirsel_rt_reactor::floor::sent(); } }')
    return graph


def diagnostics():
    # Resolve the feature labels from the same manifest as the reactor.
    with tempfile.TemporaryDirectory(dir=HERE) as tmp:
        graph = instrument(Path(tmp))
        deps = [re.search(f'"(//third-party:{name}-[0-9.]+-features-[a-f0-9]+)"', graph)[1]
                for name in ('libc', 'io-uring')]
        alt = ROOT / (Path(tmp).name + '.BUCK')
        with alt.open('x') as out:
            out.write(graph)
            out.write(f'''
hirsel_binary(
    name = "floor", bin_name = "floor", crate = "floor",
    crate_root = "bench/units/floor/main.rs", srcs = glob(["bench/units/floor/*.rs"]),
    features = [], deps = {deps!r}, manifest_dir = "bench/units/floor",
    package_name = "floor", version = "0.1.0", edition = "2024",
)
''')
        try:
            return buck([*ARCHIVES, 'floor'], '-c', f'buildfile.name={alt.name},BUCK')
        finally:
            alt.unlink()


def compile_echo(out, compiler, runtime, tape, listen):
    out.mkdir(parents=True, exist_ok=True)
    inputs = out / 'inputs.json'
    inputs.write_text(json.dumps(hirsel_inputs(HERE / 'echo.hirsel')))
    llvm = ROOT / 'tools/buck2/toolchains/llvm-files'
    cmd = [ROOT / 'tools/capped', compiler, 'run' if tape else 'build', '--inputs', inputs,
           '--entry', 'multicore@1/echo/main', '--release', '--backend', 'llvm',
           '--runtime', runtime, '--cc', llvm / 'bin/clang', '--set', 'build.workers=1',
           '--set', 'build.root_limit=1073741824', '--grant', 'Tasks', '--grant', 'Cores=1',
           '--grant', f'Net=Listen {listen}/32 0-65535', '-o', out / 'echo']
    if tape:
        cmd.extend(['--record', 'echo.tape', '--'])
    subprocess.run(cmd, check=True, cwd=out, env=os.environ | {
        'LD_LIBRARY_PATH': str(llvm / 'lib'), 'HIRSEL_MEMORY_LIMIT': '2G', 'HIRSEL_JOBS': '2', 'FLOOR_ROWS': '0'})


def manifest(out):
    files = ('live/echo', 'tape/echo', 'trace-live/echo', 'trace-tape/echo', 'floor')
    hashes = {p: hashlib.sha256((out / p).read_bytes()).hexdigest() for p in files}
    revision = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    (out / 'build.json').write_text(json.dumps(dict(revision=revision, sha256=hashes)))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('out', type=Path)
    parser.add_argument('--listen', default='127.0.0.1')
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    base = buck([CLI, *ARCHIVES])
    # Both builds materialize archives at the same paths. Link live images first.
    for prefix in ('', 'trace-'):
        paths = diagnostics() if prefix else base
        for tape, name in enumerate(ARCHIVES):
            compile_echo(out / (prefix + ('tape' if tape else 'live')), base[CLI],
                         paths[name], tape, args.listen)
        if prefix:
            shutil.copy(paths['floor'], out / 'floor')
    manifest(out)


if __name__ == '__main__':
    main()
