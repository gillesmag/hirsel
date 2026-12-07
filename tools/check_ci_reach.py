#!/usr/bin/env python3
"""Census: every Buck test target reaches a hosted lane that runs on landed code, or says why not.

    tools/check_ci_reach.py      check the census (run by `fmt.py --check` after `build inputs`)

Lanes land by pushing to main, so a gate that runs only on `pull_request` never sees landed code.
This reads the `full-tests` universe with one `buck2 uquery` and the workflow text under
`.github/workflows`, and fails when:

- a universe target is not run whole by any step reachable on a landed event (`schedule`, `push`
  to main, or `workflow_dispatch` of a workflow tools/ci/cadence.py's host timer dispatches on
  main, directly or through `workflow_call`) and is not a `[[gap]]` in `tools/ci/reach.toml`;
- a `[[gap]]` entry is stale: it matches no universe target, or only targets a landed step reaches;
- a workflow, job or step runs on `pull_request` but on no landed event (a PR-only trigger, a
  `pull_request: paths:` workflow without a schedule, or an `if:` guard on the event), unless it is
  a `[[pr_only]]` entry, which in turn must still be PR-only;
- a workflow names a test target outside the universe that is not an `[[outside]]` entry;
- a selector that filters on a Buck `labels` value (an attrfilter over labels) or an `except` clause of the
  universe query is not declared, or a declaration no longer matches anything;
- a `[[script]]` gate in `tools/ci/reach.toml` (a check that is not a test target, such as
  tools/buck2/clippy.py) is not run by a step with its `gate` id on a landed event;
- a `tools/ci/known-reds.toml` entry names a target outside the universe, a gate or job no workflow
  has (a gate is a step id, or `tla-<cell>` of a proofs/cells.py cell), a law label not of the law board's form (`law:<package>@<major>/<path>`,
  `law:<package>@<major>:infra`, `law:board:infra`), or a ticket that is not a ticket tree reference
  (`<path>.md` or `<path>.md#<heading slug>`). Which laws a package
  has needs the compiler, so a law entry is checked for its form only.

A filtered run (`tools/test-filter`, or `buck2 test //:x -- <args>`) does not reach its target: it
runs a subset. `full-tests` runs only `--shard I/N` or `--target LABEL`: a `--target` run reaches its
targets, a matrix `--shard` expression is taken as the full union and reaches the universe, and a
literal `--shard I/N` reaches nothing. Any other `full-tests` command (bare, or fed an expanded
argument list like tier M's planned leaves) reaches nothing: tier M runs a capped subset, and tier N's
matrix `--shard` is what reaches the universe.

The census is hermetic: a ticket is checked for its form only, the same on the host and on a hosted
runner. A known red that keeps passing is rot that tier N's run summary reports (`known-reds:rot`,
`tools/ci/tiers.py`), never this lint.
"""
from fnmatch import fnmatchcase
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools/ci'))
# The workflows the host timer dispatches on main.
from cadence import WORKFLOWS as TIMED  # noqa: E402
WORKFLOWS = '.github/workflows'
REACH = 'tools/ci/reach.toml'
KNOWN_REDS = 'tools/ci/known-reds.toml'
FULL_TESTS = 'tools/toolchain-dist/full-tests'
LABEL_FILTER = re.compile(r'attrfilter\(\s*labels\s*,\s*["\']([^"\']+)["\']')


# ---- a YAML subset: block mappings and sequences, plain/quoted/block scalars, flow lists ----

def _lines(text):
    out = []
    for raw in text.splitlines():
        stripped = raw.strip()
        out.append((len(raw) - len(raw.lstrip(' ')), stripped, raw))
    return out


def _scalar(value):
    value = value.strip()
    if value[:1] in '"\'':
        quote = value[0]
        end = value.find(quote, 1)
        return value[1:end] if end > 0 else value[1:]
    value = re.sub(r'\s+#.*$', '', value)
    if value.startswith('[') and value.endswith(']'):
        return [_scalar(item) for item in value[1:-1].split(',') if item.strip()]
    return value


def _split_key(text):
    match = re.match(r'^("[^"]*"|\'[^\']*\'|[^\s:#][^:#]*?)\s*:(?:\s+(.*)|\s*)$', text)
    if not match or text.startswith('- '):
        return None
    return _scalar(match.group(1)), (match.group(2) or '').strip()


class _Yaml:
    def __init__(self, text):
        self.lines = _lines(text)
        self.pos = 0

    def _skip(self):
        while self.pos < len(self.lines) and (not self.lines[self.pos][1] or self.lines[self.pos][1].startswith('#')):
            self.pos += 1

    def _block_scalar(self, parent_indent, style):
        body = []
        while self.pos < len(self.lines):
            indent, stripped, raw = self.lines[self.pos]
            if stripped and indent <= parent_indent:
                break
            body.append(raw)
            self.pos += 1
        cut = min((len(line) - len(line.lstrip(' ')) for line in body if line.strip()), default=0)
        body = [line[cut:] for line in body]
        return ' '.join(line.strip() for line in body if line.strip()) if style == '>' else '\n'.join(body)

    def _value(self, parent_indent, inline):
        if inline and inline[0] in '|>':
            return self._block_scalar(parent_indent, inline[0])
        if inline:
            return _scalar(inline)
        self._skip()
        if self.pos >= len(self.lines):
            return None
        indent, stripped, _ = self.lines[self.pos]
        if indent > parent_indent or (indent == parent_indent and stripped.startswith('- ')):
            return self.node(indent)
        return None

    def node(self, indent):
        self._skip()
        if self.pos < len(self.lines) and self.lines[self.pos][1].startswith('-'):
            return self._sequence(indent)
        return self._mapping(indent)

    def _mapping(self, indent, first=None):
        result = {}
        if first is not None:
            key, inline = first
            result[key] = self._value(indent, inline)
        while True:
            self._skip()
            if self.pos >= len(self.lines):
                return result
            line_indent, stripped, _ = self.lines[self.pos]
            if line_indent != indent or stripped.startswith('- '):
                return result
            entry = _split_key(stripped)
            self.pos += 1
            if entry:
                result[entry[0]] = self._value(indent, entry[1])

    def _sequence(self, indent):
        result = []
        while True:
            self._skip()
            if self.pos >= len(self.lines):
                return result
            line_indent, stripped, _ = self.lines[self.pos]
            if line_indent != indent or not stripped.startswith('-'):
                return result
            rest = stripped[1:].strip()
            self.pos += 1
            if not rest:
                result.append(self.node(indent + 2))
                continue
            entry = _split_key(rest)
            if entry:
                result.append(self._mapping(indent + 2, entry))
            else:
                result.append(_scalar(rest))


def parse_yaml(text):
    parser = _Yaml(text)
    return parser.node(0) or {}


# ---- GitHub expression evaluation: True, False, a string, or None for unknown ----

_TOKEN = re.compile(r"\s*(\$\{\{|\}\}|&&|\|\||==|!=|!|\(|\)|,|'(?:[^']|'')*'|[A-Za-z_][\w.\-*\[\]]*|-?\d+(?:\.\d+)?)")


def _tokens(text):
    tokens, pos = [], 0
    while pos < len(text):
        match = _TOKEN.match(text, pos)
        if not match:
            if text[pos:].strip():
                return None
            break
        if match.group(1) not in ('${{', '}}'):
            tokens.append(match.group(1))
        pos = match.end()
    return tokens


class _Expr:
    def __init__(self, tokens, context):
        self.tokens, self.pos, self.context = tokens, 0, context

    def peek(self):
        return self.tokens[self.pos] if self.pos < len(self.tokens) else None

    def take(self):
        self.pos += 1
        return self.tokens[self.pos - 1]

    def parse_or(self):
        left = self.parse_and()
        while self.peek() == '||':
            self.take()
            right = self.parse_and()
            left = True if _truth(left) is True or _truth(right) is True else (
                False if _truth(left) is False and _truth(right) is False else None)
        return left

    def parse_and(self):
        left = self.parse_cmp()
        while self.peek() == '&&':
            self.take()
            right = self.parse_cmp()
            left = False if _truth(left) is False or _truth(right) is False else (
                True if _truth(left) is True and _truth(right) is True else None)
        return left

    def parse_cmp(self):
        left = self.parse_unary()
        while self.peek() in ('==', '!='):
            op = self.take()
            right = self.parse_unary()
            if left is None or right is None:
                left = None
            else:
                equal = str(left).lower() == str(right).lower() if isinstance(left, str) or isinstance(right, str) \
                    else left == right
                left = equal if op == '==' else not equal
        return left

    def parse_unary(self):
        if self.peek() == '!':
            self.take()
            value = _truth(self.parse_unary())
            return None if value is None else not value
        return self.parse_atom()

    def parse_atom(self):
        token = self.take()
        if token == '(':
            value = self.parse_or()
            if self.peek() == ')':
                self.take()
            return value
        if token.startswith("'"):
            return token[1:-1].replace("''", "'")
        if token in ('true', 'false'):
            return token == 'true'
        if re.fullmatch(r'-?\d+(?:\.\d+)?', token):
            return float(token)
        if self.peek() == '(':
            self.take()
            depth = 1
            while depth and self.peek() is not None:
                step = self.take()
                depth += {'(': 1, ')': -1}.get(step, 0)
            return {'cancelled': False}.get(token)
        if token not in self.context and token.startswith('inputs.'):
            return False
        return self.context.get(token)


def _truth(value):
    if value is None or isinstance(value, bool):
        return value
    return bool(value)


def may_run(condition, context):
    """Whether a job or step `if:` can be true under `context`; unknown terms count as true."""
    if condition is None or condition == '':
        return True
    if isinstance(condition, bool):
        return condition
    tokens = _tokens(str(condition))
    if not tokens:
        return True
    try:
        value = _truth(_Expr(tokens, context).parse_or())
    except IndexError:
        return True
    return value is not False


def _context(event, inputs):
    context = {'github.event_name': event, 'github.ref': 'refs/heads/main', 'github.ref_name': 'main',
               'github.ref_type': 'branch'}
    for name, value in inputs.items():
        context[f'inputs.{name}'] = value
    return context


# ---- workflow walking ----

def triggers(workflow):
    on = workflow.get('on', workflow.get(True))
    if isinstance(on, str):
        return {on: None}
    if isinstance(on, list):
        return {name: None for name in on}
    return on or {}


def landed_events(on, name):
    events = ['workflow_dispatch'] if name in TIMED and 'workflow_dispatch' in on else []
    if 'schedule' in on:
        events.append('schedule')
    push = on.get('push')
    if 'push' in on:
        push = push or {}
        branches = push.get('branches')
        tags_only = 'tags' in push and branches is None
        if not tags_only and (branches is None or any(fnmatchcase('main', b) for b in branches)):
            events.append('push')
    return events


def call_inputs(job, context):
    inputs = {}
    for name, value in (job.get('with') or {}).items():
        if isinstance(value, str) and '${{' in value:
            tokens = _tokens(value)
            inputs[name] = _truth(_Expr(tokens, context).parse_or()) if tokens else None
        else:
            inputs[name] = {'true': True, 'false': False}.get(str(value).lower(), value)
    return inputs


def walk(workflows):
    """Yield (workflow name, job, step or None, event, inputs) for every reachable job and step.

    Starts from each workflow's own triggers (landed events and `pull_request`) and follows local
    `workflow_call` uses with the inputs the caller passes; an input the caller does not pass is false.
    """
    seen = set()
    work = []
    for name, workflow in workflows.items():
        on = triggers(workflow)
        for event in landed_events(on, name) + (['pull_request'] if 'pull_request' in on else []):
            work.append((name, event, ()))
    while work:
        name, event, inputs = work.pop()
        key = (name, event, inputs)
        if key in seen or name not in workflows:
            continue
        seen.add(key)
        context = _context(event, dict(inputs))
        for job_name, job in (workflows[name].get('jobs') or {}).items():
            if not isinstance(job, dict) or not may_run(job.get('if'), context):
                continue
            yield name, job_name, None, event, inputs
            uses = job.get('uses')
            if isinstance(uses, str) and uses.startswith('./.github/workflows/'):
                passed = tuple(sorted(call_inputs(job, context).items(), key=lambda item: item[0]))
                work.append((uses.rsplit('/', 1)[1], event, passed))
            for step in job.get('steps') or ():
                if isinstance(step, dict) and may_run(step.get('if'), context):
                    yield name, job_name, step, event, inputs


def canonical(target):
    target = target.strip('"\'')
    return target[4:] if target.startswith('root//') else target


def invocations(run):
    """Yield (targets, whole, universal) for each test command in a shell `run:` body.

    `whole` False means a filtered subset. `universal` means the default full-tests universe: a matrix
    `--shard`. A bare `full-tests`, a literal shard or an expanded argument list reaches nothing.
    """
    text = re.sub(r'\\\n', ' ', run)
    for command in re.split(r'\n|;|&&|\|\||\|', text):
        try:
            words = shlex.split(command, comments=True)
        except ValueError:
            words = command.split()
        while words and (re.fullmatch(r'[A-Za-z_]\w*=.*', words[0]) or words[0] in ('then', 'do', 'else', 'exec')):
            words = words[1:]
        if not words:
            continue
        if re.fullmatch(r'python3?(?:\.\d+)?', words[0]) and len(words) > 1:
            words = words[1:]
        # tools/ci/user_tree.sh runs its command in the runner's user manager tree.
        if words[0].endswith('tools/ci/user_tree.sh') and words[1:2] == ['run']:
            words = words[2:]
        if not words:
            continue
        head = words[0]
        if head.endswith('buck2') and 'test' in words[1:2]:
            rest = words[2:]
            split = rest.index('--') if '--' in rest else len(rest)
            targets = [canonical(w) for w in rest[:split] if '//' in w]
            yield targets, not rest[split + 1:], False
        elif head.endswith('tools/test-filter'):
            yield [canonical(w) for w in words[1:] if '//' in w and not w.startswith('-')], False, False
        elif head.endswith('toolchain-dist/full-tests'):
            targets = [canonical(words[i + 1]) for i, w in enumerate(words[:-1]) if w == '--target']
            shards = [words[i + 1] for i, w in enumerate(words[:-1]) if w == '--shard']
            if targets:
                yield targets, True, False
            elif shards and all('${{' in s for s in shards):
                yield [], True, True
            else:
                yield [], False, False


# ---- the census ----

def universe_query(root):
    text = (root / FULL_TESTS).read_text()
    match = re.search(r'^TESTS = \(\s*((?:\'[^\']*\'\s*)+)\)', text, re.M)
    if not match:
        raise ValueError(f'{FULL_TESTS}: cannot find the TESTS universe query')
    return ''.join(re.findall(r"'([^']*)'", match.group(1)))


def query_universe(root):
    """Return (universe, suites, labels) from one uquery: the full-tests targets, each test suite's
    members and each universe target's Buck labels."""
    buck = root / '.buck2/bin/buck2'
    query = f"({universe_query(root)}) + kind('^_test_suite$', //:)"
    out = subprocess.run([str(buck), 'uquery', query, '--output-attribute', 'buck.type', '--output-attribute', 'tests',
                          '--output-attribute', 'labels', '--json'], cwd=root, check=True,
                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True).stdout
    universe, suites, labels = set(), {}, {}
    for target, attrs in json.loads(out).items():
        if attrs.get('buck.type') == '_test_suite':
            suites[canonical(target)] = [canonical(test) for test in attrs.get('tests') or ()]
        else:
            universe.add(canonical(target))
            labels[canonical(target)] = set(attrs.get('labels') or ())
    return universe, suites, labels


def expand(target, suites, seen=None):
    """The universe-level targets a test target runs: itself, or a suite's members, recursively."""
    if target not in suites:
        return {target}
    seen = seen if seen is not None else set()
    if target in seen:
        return set()
    seen.add(target)
    return set().union(*(expand(member, suites, seen) for member in suites[target]))


def label_filters(root):
    out = subprocess.run(['git', 'grep', '-n', '-E', r'attrfilter\(\s*labels', '--', 'tools', '.github', 'core/tools'],
                         cwd=root, stdout=subprocess.PIPE, text=True).stdout
    found = {}
    for line in out.splitlines():
        for label in LABEL_FILTER.findall(line):
            found.setdefault(label, line.split(':', 2)[0] + ':' + line.split(':', 2)[1])
    return found


def census(universe, workflows, reach, query, filters, suites=None, default=None):
    """Return the census problems for a universe, parsed workflows, reach.toml data, the universe query
    text and the label filters in use ({label: where}), the test suites ({suite: members}) and the
    default universe that a matrix `full-tests --shard` runs (the universe less its label-filtered targets). Pure."""
    suites = suites or {}
    problems = []
    reached, used, pr_steps, landed_steps, landed_gates = set(), {}, {}, set(), {}
    whole_universe = False
    for name, job_name, step, event, _ in walk(workflows):
        where = (name, job_name, None if step is None else (step.get('name') or step.get('run') or step.get('uses')))
        if event == 'pull_request':
            pr_steps.setdefault(where, step)
            continue
        landed_steps.add(where)
        run = step.get('run') if step else None
        if not isinstance(run, str):
            continue
        landed_gates.setdefault(step.get('id'), []).append(run)
        for targets, whole, universal in invocations(run):
            whole_universe |= universal and whole
            for target in targets:
                used.setdefault(target, f'{name} / {job_name}')
                if whole:
                    reached |= expand(target, suites)
    for name, workflow in workflows.items():
        for step in _all_steps(workflow):
            for targets, _, _ in invocations(step):
                for target in targets:
                    used.setdefault(target, name)
    if whole_universe:
        reached |= universe if default is None else default

    for entry in reach.get('script', ()):
        _need(entry, ('path', 'gate', 'reason'), 'script', problems)
        if not any(entry.get('path', '?') in run for run in landed_gates.get(entry.get('gate'), ())):
            problems.append(f'{REACH}: script `{entry.get("path")}` is not run by a step with id '
                            f'`{entry.get("gate")}` on landed code (schedule, or push or a timed dispatch of '
                            f'main); wire it in or delete the entry')

    gaps = {}
    for entry in reach.get('gap', ()):
        _need(entry, ('owner', 'slice', 'reason', 'labels'), 'gap', problems)
        for pattern in entry.get('labels', ()):
            matched = {label for label in universe if fnmatchcase(label, pattern)}
            if not matched:
                problems.append(f'{REACH}: gap `{pattern}` ({entry.get("slice")}) matches no test target in the '
                                f'universe; delete it')
            elif matched <= reached:
                problems.append(f'{REACH}: gap `{pattern}` ({entry.get("slice")}) is reached by a hosted lane now; '
                                f'delete it')
            for label in matched:
                if label in gaps:
                    problems.append(f'{REACH}: {label} is declared by two gap entries')
                gaps[label] = entry
    for label in sorted(universe - reached - set(gaps)):
        problems.append(f'{label}: no hosted lane on landed code (schedule or push to main) runs this test target '
                        f'whole; wire it into a workflow or add it to a [[gap]] in {REACH} with an owner and the '
                        f'slice that removes it')

    declared_pr = {(e.get('workflow'), e.get('job'), e.get('step')): e for e in reach.get('pr_only', ())}
    for entry in declared_pr.values():
        _need(entry, ('workflow', 'job', 'owner', 'slice', 'reason'), 'pr_only', problems)
    pr_only = {where for where in pr_steps if where not in landed_steps}
    pr_jobs = {where[:2] for where in pr_only if where[2] is None}
    for where in sorted(pr_only, key=lambda item: tuple(str(part) for part in item)):
        if where[2] is not None and where[:2] in pr_jobs:
            continue
        if where not in declared_pr:
            what = f'job `{where[1]}`' if where[2] is None else f'step `{where[2]}` in job `{where[1]}`'
            problems.append(f'{WORKFLOWS}/{where[0]}: {what} runs on pull_request but on no landed event; lanes '
                            f'push to main, so it never runs on landed code. Guard it on push or schedule too, or '
                            f'add a [[pr_only]] entry to {REACH}')
    for where in declared_pr:
        if where not in pr_only:
            problems.append(f'{REACH}: pr_only {where} is no longer a pull_request-only job or step; delete it')

    outside = {canonical(e.get('target', '')): e for e in reach.get('outside', ())}
    for target, entry in outside.items():
        _need(entry, ('target', 'reason'), 'outside', problems)
        if target not in used:
            problems.append(f'{REACH}: outside `{target}` is not named by any workflow test step; delete it')
    for target, where in sorted(used.items()):
        if target not in universe and target not in suites and target not in outside:
            problems.append(f'{WORKFLOWS}/{where}: tests `{target}`, which is not in the full-tests universe; fix '
                            f'the label or declare it as [[outside]] in {REACH}')

    declared_filters = {e.get('label'): e for e in reach.get('label_filter', ())}
    for label, entry in declared_filters.items():
        _need(entry, ('label', 'owner', 'slice', 'reason'), 'label_filter', problems)
        if label not in filters:
            problems.append(f'{REACH}: label_filter `{label}` is no longer used by any selector; delete it')
    for label, where in sorted(filters.items()):
        if label not in declared_filters:
            problems.append(f'{where}: selects on the `{label}` label; a label filter can drop targets from every '
                            f'hosted lane, so declare it as a [[label_filter]] in {REACH} with an owner and slice')

    clauses = {clause.strip() for clause in query.split(' except ')[1:]}
    declared_ex = {e.get('clause'): e for e in reach.get('exclusion', ())}
    for clause, entry in declared_ex.items():
        _need(entry, ('clause', 'reason'), 'exclusion', problems)
        if clause not in clauses:
            problems.append(f'{REACH}: exclusion `{clause}` is not in the full-tests query; delete it')
    for clause in sorted(clauses - set(declared_ex)):
        problems.append(f'{FULL_TESTS}: universe query excludes `{clause}`; declare it as an [[exclusion]] in '
                        f'{REACH} with the reason')

    for name, workflow in sorted(workflows.items()):
        on = triggers(workflow)
        if 'pull_request' in on and not landed_events(on, name) and 'workflow_call' not in on \
                and (None, None, None) not in declared_pr and (name, None, None) not in declared_pr:
            problems.append(f'{WORKFLOWS}/{name}: triggers on pull_request but not on schedule or push to main; '
                            f'it never runs on landed code')
    problems += release_cut_problems(workflows)
    return problems


def _walk_workflow(workflows, name, event, inputs, *, tag=False):
    """Yield (workflow, job, step or None) reachable from `(name, event, inputs)`."""
    seen, work = set(), [(name, inputs)]
    while work:
        wf_name, wf_inputs = work.pop()
        key = (wf_name, wf_inputs)
        if key in seen or wf_name not in workflows:
            continue
        seen.add(key)
        context = _context(event, dict(wf_inputs))
        if tag:
            context.update({'github.ref': 'refs/tags/v0.0.0', 'github.ref_name': 'v0.0.0', 'github.ref_type': 'tag'})
        for job_name, job in (workflows[wf_name].get('jobs') or {}).items():
            if not isinstance(job, dict) or not may_run(job.get('if'), context):
                continue
            yield wf_name, job_name, None
            uses = job.get('uses')
            if isinstance(uses, str) and uses.startswith('./.github/workflows/'):
                passed = tuple(sorted(call_inputs(job, context).items(), key=lambda item: item[0]))
                work.append((uses.rsplit('/', 1)[1], passed))
            for step in job.get('steps') or ():
                if isinstance(step, dict) and may_run(step.get('if'), context):
                    yield wf_name, job_name, step


def release_cut_problems(workflows):
    """Fail when a workflow calls both a universal `full-tests --shard` workflow and a sibling
    workflow whose reachable jobs/steps duplicate shards, Tier-M planning, tests or nested calls."""
    problems = []
    for caller_name, caller in sorted(workflows.items()):
        on = triggers(caller)
        events = [e for e in ('push', 'workflow_dispatch', 'schedule') if e in on]
        push = on.get('push') or {}
        tags_only = 'push' in on and 'tags' in push and push.get('branches') is None
        for event in events:
            tag = event == 'push' and tags_only
            context = _context(event, {})
            if tag:
                context.update({'github.ref': 'refs/tags/v0.0.0', 'github.ref_name': 'v0.0.0', 'github.ref_type': 'tag'})
            callees = []
            for job_name, job in (caller.get('jobs') or {}).items():
                if not isinstance(job, dict) or not may_run(job.get('if'), context):
                    continue
                uses = job.get('uses')
                if isinstance(uses, str) and uses.startswith('./.github/workflows/'):
                    passed = tuple(sorted(call_inputs(job, context).items(), key=lambda item: item[0]))
                    callees.append((job_name, uses.rsplit('/', 1)[1], passed))
            summaries = []
            for job_name, callee_name, passed in callees:
                universal, direct_jobs, test_steps, nested = False, set(), [], set()
                for wf_name, j_name, step in _walk_workflow(workflows, callee_name, event, passed, tag=tag):
                    if wf_name == callee_name and step is None:
                        direct_jobs.add(j_name)
                    elif wf_name != callee_name and step is None:
                        nested.add(wf_name)
                    run = step.get('run') if step else None
                    if isinstance(run, str):
                        for targets, whole, is_univ in invocations(run):
                            universal |= is_univ and whole
                            if wf_name == callee_name and (targets or is_univ or 'full-tests' in run):
                                step_label = step.get('name') or step.get('id') or run.splitlines()[0]
                                test_steps.append((j_name, step_label))
                summaries.append((job_name, callee_name, passed, universal, direct_jobs, test_steps, nested))
            full_calls = [s for s in summaries if s[3]]
            if not full_calls:
                continue
            for _, full_wf, _, _, _, _, full_nested in full_calls:
                for _, other_wf, other_inputs, other_univ, other_jobs, other_tests, other_nested in summaries:
                    if other_wf == full_wf or other_univ:
                        continue
                    for dup_job in sorted(other_jobs & {'plan', 'shards'}):
                        problems.append(
                            f'{WORKFLOWS}/{caller_name} ({event}): calls both {full_wf} and {other_wf} '
                            f'({dict(other_inputs)}), so {other_wf} job `{dup_job}` duplicates runner work')
                    for j_name, step_label in other_tests:
                        problems.append(
                            f'{WORKFLOWS}/{caller_name} ({event}): calls both {full_wf} and {other_wf}, so '
                            f'{other_wf} / {j_name} / `{step_label}` duplicates tests already covered by {full_wf}')
                    for dup_nested in sorted(other_nested & full_nested):
                        problems.append(
                            f'{WORKFLOWS}/{caller_name} ({event}): calls both {full_wf} and {other_wf}, '
                            f'and both call {dup_nested}')
    return problems


def _all_steps(workflow):
    for job in (workflow.get('jobs') or {}).values():
        for step in (job or {}).get('steps') or () if isinstance(job, dict) else ():
            if isinstance(step, dict) and isinstance(step.get('run'), str):
                yield step['run']


def _need(entry, keys, table, problems):
    missing = [key for key in keys if not entry.get(key)]
    if missing:
        problems.append(f'{REACH}: [[{table}]] entry {entry} lacks {", ".join(missing)}')


def known_red_entries(data):
    """Return [(label, entry)] from known-reds.toml data, or None when the shape is unrecognised.

    Accepts a table of per-label tables (`[reds."//:x"]` with `ticket`) or an array of tables with
    `label` and `ticket`; other top-level tables (such as `[areas]`) are not entries.
    """
    for value in data.values():
        if isinstance(value, list) and value and all(isinstance(item, dict) and 'label' in item for item in value):
            return [(canonical(item['label']), item) for item in value]
        if isinstance(value, dict) and value and all(isinstance(item, dict) for item in value.values()) \
                and any('ticket' in item for item in value.values()):
            return [(canonical(label), item) for label, item in value.items()]
    return None


LAW_LABEL = re.compile(r'law:(board:infra|[^@\s]+@[0-9]+(/\S+|:infra))')
# A known red's ticket: a Markdown file under the ticket tree, optionally one of its headings.
TICKET = re.compile(r'((?:[A-Za-z0-9_.-]+/)*[A-Za-z0-9_-][A-Za-z0-9_.-]*\.md)(?:#([a-z0-9_-]+))?')


def known_red_problems(data, universe, gates=(), jobs=()):
    """Rot in the known-reds baseline. A label is a universe target, `gate:<step id>` or `job:<job>`
    of a workflow, or a law board label, and names a ticket in the ticket tree. Pure."""
    entries = known_red_entries(data)
    if entries is None:
        return [f'{KNOWN_REDS}: unrecognised shape; expected per-label tables with a ticket']
    problems = []
    for label, entry in entries:
        kind, _, name = label.partition(':')
        if label.startswith('//') and label not in universe:
            problems.append(f'{KNOWN_REDS}: `{label}` is not in the full-tests universe; delete its entry')
        elif kind == 'law':
            if not LAW_LABEL.fullmatch(label):
                problems.append(f'{KNOWN_REDS}: `{label}` is not a law board label; delete its entry')
        elif not label.startswith('//') and not (kind == 'gate' and name in gates or kind == 'job' and name in jobs):
            problems.append(f'{KNOWN_REDS}: `{label}` names no test target, workflow step id or job; delete its entry')
        ticket = entry.get('ticket')
        if not isinstance(ticket, str) or not TICKET.fullmatch(ticket):
            problems.append(f'{KNOWN_REDS}: `{label}` ticket {ticket!r} is not `<path>.md[#<heading>]` '
                            'under the ticket tree')
    return problems


def proof_gates(root):
    """The gates formal-proofs.yml reports: `tla-<cell>` for each proofs/cells.py cell, and `tla-plan`."""
    listed = subprocess.run([sys.executable, str(root / 'proofs/cells.py'), 'plan', '--tier', 'N'], capture_output=True, text=True)
    if listed.returncode:
        return {'tla-plan'}
    return {'tla-plan'} | {f"tla-{cell['cell']}" for cell in json.loads(listed.stdout)}


def load_workflows(root):
    return {path.name: parse_yaml(path.read_text()) for path in sorted((root / WORKFLOWS).glob('*.y*ml'))}


def check(root=ROOT):
    """Run the census against the checkout at `root`; return whether it passed."""
    reach = tomllib.loads((root / REACH).read_text())
    universe, suites, labels = query_universe(root)
    filters = label_filters(root)
    dropped = set(filters)
    default = {target for target in universe if not labels[target] & dropped}
    workflows = load_workflows(root)
    problems = census(universe, workflows, reach, universe_query(root), filters, suites, default)
    reds = root / KNOWN_REDS
    if reds.is_file():
        jobs = {job for workflow in workflows.values() for job in (workflow.get('jobs') or {})}
        gates = {step.get('id') for workflow in workflows.values() for job in (workflow.get('jobs') or {}).values()
                 if isinstance(job, dict) for step in job.get('steps') or () if isinstance(step, dict)}
        gates |= proof_gates(root)
        problems += known_red_problems(tomllib.loads(reds.read_text()), universe, gates, jobs)
    for problem in problems:
        print(f'check_ci_reach: {problem}', file=sys.stderr, flush=True)
    gaps = sum(len(e.get('labels', ())) for e in reach.get('gap', ()))
    if not problems:
        print(f'check_ci_reach: {len(universe)} test targets; {gaps} declared gap label(s)', flush=True)
    return not problems


if __name__ == '__main__':
    sys.exit(0 if check() else 1)
