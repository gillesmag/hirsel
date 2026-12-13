#!/usr/bin/env python3
import contextlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time

from case_progress import Case

try:
    from tools.lib.hcfg import library_sources
except ModuleNotFoundError:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
    from tools.lib.hcfg import library_sources


def fixture_source(file):
    source = file.read_text()
    if source.startswith('// test-vectors\n'):
        generator = file.parent / 'vectors' / file.stem / 'generate.py'
        source += '\n' + subprocess.check_output([sys.executable, generator], text=True)
    return source


class Evaluator:
    def __init__(self, binary, env=None):
        self.binary = binary
        self.errors = tempfile.TemporaryFile()
        self.active_case = None
        self.process = subprocess.Popen([str(binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, env=env)
        self.stderr_reader = threading.Thread(target=self.read_errors)
        self.stderr_reader.start()

    def read_errors(self):
        with self.process.stderr as errors:
            while chunk := errors.read1(8192):
                self.errors.write(chunk)
                if progress := self.active_case:
                    progress.output(errors, chunk)

    def __enter__(self):
        return self

    def evaluate(self, manifest, entry, program_entry=False, instructions=None, sdk_out=None, sdk_describe=None, events=False, progress=None, meter=False, meter_limit=None, root_limit=None, compiler_worker=None):
        request = dict(manifest=str(manifest), entry=entry, program_entry=program_entry)
        if compiler_worker is not None:
            request["compiler_worker"] = str(compiler_worker)
        if events:
            request["events"] = True
        if instructions is not None:
            request["instructions"] = instructions
        if meter:
            request.update(meter=True, meter_limit=meter_limit, root_limit=root_limit)
        elif root_limit is not None:
            request["root_limit"] = root_limit
        if sdk_out is not None:
            request.update(sdk_out=str(sdk_out), sdk_describe=str(sdk_describe))
        with (contextlib.nullcontext(progress) if progress else Case(entry, 'evaluator')) as active:
            self.active_case = active
            line = bytearray()
            try:
                with contextlib.suppress(BrokenPipeError):
                    self.process.stdin.write(json.dumps(request).encode() + b'\n')
                    self.process.stdin.flush()
                    while chunk := self.process.stdout.peek(8192):
                        line_end = chunk.find(b'\n') + 1
                        read = self.process.stdout.read(line_end or len(chunk))
                        active.output(self.process.stdout, read)
                        line.extend(read)
                        if line_end:
                            break
                    active.end_stream(self.process.stdout)
                if line:
                    return subprocess.CompletedProcess([str(self.binary)], 0, bytes(line), b'')
                status = self.process.wait()
                self.stderr_reader.join()
                self.errors.seek(0)
                return subprocess.CompletedProcess([str(self.binary)], status or 1, b'', self.errors.read())
            finally:
                self.active_case = None

    def __exit__(self, *exc):
        with contextlib.suppress(BrokenPipeError):
            self.process.stdin.close()
        self.process.stdout.close()
        self.process.wait()
        self.stderr_reader.join()
        self.errors.close()


def source_manifest(root, package, modules, source, *, replace=False):
    core = {'name': 'core', 'version': '1'}
    std = {'name': 'std', 'version': '1'}
    packages = [
        {'package': core, 'sources': library_sources(root / 'core/core', True), 'dependencies': []},
        {'package': std, 'sources': library_sources(root / 'core/std', False), 'dependencies': [core]}]
    if package == 'runner':
        from store_tests import inputs
        packages = inputs(root, package='runner')['packages']
    files = next(p['sources'] for p in packages if p['package']['name'] == package)
    if replace:
        physical = '/'.join(modules) + '.hirsel'
        original = next(f for f in files if f['modules'] == modules
                        and f.get('package_path', physical) == physical)
        original.update(file=str(source), signatures=package == 'core')
    else:
        files.append({'file': str(source), 'modules': modules, 'signatures': False})
    return {'core': core, 'packages': packages}


def command_envelope(result, command):
    try:
        envelope = json.loads(result.stdout)
    except ValueError:
        raise ValueError(f'{command} did not report JSON: {result.stdout!r} {result.stderr!r}') from None
    if (not isinstance(envelope, dict) or type(envelope.get('v')) is not int
            or envelope['v'] != 2 or envelope.get('command') != command):
        raise ValueError(f'expected a v2 {command} envelope: {envelope!r}')
    status = envelope.get('exit')
    if type(status) is not int or status != result.returncode:
        raise ValueError(f'{command} exited {result.returncode} but its envelope reported {status!r}')
    for field in ('result', 'error'):
        if field not in envelope or (envelope[field] is not None and not isinstance(envelope[field], dict)):
            raise ValueError(f'{command} envelope must report {field} as an object or null: {envelope!r}')
    return envelope


def build_result(stdout):
    document = json.loads(stdout)
    result = document.get('result')
    if result is None:
        return {'accepted': False, 'stopped': (document.get('error') or {}).get('message')}
    projected = dict(result)
    diags = document.get('diagnostics') or []
    projected.setdefault('diagnostics', [d for d in diags if d.get('kind') == 'refusal'])
    projected.setdefault('incomplete', [d for d in diags if d.get('kind') == 'gap'])
    projected.setdefault('resources', [d for d in diags if d.get('kind') == 'resource'])
    if document.get('error') is not None:
        projected.setdefault('stopped', document['error'].get('message'))
    return projected


def first_stop(product):
    reached = (product.get('reachable') or {}).get('first_stops', [])
    stops = reached or product.get('diagnostics', []) or product.get('incomplete', [])
    if stops:
        stop = stops[0]
        site = stop['primary']
        span = site['span']
        return f"{stop.get('rule', 'GAP')} {site['module']}:{span['start']}..{span['end']}: {stop.get('construct', stop.get('message'))}"
    return product.get('stopped') or 'native product unavailable without a diagnostic'


WAIT_LOAD_S = 1800


def wait_load(limit_s=WAIT_LOAD_S):
    deadline = time.monotonic() + limit_s
    printed = False
    while (load := os.getloadavg()[0]) > 32:
        if time.monotonic() >= deadline:
            raise TimeoutError(f'host load stayed above 32 for {limit_s} s (now {load:.1f}); no build started')
        if not printed:
            print('waiting: host load exceeds 32; no build started', flush=True)
            printed = True
        time.sleep(10)


def native_build(compiler, runtime, inputs, entry, backend, store, output, *, limit, release=False,
                 grants=(), directory=None, cc=None, cwd=None, progress=None):
    command = [str(compiler), 'build', '--source-core', '--inputs', str(inputs), '--entry', entry,
               '--backend', backend, '--runtime', str(runtime), '--store', str(store),
               '--json', '--set', f'build.root_limit={limit}', '-o', str(output)]
    if release:
        command.append('--release')
    for grant in grants:
        command.extend(['--grant', grant])
    if directory is not None:
        command.extend(['--dir', str(directory)])
    if cc:
        command.extend(['--cc', str(cc)])
    run = progress.run if progress else subprocess.run
    return run(command, capture_output=True, cwd=cwd)
