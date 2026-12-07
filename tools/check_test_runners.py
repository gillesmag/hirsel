#!/usr/bin/env python3
"""Audit test files against generated Buck targets and the other repo runners.

Run tools/buck2/sync.py --if-stale before invoking this directly. The land
formatter already synchronizes Buck before calling check(). Use --execution
with retained Buck event logs to check fresh ignored-body evidence for HEAD.
"""
import argparse
import ast
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path
import re
import subprocess
import sys
import tomllib


ROOT = Path(__file__).resolve().parents[1]
try:
    from tools.lib import hcfg
except ModuleNotFoundError:
    from lib import hcfg
sys.path.insert(0, str(ROOT / 'tools/buck2'))
import event_logs

IGNORED = {'--ignored', '--include-ignored'}
# Directories whose runner selects every @test in them by module, not by name.
DIRECTORY_RUNNERS = {'core/std/tests': 'core/tools/std_tests.py'}
RUST_LITERAL = re.compile(
    r'//[^\n]*|/\*.*?\*/|(?P<raw>b?r(?P<hashes>\#*)".*?"(?P=hashes))'
    r'|b?"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\'', re.S)
RUST_MODULE = re.compile(r'\bmod\s+(\w+)\s*([{;])')
RUST_ATTR = re.compile(r'#\[\s*(?:test\s*\]|cfg_attr\(\s*[^,]+,\s*ignore\b|ignore\b)')
RUST_IGNORE = re.compile(r'#\[\s*(?:ignore\b|cfg_attr\(\s*[^,]+,\s*ignore\b)')
RUST_TEST = re.compile(r'#\[\s*(?:\w+::)*test\s*[\](]')
# Starlark lists of cases, keyed by suite, that a dedicated Buck target runs with --exact.
REQUIREMENT_LISTS = ('OPENAT2_TEST_CASES', 'PERF_TEST_CASES', 'NAMESPACE_TEST_CASES', 'FILE_RING_TEST_CASES',
                     'USER_SCOPE_TEST_CASES', 'POOL_TEST_CASES')
RUST_INCLUDE = re.compile(r'\binclude!\(\s*"([^"\n]+\.rs)"\s*\)')
RUST_PATH = re.compile(r'#\[\s*path\s*=\s*"([^"\n]+)"\s*\]\s*(?:pub(?:\([^)]*\))?\s+)?$')
PYTHON_TEST = re.compile(r'\bdef\s+test_\w+\s*\(')
PYTHON_COMMAND = re.compile(r'(?:^[ \t]*(?:- )?|[;&|]\s*)(?:run:\s+|exec\s+|run_stage\s+"[^"]*"\s+\d+\s+)?python(?:3(?:\.\d+)?)?\s+([\w./${}"\'-]+\.py)', re.M)


def workspace_files(root):
    paths = subprocess.check_output(
        ['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard',
         '--', '*.py', '*.rs', '*.hirsel', '*hirsel.hcfg', '*test.hcfg', '*Cargo.toml', '*BUCK'], cwd=root)
    return {root / name for name in map(Path, paths.decode().split('\0')[:-1])
            if (root / name).is_file()}


def buck_rules(path):
    for node in ast.parse(path.read_text(), filename=str(path)).body:
        if isinstance(node, ast.Expr) and isinstance(node.value, ast.Call) and isinstance(node.value.func, ast.Name):
            yield node.value.func.id, {item.arg: item.value for item in node.value.keywords}


def literal(attrs, name, default=None):
    return ast.literal_eval(attrs[name]) if name in attrs else default


def blank(text):
    """Spaces for every character but newlines, which keep line numbers."""
    return ' ' * len(text) if '\n' not in text else re.sub(r'[^\n]', ' ', text)


def blank_rust(text):
    return RUST_LITERAL.sub(lambda match: blank(match[0]), text)


DELIMITERS = {pair: re.compile('[' + re.escape(pair) + ']') for pair in ('{}', '()', '[]')}


def closing(text, start, delimiters='{}'):
    depth = 1
    for match in DELIMITERS[delimiters].finditer(text, start):
        depth += 1 if match[0] == delimiters[0] else -1
        if depth == 0:
            return match.start()
    raise ValueError('unclosed Rust delimiter')


@dataclass(frozen=True)
class RustModule:
    path: Path
    name: tuple
    directory: Path


def rust_inventory(entry, read):
    """Walk external and inline modules and literal include! in libtest's namespace."""
    visited = set()
    modules = defaultdict(set)
    ignored = set()
    tests = set()

    def visit(module):
        if module in visited:
            return
        visited.add(module)
        text, syntax = read(module.path)
        scan(module, text, syntax, 0, len(text))

    def scan(module, text, syntax, start, end):
        modules[module.path].add(module.name)
        cursor = start
        # The next module item from `cursor`, searched again only once the cursor passes it.
        item = RUST_MODULE.search(syntax, cursor, end)
        while cursor < end:
            if item is not None and item.start() < cursor:
                item = RUST_MODULE.search(syntax, cursor, end)
            brace = syntax.find('{', cursor, end)
            if brace >= 0 and (item is None or brace < item.start()):
                cursor = closing(syntax, brace + 1) + 1
                continue
            if item is None:
                break
            name, body = item.groups()
            child = module.name + (name,)
            if body == '{':
                stop = closing(syntax, item.end())
                scan(RustModule(module.path, child, module.directory / name), text, syntax, item.end(), stop)
                cursor = stop + 1
            else:
                if path := RUST_PATH.search(text, start, item.start()):
                    candidate = (module.directory / path[1]).resolve()
                    if not candidate.is_file():
                        candidate = (module.path.parent / path[1]).resolve()
                    candidates = [candidate]
                else:
                    candidates = [module.directory / f'{name}.rs', module.directory / name / 'mod.rs']
                for path in candidates:
                    if path.is_file():
                        directory = path.parent if path.name == 'mod.rs' else path.with_suffix('')
                        visit(RustModule(path, child, directory))
                        break
                cursor = item.end()
            items(module, text, syntax, start, item.start())
            start = cursor
        items(module, text, syntax, start, end)

    def items(module, text, syntax, start, end):
        for match in RUST_INCLUDE.finditer(text, start, end):
            if syntax[match.start():].startswith('include!'):
                path = (module.path.parent / match[1]).resolve()
                if path.is_file():
                    visit(RustModule(path, module.name, module.directory))
        for name, body in ignored_declarations(syntax[start:end]):
            ignored.add((module.path, '::'.join((*module.name, name)), start + body))
        for name, _ in declarations(syntax[start:end], RUST_TEST):
            tests.add('::'.join((*module.name, name)))

    visit(RustModule(entry, (), entry.parent))
    return modules, ignored, tests


def ignored_declarations(syntax):
    return declarations(syntax, RUST_IGNORE)


def declarations(syntax, attributes):
    """Resolve the repo's fn-name macro templates to their invocation names."""
    for attribute in attributes.finditer(syntax):
        function = re.search(r'\bfn\s+(\$?\w+)[^{]*\{', syntax[attribute.end():])
        if not function:
            raise ValueError('Rust test attribute has no function')
        name = function[1]
        body = attribute.end() + function.end()
        if not name.startswith('$'):
            yield name, body
            continue
        definition = list(re.finditer(r'macro_rules!\s+(\w+)\s*\{\s*\((.*?)\)\s*=>',
                                      syntax[:attribute.start()], re.S))[-1]
        macro, matcher = definition.groups()
        index = re.findall(r'\$(\w+):\w+', matcher).index(name[1:])
        for invocation in re.finditer(r'\b' + re.escape(macro) + r'!\s*([(\[{])', syntax):
            opening = invocation[1]
            stop = closing(syntax, invocation.end(), opening + {'(': ')', '[': ']', '{': '}'}[opening])
            arguments = syntax[invocation.end():stop]
            groups = re.findall(r'\(([^()]*)\)', arguments) if matcher.lstrip().startswith('$((') else [arguments]
            for group in groups:
                fields = [field.strip() for field in group.split(',')]
                if len(fields) > index and re.fullmatch(r'\w+', fields[index]):
                    yield fields[index], body


def selected(args, name):
    if not IGNORED.intersection(args):
        return False
    filters = []
    skips = []
    exact = '--exact' in args
    args = iter(args)
    for arg in args:
        if arg == '--skip':
            skips.append(next(args))
        elif arg.startswith('--skip='):
            skips.append(arg.split('=', 1)[1])
        elif not arg.startswith('-'):
            filters.append(arg)
    matches = (lambda term: term == name) if exact else (lambda term: term in name)
    return (not filters or any(map(matches, filters))) and not any(map(matches, skips))


def ignored_buck_runners(root, rules):
    runners = defaultdict(list)
    buck2 = root / 'tools/buck2'
    if not buck2.is_dir():
        return runners
    macros = {
        node.name: node
        for path in sorted(buck2.glob('*.bzl'))
        for node in ast.parse(path.read_text()).body
        if isinstance(node, ast.FunctionDef)
    }
    for rule, attrs in rules:
        if rule == 'hirsel_core_driver_native_test' and passes_ignored(macros[rule]):
            if delegated := literal(attrs, 'delegated_cgroup', []):
                args = [*delegated, '--ignored', '--exact']
            else:
                args = [literal(attrs, 'case_filter', 'native::tests::'), '--ignored']
            for excluded in literal(attrs, 'exclude', []):
                args.extend(['--skip', excluded])
            owner = literal(attrs, 'owner', 'hirsel-core-driver')
            runners[literal(attrs, 'harness', f'{owner}-unittest')].append((literal(attrs, 'name'), args))
        if rule == 'hirsel_core_llvm_native_test':
            runners[literal(attrs, 'binary', 'hirsel-llvm-unittest')].append(
                (literal(attrs, 'name'), literal(attrs, 'selection') or []))
        if rule == 'hirsel_driver_archive_test':
            harness = literal(attrs, 'harness')
            args = literal(attrs, 'selection')
            if installed := literal(attrs, 'installed_case'):
                args = [*args, '--exact', installed]
            name = literal(attrs, 'name')
            if companion := literal(attrs, 'driver_companion'):
                runners[harness].append((f'{name}-embed', args))
                runners['hirsel-core-driver-unittest'].append(
                    (f'{name}-driver', ['--include-ignored', '--exact', companion]))
            else:
                runners[harness].append((name, args))
    return runners


def passes_ignored(node):
    return any(isinstance(arg, ast.Constant) and isinstance(arg.value, str) and arg.value in IGNORED
               for call in ast.walk(node)
               if isinstance(call, ast.Call) and isinstance(call.func, ast.Name) and call.func.id == '_rust_test'
               for keyword in call.keywords if keyword.arg == 'args'
               for arg in ast.walk(keyword.value))


def buck_script_path(root, attrs):
    # A script in a subpackage is its export_file label, `//<package>:<path>`.
    return root / literal(attrs, 'script').removeprefix('//').replace(':', '/', 1)


def python_runners(root, rules):
    runners = {buck_script_path(root, attrs) for rule, attrs in rules if rule == 'hirsel_script_test'}
    scripts = [*(root / 'tools').glob('nightly-*.sh'), *(root / '.github/workflows').glob('*.y*ml')]
    for script in scripts:
        for match in PYTHON_COMMAND.finditer(script.read_text()):
            command = match[1].strip('"\'')
            for prefix in ('$tools/', '${tools}/', '$checkout/', '${checkout}/'):
                if command.startswith(prefix):
                    command = ('tools/' if 'tools' in prefix else '') + command[len(prefix):]
                    break
            runners.add((root / command).resolve())
    # The dispatcher registers Python harness calls directly, without a shell stage.
    entry_points = {
        'tools/perf_board/check_jobs.py': root,
        'tools/perf_board/remaining_jobs.py': root,
        'bench/awfy/weekly_jobs.py': root / 'bench',
    }
    for name, prefix in entry_points.items():
        producer = root / name
        if not producer.is_file():
            continue
        for node in ast.walk(ast.parse(producer.read_text())):
            if not (isinstance(node, ast.Call) and isinstance(node.func, ast.Name)
                    and node.func.id == 'python' and node.args):
                continue
            script = node.args[0]
            if isinstance(script, ast.Constant) and isinstance(script.value, str):
                runners.add((prefix / script.value).resolve())
    return runners


def python_tests(path):
    text = path.read_text(errors='replace')
    if not PYTHON_TEST.search(text):
        return False
    tree = ast.parse(text, filename=str(path))
    for node in ast.walk(tree):
        if isinstance(node, ast.ClassDef) and any(test_function(item) for item in node.body):
            return True
    for node in tree.body:
        if not test_function(node):
            continue
        if path.name.startswith('test_') or path.parent.name == 'tests':
            return True
        # Production functions such as event_logs.test_history return a value.
        if not (node.args.args or node.args.posonlyargs or node.args.kwonlyargs) and not any(
                isinstance(item, ast.Return) and item.value is not None for item in ast.walk(node)):
            return True
    return False


def test_function(node):
    return isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name.startswith('test_')


def hirsel_problems(root, files):
    registered = set()
    staged = {}
    for manifest in files:
        if manifest.name == 'hirsel.hcfg':
            registered.update(hirsel_test_sources(manifest, root))
        elif manifest.name == 'test.hcfg' and manifest.parent.name == 'vectors':
            # The codec scripts stage these fragments into the package manifest.
            script = manifest.parent.parent / 'test-vectors.sh'
            staged.update((path, script) for path in hirsel_test_sources(manifest, root))
    for path in files:
        if path.suffix != '.hirsel' or path in registered or path.is_relative_to(root / 'core/front/cases'):
            continue
        source = path.read_text(errors='replace')
        if not re.search(r'^[ \t]*@test\b', source, re.M):
            continue
        directory = DIRECTORY_RUNNERS.get(str(path.parent.relative_to(root)))
        if directory and (root / directory).is_file():
            continue
        marker = re.search(r'^//\s*test-runner:\s*(\S+)', source, re.M)
        runner = (root / marker[1]).resolve() if marker else staged.get(path)
        if runner and runner.is_relative_to(root) and runner.is_file():
            names = re.findall(r'^[ \t]*@test\s+fn\s+(\w+)', source, re.M)
            command = '\n'.join(line for line in runner.read_text().splitlines() if not line.lstrip().startswith('#'))
            if names and re.search(r'\btest\s+', command) and all(f'/{name}' in command for name in names):
                continue
        yield f'{path.relative_to(root)} (@test outside [tests.sources])'


def hirsel_test_sources(manifest, root):
    data = hcfg.projected(manifest, projections=hcfg.projection_path(root))
    value = data['value']
    if data['root'] == 'pkg_v1.VectorTests':
        tests = value['tests']
    else:
        if data['root'] == 'pkg_v1.Workspace':
            value = hcfg.option(value['root_package'])
        elif data['root'] != 'pkg_v1.Package':
            raise ValueError(f'{manifest}: expected a package or workspace')
        tests = hcfg.option(value['tests']) if value else None
    return {(manifest.parent / name).resolve() for name, _ in (tests or {}).get('sources', [])}


def standalone_rust_roots(root, files):
    """The nested benchmark, corpus and grammar workspaces have their own Cargo runners."""
    for manifest in sorted(files):
        directory = manifest.parent
        if manifest.name != 'Cargo.toml' or not any(directory.is_relative_to(root / name)
                                                  for name in ('bench/wire', 'core/twins', 'editors/tree-sitter-hirsel')):
            continue
        config = tomllib.loads(manifest.read_text())
        for kind, default in [('lib', 'src/lib.rs'), ('bin', 'src/main.rs')]:
            targets = config.get(kind, [{}])
            for target in [targets] if isinstance(targets, dict) else targets:
                if target.get('test', True) and (path := directory / target.get('path', default)).is_file():
                    yield path
        yield from directory.glob('tests/*.rs')


def script_fixture_selectors(path):
    if path.suffix != '.py' or not path.is_file():
        return []
    text = path.read_text()
    if not any(flag in text for flag in IGNORED):
        return []
    calls = (node for node in ast.walk(ast.parse(text, filename=str(path))) if isinstance(node, ast.Call))
    selectors = []
    for call in calls:
        for arg in call.args:
            if not isinstance(arg, (ast.List, ast.Tuple)) or not arg.elts:
                continue
            words = [item.value if isinstance(item, ast.Constant) and isinstance(item.value, str) else None
                     for item in arg.elts]
            if words[0] is None:  # Executable in a subprocess argument vector.
                words = words[1:]
            if None not in words and IGNORED.intersection(words):
                selectors.append(words)
    return selectors


def rust_problems(root, files, rules, registrations=None):
    cache = {}

    def read(path):
        if path not in cache:
            text = path.read_text(errors='replace')
            cache[path] = text, blank_rust(text)
        return cache[path]

    runners = ignored_buck_runners(root, rules)
    reached = set()
    ignored = set()
    covered = set()
    entries = [(literal(attrs, 'name'), root / literal(attrs, 'crate_root'))
               for rule, attrs in rules if rule == 'hirsel_test']
    entries.extend((None, path) for path in standalone_rust_roots(root, files))
    fixtures = defaultdict(list)
    for rule, attrs in rules:
        if rule == 'hirsel_script_test':
            for label in (literal(attrs, 'files_env', {}) or {}).values():
                if label.endswith('-harness'):
                    harness = label.removeprefix('//:').removesuffix('-harness')
                    args = script_fixture_selectors(buck_script_path(root, attrs))
                    fixtures[harness].extend((literal(attrs, 'name'), selection) for selection in args)
    inventories = {}
    for harness, entry in entries:
        if not entry.is_file():
            continue
        paths, cases, tests = rust_inventory(entry, read)
        if harness is not None:
            inventories[harness] = tests
        reached.update(paths)
        child_runners = {p: read(p)[0] for p in paths if any(flag in read(p)[0] for flag in IGNORED)}
        for path, name, body in cases:
            case = path, name
            ignored.add(case)
            owners = {target for target, args in [*fixtures[harness], *runners[harness]] if selected(args, name)}
            if not owners:
                quote = '"' + name + '"'
                _, syntax = read(path)
                end = closing(syntax, body)
                if not any(spawns(source[:body] + source[end:] if candidate == path else source, quote)
                           for candidate, source in child_runners.items()):
                    continue
            covered.add(case)
            if registrations is not None:
                # A child can return early when run outside its parent setup.
                # A direct harness pass cannot attest to the registered spawn.
                registrations[case].update(owners)
    for path, name in sorted(ignored - covered):
        yield f'{path.relative_to(root)}::{name} (ignored, no runner passes --ignored)'
    for path in sorted(files - reached):
        if path.suffix == '.rs' and RUST_ATTR.search(read(path)[1]):
            yield f'{path.relative_to(root)} (#[test] file no harness compiles)'
    yield from requirement_problems(root, rules, inventories)


def requirement_problems(root, rules, inventories):
    """A requirement case runs as `--exact <case>`, so a case naming no test body runs nothing."""
    path = root / 'tools/buck2/test_requirements.bzl'
    if not path.is_file():
        return
    namespace = {}
    exec(compile(path.read_text(), str(path), 'exec'), namespace)
    suites = dict(inventories)
    for rule, attrs in rules:
        if rule == 'hirsel_core_driver_native_test':
            harness = literal(attrs, 'harness', f"{literal(attrs, 'owner', 'hirsel-core-driver')}-unittest")
            suites[literal(attrs, 'name')] = inventories.get(harness)
    for requirement in REQUIREMENT_LISTS:
        for suite, cases in sorted(namespace.get(requirement, {}).items()):
            tests = suites.get(suite)
            if tests is None:
                yield f'{path.relative_to(root)}: {requirement} names suite {suite}, which no Buck rule defines'
                continue
            for case in cases:
                if case not in tests:
                    yield f'{path.relative_to(root)}: {requirement}[{suite!r}] case {case} names no test body'
    # Ordinary shards exclude a gate case, so only its gate script runs it.
    scripts = {literal(attrs, 'name'): buck_script_path(root, attrs)
               for rule, attrs in rules if rule == 'hirsel_script_test'}
    for suite, cases in sorted(namespace.get('GATE_TEST_CASES', {}).items()):
        tests = suites.get(suite)
        for case, gate in sorted(cases.items()):
            if tests is None or case not in tests:
                yield f'{path.relative_to(root)}: GATE_TEST_CASES[{suite!r}] case {case} names no test body'
            elif gate not in scripts or f'"{case}"' not in scripts[gate].read_text():
                yield f'{path.relative_to(root)}: GATE_TEST_CASES[{suite!r}] case {case} is not run by //:{gate}'


def spawns(source, quoted_name):
    literals = {match[0] for match in RUST_LITERAL.finditer(source) if match[0].startswith('"')}
    return (quoted_name in literals and any(f'"{flag}"' in literals for flag in IGNORED)
            and re.search(r'\b(?:Command::new|hirsel_test_platform::process::command)\s*\(', blank_rust(source)))


def problems(root, registrations=None):
    files = workspace_files(root)
    if not (root / 'BUCK').is_file():
        return ['BUCK is missing. Run python3 tools/buck2/sync.py --if-stale.']
    rules = list(buck_rules(root / 'BUCK'))
    for path in sorted(files):
        if path.name == 'BUCK' and path != root / 'BUCK':
            rules.extend(buck_rules(path))
    runners = python_runners(root, rules)
    findings = [f'{path.relative_to(root)} (Python tests without a runner)'
                for path in sorted(files - runners) if path.suffix == '.py' and python_tests(path)]
    findings.extend(rust_problems(root, files, rules, registrations))
    findings.extend(hirsel_problems(root, files))
    return sorted(findings)


def check(root):
    try:
        missing = problems(root)
    except hcfg.ProjectionUnavailable as error:
        print(f'runner-completeness: {error}', file=sys.stderr)
        return False
    for problem in missing:
        print(f'runner-completeness: {problem}')
    return not missing


BODY_RESULT = re.compile(r'^test (\S+)(?: - should panic)? \.\.\. (ok|FAILED|ignored|skipped|refused)\b')
SUITE_RESULT = re.compile(r'^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed;')
UNEXECUTED = {
    event_logs.SKIP: 'skipped',
    event_logs.OMITTED: 'omitted',
    event_logs.FATAL: 'fatal',
    event_logs.TIMED_OUT: 'timed out',
    event_logs.INFRA_FAILURE: 'infrastructure failure',
}


def result_bodies(details):
    """Match completed libtest bodies, retaining the non-execution verdicts."""
    bodies = defaultdict(set)
    passed, failed = 0, 0
    for line in details.splitlines():
        if match := BODY_RESULT.match(line):
            bodies[match[1]].add(match[2])
            passed += match[2] == 'ok'
            failed += match[2] == 'FAILED'
        elif match := SUITE_RESULT.match(line):
            passed -= int(match[1])
            failed -= int(match[2])
    if passed or failed:
        # A partial transcript, a zero-body summary, or a duplicate body line
        # cannot certify the purported result.
        return {}
    return bodies


def target_owner(target):
    return re.sub(r'(?:-cpus-\d+)?-shard-\d+$|-(?:openat2|perf|namespace|file-ring|user-scope)\.[\w.]+$',
                  '', target.removeprefix('root//:').removeprefix('//:'))


def execution_problems(root, registrations, sha, logs, *, target=None, case=None):
    if target:
        target = target.removeprefix('root//:').removeprefix('//:')
    selected_cases = {key: owners for key, owners in registrations.items()
                      if (not case or case == key[1]) and (not target or target_owner(target) in owners)}
    if not selected_cases:
        return ['the selection has no registered ignored bodies']
    findings = []
    observed = defaultdict(set)
    for log in logs:
        invocation = {}
        try:
            records = event_logs.test_results(log, all_results=True, invocation=invocation,
                                              history=event_logs.NoTestHistory())
        except (OSError, ValueError, subprocess.CalledProcessError) as error:
            findings.append(f'{log} (could not read execution evidence: {error})')
            continue
        actual_sha = invocation.get('git_revision')
        if actual_sha != sha or invocation.get('has_local_changes') is not False or invocation.get('command_error'):
            findings.append(f'{log} (expected clean execution at {sha}, got {actual_sha or "unknown SHA"})')
            continue
        for label, record in records:
            name = label.removeprefix('root//:').removeprefix('//:')
            if target and name != target and target_owner(name) != target:
                continue
            owner = target_owner(name)
            status = record.get('status')
            if status in UNEXECUTED:
                observed[owner, None].add(UNEXECUTED[status])
                continue
            provenance = record.get('provenance', {})
            if status not in (event_logs.PASS, event_logs.FAIL) or provenance.get('execution') != 'fresh':
                continue
            if status == event_logs.PASS and not provenance.get('command_succeeded'):
                continue
            for body, outcomes in result_bodies(record['details']).items():
                observed[owner, body].update(outcomes)
    for (path, name), owners in sorted(selected_cases.items()):
        outcomes = set().union(*(observed[owner, name] for owner in owners))
        if not outcomes:
            outcomes = set().union(*(observed[owner, None] for owner in owners))
        if 'FAILED' in outcomes or 'ok' not in outcomes:
            if outcomes:
                result = ', '.join(sorted(outcomes))
            elif owners:
                result = 'no executed result'
            else:
                result = 'no executed child receipt from the registered parent'
            findings.append(f'{path.relative_to(root)}::{name} ({result} at {sha})')
    return findings


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--execution', action='append', type=Path, help='retained Buck event log')
    parser.add_argument('--target', help='audit one owning Buck test target or test family')
    parser.add_argument('--case', help='audit one exact ignored libtest name')
    args = parser.parse_args()
    if not args.execution:
        if args.target or args.case:
            parser.error('--target and --case require --execution')
        return 0 if check(ROOT) else 1

    def git(*args):
        return subprocess.check_output(['git', *args], cwd=ROOT, text=True).strip()

    if git('status', '--porcelain'):
        parser.error('execution audit requires a clean checkout')
    sha = git('rev-parse', 'HEAD')
    registrations = defaultdict(set)
    try:
        findings = problems(ROOT, registrations)
        findings.extend(execution_problems(ROOT, registrations, sha, args.execution,
                                           target=args.target, case=args.case))
        if git('rev-parse', 'HEAD') != sha or git('status', '--porcelain'):
            findings.append('checkout changed during the execution audit')
    except (OSError, ValueError, hcfg.ProjectionUnavailable, subprocess.CalledProcessError) as error:
        findings = [str(error)]
    for problem in findings:
        print(f'runner-completeness: {problem}')
    if not findings:
        print(f'runner-completeness: verified registered ignored bodies at {sha}')
    return 1 if findings else 0


if __name__ == '__main__':
    sys.exit(main())
