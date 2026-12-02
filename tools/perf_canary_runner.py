"""Host execution and the probe protocol.

A contract is a source tree holding bench/perf-canary/{rows.json,probes.py}
and the helpers the driver imports. The installed contract is a snapshot of
the tree an epoch qualified; the candidate contract is the measured checkout.
Comparison rules come from the trusted controller.

  probes.py stage --bundle PATH --scratch PATH
      Check the materialized images and emit one JSON object with input/image
      digests and tool/mount fingerprints.
  probes.py measure --request PATH
      The request contains scratch/bundle/checkout paths, CPU, PMU, rows,
      phase deadlines and the stage receipt. Emit JSON lines `ready`,
      `result` (row, state, observed, work, metrics, argv, checksums and
      optional evidence), and `done`. A result is an oracle-validated receipt.
      Flush lines immediately. Read one acknowledgement per result on stdin.
      For Store insert prefixes send cumulative rungs for the same row until
      the runner acknowledges `stop` or all three rungs finish. The runner
      retains a proved red from the prefix and marks absent work explicitly.
"""
from concurrent.futures import ThreadPoolExecutor
from configparser import ConfigParser
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import shutil
import socket
import struct
import subprocess
import sys
import time

from perf_canary_state import RULES, TARGET, accept_row, digest, read_json, sync_dir, utc, write_json
from perf_core_lease import check_slice, cpus

GIB = 1024 ** 3
EXACT = 'cpu_class_exact'
PMU = 'cpu_core/instructions/u'
GROUPS = (
    (('store-insert', 5), ('store-scan-delete', 15), ('awfy', 28), ('langarena-runtime', 32),
     ('r4', 24), ('r5', 20), ('omap', 14), ('structures', 14), ('doc', 6), ('vector', 8),
     ('sdk', 12), ('runner', 22)),
    (('langarena-cold', 25), ('langarena-edit', 20), ('dev', 115), ('place-density', 23),
     ('place-churn', 20)),
)
DEV_PHASES = {'initial': 50, 'unchanged': 15, 'relink': 50}
STAGES = {'fetch-select-admit': 8, 'build': 105, 'measure': 205, 'publish': 17, 'terminate': 25}
WORK_LIMIT = 335
SERVICE = 'hirsel-perf-canary'
MEASUREMENT_SLICE = 'hirsel_canary.slice'
CGROUP = Path('/sys/fs/cgroup')
# The driver closure: the files a contract's probes.py runs or imports. They are its identity.
CONTRACT_FILES = ('bench/perf-canary/probes.py', 'bench/awfy/*.py', 'bench/place-density/*.py',
                  'bench/store-transfer/*.py', 'bench/structures/*.py', 'core/tools/*.py', 'tools/loopback_peer.py',
                  'tools/toolchain-dist/*.py')
# An installed snapshot holds these trees, so every import of the closure resolves inside it.
CONTRACT_TREES = ('bench', 'core/tools', 'tools')
# Cargo fetches the locked registry before the bootstrap builds its host tools offline.
CARGO_FETCH = ('import pathlib, subprocess, sys\n'
               'sys.path.insert(0, "tools/buck2")\n'
               'import rust_environment\n'
               'env = rust_environment.environment(pathlib.Path.cwd())\n'
               'sys.exit(subprocess.run([env["CARGO"], "fetch", "--locked", "--quiet"], env=env).returncode)\n')
# A bootstrap subprocess uses exit 1 for both source errors and host failures.
BOOTSTRAP_BUILD_ERROR = re.compile(
    r'^error\[E\d{4}\]:|^error: linking with .* failed:|^SyntaxError:|'
    r'^LLVM tree (?:omits required paths:|entry is not a file:)', re.MULTILINE)
# These revisions try to read the projection while bootstrapping the tools
# that generate it. A fresh checkout cannot pass that bootstrap.
PROJECTION_BOOTSTRAP_LOOP = re.compile(
    r"^FileNotFoundError: .*'[^\n]+/\.buck2/config-projections\.json'$[\s\S]*?"
    r"^ValueError: [^\n]+/tools/toolchain-dist/product\.hcfg: cannot read RE config projections ",
    re.MULTILINE)
# Buck2's CLI distinguishes a user/build error from infrastructure, timeout and interruption.
BUCK_USER_ERROR = 3


class Refused(Exception):
    def __init__(self, status, reason):
        super().__init__(reason)
        self.status = status


class CommandError(RuntimeError):
    def __init__(self, argv, result):
        self.returncode = result.returncode
        self.stderr = (result.stderr.decode(errors='replace') if isinstance(result.stderr, bytes)
                       else result.stderr).strip()
        excerpt = self.stderr
        if len(excerpt) > 4000:
            excerpt = f'{excerpt[:2000]}\n[...]\n{excerpt[-2000:]}'
        super().__init__(f'{argv[0]} exited {self.returncode}: {excerpt}')


@dataclass(frozen=True)
class Deadline:
    clock: object
    end: float

    def remaining(self):
        remaining = self.end - self.clock()
        if remaining <= 0:
            raise TimeoutError('deadline reached')
        return remaining

    def cap(self, seconds):
        return Deadline(self.clock, min(self.end, self.clock() + seconds))


def command(argv, deadline, *, cwd=None, data=None, binary=False, check=True):
    result = subprocess.run([str(part) for part in argv], input=data, cwd=cwd, check=False,
                            timeout=deadline.remaining(), capture_output=True, text=not binary)
    if check and result.returncode:
        raise CommandError(argv, result)
    return result


def cgroup_populated(path):
    events = path / 'cgroup.events'
    return events.is_file() and 'populated 1' in events.read_text().splitlines()


def properties(raw):
    result = {}
    for pair in raw.split(','):
        if pair.strip():
            key, value = map(str.strip, pair.split('=', 1))
            result[key] = value
    if 'kiln_executor_runtime' not in result:
        raise ValueError('missing Kiln runtime property')
    result[EXACT] = 'fast'
    return ','.join(f'{key}={value}' for key, value in result.items())


def protobuf_fields(payload):
    """The REAPI capability reply uses varints and length-delimited fields."""
    def varint(offset):
        value = 0
        for shift in range(0, 70, 7):
            byte = payload[offset]
            offset += 1
            value |= (byte & 127) << shift
            if byte < 128:
                return value, offset
        raise ValueError('invalid protobuf varint')

    offset = 0
    while offset < len(payload):
        field, offset = varint(offset)
        wire = field & 7
        if wire == 0:
            value, offset = varint(offset)
        elif wire == 2:
            size, offset = varint(offset)
            end = offset + size
            if end > len(payload):
                raise ValueError('truncated protobuf field')
            value, offset = payload[offset:end], end
        else:
            raise ValueError('unexpected protobuf field type')
        yield field >> 3, value


def execution_properties(raw):
    if len(raw) < 5:
        raise ValueError('no REAPI capability response')
    flag, size = struct.unpack('>BI', raw[:5])
    if flag or size != len(raw) - 5:
        raise ValueError('invalid gRPC capability frame')
    execution = dict(protobuf_fields(raw[5:]))[2]
    fields = list(protobuf_fields(execution))
    if (2, 1) not in fields:
        raise ValueError('remote execution disabled')
    return sorted(value.decode('ascii') for key, value in fields if key == 4)


def check_execution_capability(client, deadline):
    instance = client['instance_name'].encode()
    if len(instance) >= 128 or client.get('tls') != 'true':
        raise ValueError('expected one mutual-TLS Kiln instance')
    request = bytes([10, len(instance)]) + instance
    address = client['engine_address'].removeprefix('grpcs://').removeprefix('https://')
    url = 'https://' + address + '/build.bazel.remote.execution.v2.Capabilities/GetCapabilities'
    raw = command(['curl', '--silent', '--show-error', '--fail', '--http2', '--noproxy', '*',
                   '--cacert', client['tls_ca_certs'], '--cert', client['tls_client_cert'],
                   '-H', 'content-type: application/grpc', '-H', 'te: trailers',
                   '--data-binary', '@-', url], deadline, data=struct.pack('>BI', 0, len(request)) + request,
                  binary=True).stdout
    result = execution_properties(raw)
    if EXACT not in result:
        raise Refused('build-failure', f'Kiln does not advertise {EXACT}; no action was submitted')
    return result


def load_plan(path):
    """A version 1 manifest, rows verbatim. The probe driver checks requests against the same rows."""
    return validate_plan(read_json(path))


def validate_plan(manifest):
    if not isinstance(manifest, dict) or manifest.get('version') != 1:
        raise ValueError('expected a version 1 canary manifest')
    rows = manifest.get('rows')
    if not isinstance(rows, list) or not rows:
        raise ValueError('empty canary manifest')
    groups = {group for schedule in GROUPS for group, _ in schedule}
    seen = set()
    for row in rows:
        row_id = row.get('id')
        if not isinstance(row_id, str) or not row_id or row_id in seen:
            raise ValueError('canary manifest has invalid or duplicate row IDs')
        seen.add(row_id)
        if row.get('group') not in groups or 'oracle' not in row or not isinstance(row.get('build_target'), str):
            raise ValueError(f'canary row {row_id} has no group, oracle or build target')
        if not row.get('metrics') or any(metric.get('rule') not in RULES for metric in row['metrics']):
            raise ValueError(f'canary row {row_id} names a rule the controller does not implement')
    return {'contract': manifest.get('contract', {}), 'rows': rows}


def probe_home(root):
    return root / 'contract/bench/perf-canary'


def row_contract(reviewed_rows, candidate_rows):
    """The installed rows the candidate changed or dropped, by ID.

    An installed row is kept when the candidate keeps every field the installed row defines. Fields
    the candidate adds are inert: the installed driver measures the installed row.
    """
    proposed = {row['id']: row for row in candidate_rows}

    def kept(row):
        candidate_row = proposed.get(row['id'], {})
        return all(key in candidate_row and candidate_row[key] == value for key, value in row.items())

    return {row['id'] for row in reviewed_rows if not kept(row)}


def install_contract(root, checkout, sha, deadline):
    """Point the installed contract at the snapshot of one source SHA. Idempotent."""
    snapshot = root / 'contracts' / sha
    link = root / 'contract'
    if link.is_symlink() and os.readlink(link) == f'contracts/{sha}':
        return
    if link.exists() and not link.is_symlink():
        raise Refused('contract-mismatch', 'the installed contract is not a snapshot; redeploy it')
    if not snapshot.is_dir():
        staging = root / 'contracts' / f'.{sha}'
        shutil.rmtree(staging, ignore_errors=True)
        staging.mkdir(parents=True)
        archive = command(['git', '-C', checkout, 'archive', '--format=tar', sha, *CONTRACT_TREES],
                          deadline, binary=True).stdout
        command(['tar', '-x', '-C', staging], deadline, data=archive, binary=True)
        os.replace(staging, snapshot)
    temporary = root / f'.contract-{sha}'
    temporary.unlink(missing_ok=True)
    temporary.symlink_to(f'contracts/{sha}')
    os.replace(temporary, link)
    sync_dir(root)


class Git:
    def __init__(self, checkout):
        self.checkout = checkout

    def run(self, deadline, *args):
        return command(['git', '-C', self.checkout, *args], deadline).stdout.strip()

    def fetch(self, deadline):
        self.run(deadline, 'fetch', '--no-tags', 'origin', '+refs/heads/main:refs/remotes/origin/main')
        return self.run(deadline, 'rev-parse', '--verify', 'refs/remotes/origin/main^{commit}')

    def clean(self, deadline):
        if self.run(deadline, 'status', '--porcelain=v1', '--untracked-files=all'):
            raise Refused('dirty-checkout', 'the dedicated checkout has tracked or untracked changes')
        branch = command(['git', '-C', self.checkout, 'symbolic-ref', '-q', 'HEAD'],
                         deadline, check=False)
        if branch.returncode != 1:
            raise Refused('dirty-checkout', 'the dedicated checkout must be detached')

    def first_parent(self, base, tip, deadline):
        if not base or base == tip:
            return []
        revisions = self.run(deadline, 'rev-list', '--first-parent', tip, f'^{base}').splitlines()
        oldest = revisions[-1] if revisions else tip
        parent = command(['git', '-C', self.checkout, 'rev-parse', '--verify', f'{oldest}^1'],
                         deadline, check=False)
        if parent.returncode != 0 or parent.stdout.strip() != base:
            return None
        return list(reversed(revisions))

    def landed(self, sha, deadline):
        """Rebase-and-push landing makes the committer time the landing time."""
        return int(self.run(deadline, 'show', '-s', '--format=%ct', sha))

    def checkout_sha(self, sha, deadline):
        self.clean(deadline)
        self.run(deadline, 'checkout', '--quiet', '--detach', sha)
        self.clean(deadline)
        if self.run(deadline, 'rev-parse', 'HEAD') != sha:
            raise Refused('dirty-checkout', 'checkout SHA did not match the selection')


class Host:
    def __init__(self, root, work, checkout):
        self.root, self.work, self.checkout = root, work, checkout
        self.config = read_json(root / 'host.json')

    def admit(self, *, build):
        memory = re.search(r'^MemAvailable:\s+(\d+) kB$', Path('/proc/meminfo').read_text(), re.M)
        if (not memory or int(memory[1]) * 1024 < (28 if build else 25) * GIB or
                os.getloadavg()[0] >= 24 or shutil.disk_usage('/dev/shm').free < 10 * GIB):
            raise Refused('host-deferred', 'MemAvailable, Buck daemon headroom, load or tmpfs admission')
        if socket.gethostname() != self.config['hostname'] or self.config['hostname'] != 'bazelbox-05':
            raise Refused('contract-mismatch', 'controller host changed')

    def lease(self):
        reserved = set(self.config['reserved'])
        measured = self.config['cpus']
        core_pmu = Path('/sys/bus/event_source/devices/cpu_core')
        siblings = [cpus(Path(f'/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list').read_text())
                    for cpu in measured]
        online = cpus(Path('/sys/devices/system/cpu/online').read_text())
        if (len(measured) != 2 or any(len(pair) != 2 for pair in siblings) or
                len(reserved) != 4 or set.union(*siblings) != reserved or
                not reserved.issubset(cpus((core_pmu / 'cpus').read_text()))):
            raise Refused('contract-mismatch', 'reserved CPU topology changed')
        try:
            check_slice(reserved, MEASUREMENT_SLICE, online, cgroup=CGROUP)
        except ValueError as error:
            raise Refused('host-deferred', str(error)) from error
        if shutil.disk_usage(self.root).free < 2 * GIB:
            raise Refused('host-deferred', 'insufficient disk-backed scratch')
        model = re.search(r'^model name\s*:\s*(.*)$', Path('/proc/cpuinfo').read_text(), re.M)
        return {'host': socket.gethostname(), 'kernel': os.uname().release,
                'cpu_model': model[1] if model else None, 'affinity': measured, 'reserved': sorted(reserved),
                'pmu': PMU, 'scope_memory_bytes': 2 * GIB, 'scope_swap_bytes': 0,
                'measurements_in_parallel': 2}

    def scope(self, group, cpu=None, *, shared_scratch=None):
        return Scope(self.work, group, self.checkout, cpu, shared_scratch=shared_scratch)


class Scope:
    def __init__(self, work, group, checkout, cpu, *, shared_scratch=None):
        self.work = work
        self.group = group
        self.checkout = checkout
        self.cpu = cpu
        self.shared_scratch = shared_scratch
        self.name = f'{SERVICE}-{work.name.rsplit("-", 1)[-1]}-{group}.service'
        self.user = cpu is None
        self.control = ['systemctl', '--user'] if self.user else ['sudo', '-n', 'systemctl']
        self.runtime = ['systemd-run', '--user'] if self.user else ['sudo', '-n', 'systemd-run']

    def start(self, argv, deadline, stderr):
        write_json(scope_journal(self.work) / f'{self.group}.json', {'name': self.name, 'user': self.user})
        setup = ['--quiet', '--wait', '--pipe', '--service-type=exec', '--unit', self.name,
                 '--working-directory', str(self.checkout), '-p', 'KillMode=control-group',
                 '-p', 'TimeoutStopSec=200ms', '-p', f'RuntimeMaxSec={deadline.remaining():.3f}s',
                 '-p', 'MemorySwapMax=0', '-p', 'NoNewPrivileges=yes',
                 '--setenv=LC_ALL=C', '--setenv=PYTHONDONTWRITEBYTECODE=1',
                 '-p', 'ProtectHome=read-only', '-p', 'PrivateMounts=yes']
        if self.user:
            cache = self.checkout.parent / 'build-cache'
            cache.mkdir(exist_ok=True)
            setup.extend(['-p', 'MemoryMax=8G', '--setenv=XDG_CACHE_HOME=' + str(cache),
                          '--setenv=CARGO_HOME=' + str(cache / 'cargo'),
                          '-p', f'ReadWritePaths={self.checkout} {self.work} {cache}'])
        else:
            scratch = self.work / self.group
            if scratch.exists():
                writable = [scratch]
                if self.shared_scratch is not None:
                    writable.append(self.shared_scratch)
                setup.extend(['-p', 'ReadWritePaths=' + ' '.join(map(str, writable)),
                              '--setenv=XDG_RUNTIME_DIR=' + str(scratch)])
            setup.extend(['--uid', str(os.getuid()), '--slice', MEASUREMENT_SLICE,
                          '-p', f'AllowedCPUs={self.cpu}', '-p', f'CPUAffinity={self.cpu}',
                          '-p', 'MemoryMax=2G', '-p', 'AmbientCapabilities=CAP_PERFMON'])
            setup.extend(['-p', 'Delegate=yes', '-p', 'DelegateSubgroup=guest'])
        return subprocess.Popen([*self.runtime, *setup, '--', *map(str, argv)], stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=stderr)

    def result(self, deadline):
        return command([*self.control, 'show', '-p', 'Result', '--value', self.name],
                       deadline, check=False).stdout.strip()

    def stop(self, deadline):
        terminate(self.control, self.name, deadline)


def terminate(control, name, deadline):
    status = command([*control, 'show', '-p', 'ControlGroup', '--value', name], deadline, check=False)
    group = status.stdout.strip()
    command([*control, 'stop', name], deadline, check=False)
    if group.startswith('/') and cgroup_populated(CGROUP / group.lstrip('/')):
        raise RuntimeError(f'owned cgroup did not empty: {name}')


class Pipe:
    """A partial line never extends the absolute READY/DONE deadline."""
    def __init__(self, stdout, raw):
        self.stdout, self.raw = stdout, raw
        self.pending = bytearray()

    def line(self, deadline):
        with selectors.DefaultSelector() as selector:
            selector.register(self.stdout, selectors.EVENT_READ)
            while b'\n' not in self.pending:
                if not selector.select(deadline.remaining()):
                    raise TimeoutError('probe output deadline')
                data = os.read(self.stdout.fileno(), 65536)
                if not data:
                    if self.pending:
                        raise ValueError('truncated probe result')
                    return None
                self.raw.write(data)
                self.raw.flush()
                self.pending.extend(data)
                if len(self.pending) > 1_048_576:
                    raise ValueError('probe record exceeds 1 MiB')
        first, _, rest = self.pending.partition(b'\n')
        self.pending = rest
        return json.loads(first)


def scope_journal(work):
    return work.parent.parent / 'owned-scopes' / work.name


def stop_owned(work, deadline):
    journal = scope_journal(work)
    for path in journal.glob('*.json'):
        unit = read_json(path)
        name = unit['name']
        suffix = work.name.rsplit('-', 1)[-1]
        if not re.fullmatch(rf'{SERVICE}-{suffix}-[a-z0-9-]+\.service', name):
            raise ValueError('invalid owned scope')
        control = ['systemctl', '--user'] if unit['user'] else ['sudo', '-n', 'systemctl']
        terminate(control, name, deadline)
        path.unlink()
    if journal.is_dir():
        journal.rmdir()


def run_group(scope, argv, specs, scope_budget, directory, phases=None):
    observations = {}
    planned = {row['id']: row for row in specs}
    stopped_early = set()
    milestone = 'start'
    outcome, reason = 'probe-failure', 'probe did not complete'
    process = None
    start = scope_budget.clock()
    acquisition_started = utc(time.time())
    inner = Deadline(scope_budget.clock, scope_budget.end - min(0.5, scope_budget.remaining() / 4))
    raw_path = directory / 'stdout.jsonl'
    try:
        with raw_path.open('wb') as raw, (directory / 'stderr').open('wb') as error:
            process = scope.start(argv, inner, error)
            with process.stdout, process.stdin:
                stream = Pipe(process.stdout, raw)
                deadline = inner
                remaining_phases = list(phases or {})
                if remaining_phases:
                    deadline = inner.cap(phases[remaining_phases[0]])
                while (message := stream.line(deadline)) is not None:
                    event = message['event']
                    if event == 'ready' and milestone == 'start':
                        milestone = 'ready'
                    elif event == 'result' and milestone.startswith(('ready', 'result')):
                        row = message['row']
                        spec = planned[row]
                        previous = observations.get(row)
                        prefix_metric = next((m['name'] for m in spec['metrics'] if m['rule'] == 'scaling'), None)
                        if previous:
                            old = previous['metrics'][prefix_metric]
                            new = message['metrics'][prefix_metric]
                            if row in stopped_early or not old.items() < new.items():
                                raise ValueError('duplicate or changed result')
                        if phases and (not remaining_phases or spec['phase'] != remaining_phases[0]):
                            raise ValueError('out-of-order dev phase')
                        measured_at = utc(time.time())
                        message.setdefault('started_at', previous['started_at'] if previous else acquisition_started)
                        message.setdefault('measured_at', measured_at)
                        acquisition_started = measured_at
                        message.setdefault('raw_path', str(raw_path))
                        observations[row] = message
                        milestone = f'result:{row}'
                        validated = accept_row(spec, message)
                        early = scope.group == 'store-insert' and any(
                            finding['rule'] == 'store-scaling' for finding in validated['findings'])
                        if early:
                            stopped_early.add(row)
                        process.stdin.write(b'stop\n' if early else b'continue\n')
                        process.stdin.flush()
                        if remaining_phases and all(r['id'] in observations for r in specs
                                                   if r['phase'] == remaining_phases[0]):
                            remaining_phases.pop(0)
                            if remaining_phases:
                                deadline = inner.cap(phases[remaining_phases[0]])
                    elif event == 'done' and milestone.startswith(('ready', 'result')):
                        milestone = 'done'
                    else:
                        raise ValueError(f'unexpected probe event {event} after {milestone}')
                code = process.wait(timeout=deadline.remaining())
                if code == 0 and milestone == 'done':
                    if stopped_early:
                        outcome, reason = 'unavailable', 'Store insert prefix proved a regression'
                    elif planned.keys() == observations.keys():
                        outcome, reason = 'complete', None
                    else:
                        outcome, reason = 'unavailable', 'probe finished without a result for this row'
                elif code:
                    status = scope.result(scope_budget)
                    outcome = {'oom-kill': 'cap-exceeded', 'timeout': 'timeout'}.get(status, 'probe-failure')
                    reason = f'probe service exited {code}' + (f' ({status})' if status else '')
    except (TimeoutError, subprocess.TimeoutExpired):
        outcome, reason = 'timeout', 'probe deadline'
    except (OSError, RuntimeError, ValueError, KeyError, IndexError, TypeError) as error:
        reason = str(error)
    finally:
        if process:
            scope.stop(scope_budget)
            process.wait(timeout=scope_budget.remaining())
    receipt = {'last_milestone': milestone, 'elapsed_s': scope_budget.clock() - start,
               'reason': reason, 'state': outcome, 'raw_path': str(raw_path)}
    if outcome not in ('complete', 'unavailable'):
        # A successful oracle before expiry can prove an early Store red, but
        # a hung teardown cannot supply a completed performance count.
        observations = {row: message for row, message in observations.items() if row in stopped_early}
    for row in planned:
        observations.setdefault(row, receipt | {'row': row})
    return observations, receipt


def build_bundle(checkout, root, work, deadline, row=None):
    """Materialize prebuilt inputs and stage them under the installed and candidate drivers."""
    build_target = TARGET if row is None else row['build_target']
    submitted = submit_inputs(checkout, work, deadline, build_target, materialize=True)
    outputs = submitted.pop('outputs')
    if len(outputs) != 1:
        raise ValueError('expected exactly one materialized bundle')
    built = checkout / next(iter(outputs.values()))
    if not built.is_dir():
        raise ValueError('build output missing')
    bundle = work / 'bundle'
    bundle.mkdir()
    for entry in built.iterdir():
        if entry.name == 'place-recipe.tar.gz':
            recipe = bundle / 'place-recipe'
            recipe.mkdir()
            command(['tar', '-xf', entry, '-C', recipe], deadline)
        else:
            (bundle / entry.name).symlink_to(entry.resolve())
    provenance = {}
    for name, tree in (('installed', probe_home(root).parents[1]), ('candidate', checkout)):
        home = tree / 'bench/perf-canary'
        try:
            load_plan(home / 'rows.json')
        except (OSError, ValueError, KeyError, TypeError, AttributeError):
            # An installed contract from before the protocol is refused; the candidate requalifies.
            provenance[name] = None
            continue
        provenance[name] = stage(home / 'probes.py', bundle, work / f'stage-{name}', deadline, checkout)
    return {'bundle': str(bundle), 'provenance': provenance, 'execution': submitted}


def stage(driver, bundle, scratch, deadline, cwd):
    scratch.mkdir()
    staged = command([sys.executable, driver, 'stage', '--bundle', bundle, '--scratch', scratch],
                     deadline, cwd=cwd)
    inputs = json.loads(staged.stdout)
    if any(not inputs.get(key) for key in ('inputs', 'images', 'tools', 'mounts')):
        raise ValueError('materialization omitted required provenance')
    return inputs


def submit_inputs(checkout, work, deadline, build_target=TARGET, *, materialize,
                  platform='//tools/buck2:release', fast_class=True, keep_going=False, fetch_registry=True):
    """Build the input bundle on the fast Kiln class; a prebuild leaves outputs remote."""
    config = ConfigParser(interpolation=None)
    targets = (build_target,) if isinstance(build_target, str) else tuple(build_target)
    # cquery audits configured targets. Build still selects their requested subtargets.
    providers = tuple(dict.fromkeys(target.partition('[')[0] for target in targets))
    expression = providers[0] if len(providers) == 1 else f'set({" ".join(providers)})'
    started = deadline.clock()
    if fetch_registry:
        command([sys.executable, '-c', CARGO_FETCH], deadline, cwd=checkout)
    try:
        command([sys.executable, checkout / 'tools/buck2/prepare.py'], deadline, cwd=checkout)
    except CommandError as error:
        if (not materialize or keep_going) and (BOOTSTRAP_BUILD_ERROR.search(error.stderr)
                                              or PROJECTION_BOOTSTRAP_LOOP.search(error.stderr)):
            raise Refused('unbuildable', str(error)) from error
        raise
    if not config.read(checkout / '.buckconfig.local'):
        raise Refused('build-failure', 'missing generated Buck2 RE configuration')
    routing = config['hirsel']['remote_properties']
    advertised = check_execution_capability(config['buck2_re_client'], deadline) if fast_class else []
    if fast_class:
        routing = properties(routing)
    buck = checkout / '.buck2/bin/buck2'
    config_args = ['--target-platforms', platform,
                   '-c', 'hirsel.execution=remote', '-c', f'hirsel.remote_properties={routing}']
    try:
        audit = command([buck, 'cquery', f'deps({expression})', '--json', '--output-attribute',
                         '^buck\\.execution_platform$', *config_args], deadline, cwd=checkout).stdout
        nodes = json.loads(audit)
        if not nodes or any(not target['buck.execution_platform'].startswith('root//tools/buck2:pool_')
                            for target in nodes.values()):
            raise Refused('build-failure', 'an input target resolved outside the Kiln execution platforms')
        (work / 'execution-platforms.json').write_text(audit)
        materializations = [] if materialize else ['--materializations', 'none']
        prepared = deadline.clock()
        event_log = work / 'build.pb.zst'
        flags = ['--event-log', event_log, '--keep-going'] if keep_going else []
        argv = [buck, 'build', *flags, '-j2', '--remote-only', '--show-full-json-output',
                *materializations, *config_args, *targets]
        built = command(argv, deadline, cwd=checkout, check=not keep_going)
        if built.returncode and built.returncode != BUCK_USER_ERROR:
            raise CommandError(argv, built)
        completed = deadline.clock()
    except CommandError as error:
        if not materialize and error.returncode == BUCK_USER_ERROR:
            raise Refused('unbuildable', str(error)) from error
        raise
    (work / 'build-output.json').write_text(built.stdout)
    trace = command([buck, 'log', 'what-ran', '--format', 'json'], deadline, cwd=checkout).stdout
    (work / 're-actions.jsonl').write_text(trace)
    executors = {}
    for line in trace.splitlines():
        if line.strip():
            executor = (json.loads(line).get('reproducer') or {}).get('executor', 'unknown')
            executors[executor] = executors.get(executor, 0) + 1
    if set(executors) - {'Cache', 'Re'}:
        raise Refused('build-failure', f'inputs ran outside Kiln RE: {executors}')
    timing = {}
    if keep_going:
        from buck2.event_logs import commands

        elapsed = dict.fromkeys(('queue', 'wall', 'upload', 'download'), 0.0)
        for record in commands([event_log], buck2=buck):
            if not record['cached']:
                for phase in elapsed:
                    elapsed[phase] += record[phase]
        elapsed['execute'] = elapsed.pop('wall')
        timing = {'executed_action_seconds': elapsed, 'event_log': str(event_log)}
    return {'outputs': json.loads(built.stdout or '{}'), 'mode': 'remote-only', 'properties': routing,
            'capabilities': advertised, 'targets': len(nodes), 'executors': executors,
            'returncode': built.returncode, 'failure': built.stderr[-4000:] if built.returncode else None,
            'prepare_s': prepared - started, 'buck_wall_s': completed - prepared,
            'materialized': materialize, 'platforms': str(work / 'execution-platforms.json'),
            'trace': str(work / 're-actions.jsonl')} | timing


def measure(host, plan, build, work, deadline, clock):
    """Run one pass: plan names the pass, its contract's driver and the rows it measures."""
    observations = {}
    stages = {}
    tmp = Path('/dev/shm') / f'{SERVICE}-{work.name}-{plan["pass"]}'
    tmp.mkdir(mode=0o700)
    cpus_for_groups = host.config['cpus']

    def schedule(index):
        local, timings = {}, {}
        for group, limit in GROUPS[index]:
            specs = [row for row in plan['rows'] if row['group'] == group]
            if not specs:
                continue
            label = group if plan['pass'] == 'gate' else f'{plan["pass"]}-{group}'
            if deadline.end - clock() < 1:
                timings[label] = {'state': 'timeout', 'reason': 'measure stage spent', 'last_milestone': 'start'}
                local.update((row['id'], timings[label] | {'row': row['id']}) for row in specs)
                continue
            scope_budget = deadline.cap(limit)
            scratch = work / label
            scratch.mkdir()
            request = scratch / 'request.json'
            phases = DEV_PHASES if group == 'dev' else None
            compile_scratch = None
            if group in ('langarena-cold', 'langarena-edit'):
                compile_scratch = work / f'{plan["pass"]}-compile'
                compile_scratch.mkdir(exist_ok=True)
            write_json(request, dict(cpu=cpus_for_groups[index], pmu=PMU, rows=specs, bundle=build['bundle'],
                                     checkout=str(host.checkout), scratch=str(scratch), tmpfs=str(tmp / str(index)),
                                     deadline=scope_budget.end, phase_limits=phases,
                                     native_row_limit_s=10, fixture=plan['contract'],
                                     compile_work=str(compile_scratch / 'langarena-work') if compile_scratch else None))
            argv = [sys.executable, plan['driver'], 'measure', '--request', request]
            scope = host.scope(label, cpus_for_groups[index], shared_scratch=compile_scratch)
            received, timings[label] = run_group(scope, argv, specs,
                                                  scope_budget, scratch, phases)
            local.update(received)
        return local, timings

    try:
        for index in range(2):
            (tmp / str(index)).mkdir()
        with ThreadPoolExecutor(max_workers=2) as executor:
            first = executor.submit(schedule, 0)
            second = executor.submit(schedule, 1)
            for future in (first, second):
                results, receipt = future.result()
                observations.update(results)
                stages.update(receipt)
    finally:
        shutil.rmtree(tmp)
    return observations, stages


def fingerprint(tree, contract, host, provenance):
    """A contract's identity: its driver closure, manifest contract, host and staged tools."""
    files = {str(path.relative_to(tree)): hashlib.sha256(path.read_bytes()).hexdigest()
             for pattern in CONTRACT_FILES for path in sorted(tree.glob(pattern)) if path.is_file()}
    return digest({'files': files, 'contract': contract, 'host': host, 'tools': provenance['tools'],
                   'mounts': provenance['mounts']})
