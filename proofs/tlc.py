"""Pinned TLC execution and content-addressed verdicts, one per invocation."""

from dataclasses import asdict, dataclass
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from formal_tools import COMMUNITY, TLC, tlc_classpath

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from tools.lib.verdict import Verdict, file_hash, key  # noqa: E402


COUNTS = re.compile(r'^([\d,]+) states generated, ([\d,]+) distinct states found, ([\d,]+) states left on queue\.$', re.M)
DEPTH = re.compile(r'depth of the complete state graph search is (\d+)')
ERRORS = re.compile(r'^Error: (.+)$', re.M)
TRACE_DEFAULTS = {'TraceRunnerGate': 'traces/runner-gate-trace-green.ndjson',
                  'TraceStoreRetention': 'traces/retention-trace-green.ndjson'}


TLA_TOKENS = re.compile(r'\(\*|\\\*[^\n]*|"(?:\\.|[^"\\])*"|[A-Za-z_]\w*|[^\s]')
BLOCK_TOKENS = re.compile(r'\(\*|\*\)')


def imports(text):
    # Skip strings and both comment forms, including nested block comments.
    tokens, nesting, offset = [], 0, 0
    while match := (BLOCK_TOKENS if nesting else TLA_TOKENS).search(text, offset):
        offset = match.end()
        token = match[0]
        if token == '(*':
            nesting += 1
        elif nesting:
            nesting -= 1
        elif not token.startswith(('"', r'\*')):
            tokens.append(token)
    for index, token in enumerate(tokens[:-1]):
        if token in ('EXTENDS', 'INSTANCE'):
            yield tokens[index + 1]
            if token == 'EXTENDS':
                while index + 3 < len(tokens) and tokens[index + 2] == ',':
                    yield tokens[index + 3]
                    index += 2


def local_closure(model, removed=()):
    """All local EXTENDS/INSTANCE imports; the pinned jars supply the rest."""
    modules = {path.stem: path for path in (*model.parent.glob('*.tla'), *removed) if path.parent == model.parent}
    reached, frontier = set(), [model]
    while frontier:
        path = frontier.pop()
        if path in reached:
            continue
        reached.add(path)
        if path.is_file():
            frontier.extend(modules[name] for name in set(imports(path.read_text())) & modules.keys())
    return sorted(reached)


@dataclass(frozen=True)
class Expect:
    violation: str | None = None
    temporal: bool = False
    witness: bool = False
    closed_also: bool = False  # Diagnostic prefix probes can either close or reach their witness.
    continue_after_violation: bool = False
    depths: tuple[int, ...] | None = None
    rejected_trace: str | None = None

    def outcome(self, result):
        out = result.stdout + result.stderr
        counts = COUNTS.findall(out)
        depth = DEPTH.search(out)
        depth = int(depth[1]) if depth else None
        closed = (result.returncode == 0 and counts and int(counts[-1][2].replace(',', '')) == 0
                  and int(counts[-1][1].replace(',', '')) > 0)
        errors = set(ERRORS.findall(out)) - {'The behavior up to this point is:', 'The following behavior constitutes a counter-example:'}
        if self.violation:
            if self.temporal:
                # TLC can print the aggregate message even for a sole configured property.
                expected = {'Temporal properties were violated.', f'Temporal property {self.violation} was violated.'}
            else:
                expected = {f'Invariant {self.violation} is violated.', f'Action property {self.violation} is violated.'}
            status_ok = (closed if self.continue_after_violation
                         else result.returncode == (13 if self.temporal else 12))
            if status_ok and len(errors) == 1 and errors <= expected:
                if self.witness:
                    return 'Passed'
                return {'RefutedExpected': {'label': self.violation, 'depth': depth}}
            if not self.closed_also:
                return None
        if not (closed and not errors and depth is not None and 'No error has been found' in out
                and (self.depths is None or depth in self.depths)):
            return None
        if self.rejected_trace:
            return {'RefutedExpected': {'label': self.rejected_trace, 'depth': depth}}
        generated, distinct, _ = (int(n.replace(',', '')) for n in counts[-1])
        return {'Exhaustive': {'states': distinct, 'edges': generated, 'depth': depth, 'witnesses': {}}}


def run_tlc(model, config, meta, *, workers, heap='2g', deadlock=False, trace=None, expect=Expect(), cacheable=True):
    """Return the raw TLC observation and the admitted outcome (None on any mismatch)."""
    cp = tlc_classpath()
    flags = ['-noGenerateSpecTE']
    if not deadlock:
        flags.append('-deadlock')
    if expect.continue_after_violation:
        flags.append('-continue')
    workers = 1 if expect.violation or expect.rejected_trace else workers
    cmd = ['java', f'-Xmx{heap}', '-XX:+UseParallelGC', '-cp', cp, 'tlc2.TLC', *flags,
           '-workers', str(workers), '-metadir', str(meta), '-config', str(config.resolve()), model.name]
    # These specs read TRACE_FILE; don't let the shell silently select another trace
    # or inject JVM flags into a run keyed as the pinned checker.
    env = ({name: os.environ[name] for name in ('PATH', 'HOME', 'TMPDIR') if name in os.environ}
           if cacheable else os.environ.copy())
    if trace:
        env['TRACE_FILE'] = str(trace.resolve())

    def execute():
        # TLC extracts standard modules into its Java temp directory.
        with tempfile.TemporaryDirectory(prefix='java-', dir=Path(meta).parent) as work:
            return subprocess.run([cmd[0], f'-Djava.io.tmpdir={work}', *cmd[1:]], cwd=model.parent,
                                  env=env, text=True, capture_output=True)

    hirsel = os.environ.get('HIRSEL_VERDICT_CLI') if cacheable else None
    started = time.monotonic()
    if not hirsel:
        result = execute()
        return result, expect.outcome(result)

    digest = key('hirsel.verify.tlc.v1', TLC, COMMUNITY, model.name,
                 [(path.name, file_hash(path)) for path in local_closure(model)], file_hash(config),
                 file_hash(trace) if trace else None, heap, flags, asdict(expect), file_hash(__file__))
    verdict = Verdict(hirsel, 'tool:tlc-v1', digest)
    evidence = Path(f'{meta}.verdict.json')
    evidence.unlink(missing_ok=True)
    outcome = verdict.get('--stdout', str(evidence))
    if outcome is not None:
        try:
            status, stdout, stderr = json.loads(evidence.read_text())
            if type(status) is not int or not isinstance(stdout, str) or not isinstance(stderr, str):
                raise ValueError('invalid TLC verdict evidence')
            result = subprocess.CompletedProcess(cmd, status, stdout, stderr)
            if expect.outcome(result) == outcome:
                print(f'TLC verdict hit: {model.stem}', file=sys.stderr, flush=True)
                return result, outcome
        except (OSError, TypeError, ValueError):
            pass
    result = execute()
    outcome = expect.outcome(result)
    if outcome is not None:
        evidence.write_text(json.dumps([result.returncode, result.stdout, result.stderr], ensure_ascii=False))
        verdict.put(outcome, started, '--stdout', str(evidence))
    return result, outcome


def main():
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('-config', type=Path, required=True)
    parser.add_argument('-workers', type=int, default=1)
    parser.add_argument('-deadlock', action='store_true', help='disable the deadlock check')
    parser.add_argument('model', type=Path)
    args = parser.parse_args()
    if args.workers <= 0:
        parser.error('-workers must be a positive integer')
    model = args.model.resolve()
    trace = os.environ.get('TRACE_FILE')
    if not trace:
        trace = TRACE_DEFAULTS.get(model.stem)
    if trace:
        trace = model.parent / trace
    # Only the proof runners declare the complete inputs and expected outcome.
    # A generic model can read files and the environment through CommunityModules.
    with tempfile.TemporaryDirectory(prefix='hirsel-tlc-') as work:
        result, _ = run_tlc(model, args.config, Path(work) / 'meta', workers=args.workers,
                            deadlock=not args.deadlock, trace=trace, cacheable=False)
    sys.stdout.write(result.stdout)
    sys.stderr.write(result.stderr)
    return result.returncode


if __name__ == '__main__':
    sys.exit(main())
