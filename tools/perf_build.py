"""Build the artifact inputs used by the correctness dispatcher."""
from configparser import ConfigParser
from dataclasses import dataclass
import json
import re
import subprocess
import sys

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


def submit_inputs(checkout, work, deadline, targets, *, platform):
    config = ConfigParser(interpolation=None)
    # cquery audits configured targets. Build still selects their requested subtargets.
    providers = tuple(dict.fromkeys(target.partition('[')[0] for target in targets))
    expression = providers[0] if len(providers) == 1 else f'set({" ".join(providers)})'
    started = deadline.clock()
    try:
        command([sys.executable, checkout / 'tools/buck2/prepare.py'], deadline, cwd=checkout)
    except CommandError as error:
        if (BOOTSTRAP_BUILD_ERROR.search(error.stderr)
                or PROJECTION_BOOTSTRAP_LOOP.search(error.stderr)):
            raise Refused('unbuildable', str(error)) from error
        raise
    if not config.read(checkout / '.buckconfig.local'):
        raise Refused('build-failure', 'missing generated Buck2 RE configuration')
    routing = config['hirsel']['remote_properties']
    buck = checkout / '.buck2/bin/buck2'
    config_args = ['--target-platforms', platform,
                   '-c', 'hirsel.execution=remote', '-c', f'hirsel.remote_properties={routing}']
    audit = command([buck, 'cquery', f'deps({expression})', '--json', '--output-attribute',
                     '^buck\\.execution_platform$', *config_args], deadline, cwd=checkout).stdout
    nodes = json.loads(audit)
    if not nodes or any(not target['buck.execution_platform'].startswith('root//tools/buck2:pool_')
                        for target in nodes.values()):
        raise Refused('build-failure', 'an input target resolved outside the Kiln execution platforms')
    (work / 'execution-platforms.json').write_text(audit)
    prepared = deadline.clock()
    event_log = work / 'build.pb.zst'
    argv = [buck, 'build', '--event-log', event_log, '--keep-going', '-j2', '--remote-only',
            '--show-full-json-output', *config_args, *targets]
    built = command(argv, deadline, cwd=checkout, check=False)
    if built.returncode and built.returncode != BUCK_USER_ERROR:
        raise CommandError(argv, built)
    completed = deadline.clock()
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
    from buck2.event_logs import commands
    elapsed = dict.fromkeys(('queue', 'wall', 'upload', 'download'), 0.0)
    for record in commands([event_log], buck2=buck):
        if not record['cached']:
            for phase in elapsed:
                elapsed[phase] += record[phase]
    elapsed['execute'] = elapsed.pop('wall')
    timing = {'executed_action_seconds': elapsed, 'event_log': str(event_log)}
    return {'outputs': json.loads(built.stdout or '{}'), 'mode': 'remote-only', 'properties': routing,
            'targets': len(nodes), 'executors': executors,
            'returncode': built.returncode, 'failure': built.stderr[-4000:] if built.returncode else None,
            'prepare_s': prepared - started, 'buck_wall_s': completed - prepared,
            'materialized': True, 'platforms': str(work / 'execution-platforms.json'),
            'trace': str(work / 're-actions.jsonl')} | timing
