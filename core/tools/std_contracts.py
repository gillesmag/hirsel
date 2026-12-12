"""Discover source-level contracts and their entry fixtures."""

import dataclasses
import json
from pathlib import Path
import re


@dataclasses.dataclass(frozen=True)
class NativeOnly:
    kind: str
    reason: str

    @property
    def probe(self):
        return self.kind == 'budget' or self.kind.startswith('until ')


@dataclasses.dataclass(frozen=True)
class Contract:
    file: Path
    line: int
    call: str
    expected: str
    waits: bool
    stdout: bytes = b""
    stderr: bytes = b""
    first_write: int | None = None
    test_of: str | None = None
    host_op: int = 0
    package: str = "std"
    evaluator_only: str | None = None
    # `// engine-fact: <fact>` before the law: an engine states <fact> to its code
    # generator on the strength of this law, so the native suites run it on each engine.
    engine_fact: str | None = None
    # `// schedule: seeds N [max_events M]` before the law: the native run repeats the
    # law under N seeded schedules (core/tools/std_schedule.c).
    schedule: tuple[int, int | None] | None = None
    root_limit: int = 64 << 20
    evaluator_instructions: int = 1_000_000_000
    # File-level `// test-env: NAME=VALUE`: each native law of the file runs once
    # more with NAME=VALUE set, e.g. to select a portable runtime path.
    run_env: tuple[tuple[str, str], ...] = ()
    # Exact child environment, also the grant names for laws that take Env.
    env_fixture: tuple[tuple[str, bytes | None], ...] = ()
    native_only: NativeOnly | None = None
    net_grants: str | None = None
    argv: tuple[str, ...] | None = None
    arc_releases_after_capacity: str | None = None

    reviewed_id: str | None = None
    reviewed_source: str = ""

    @property
    def requires_compiler_worker(self):
        return '(compiler)' in self.call

    @property
    def name(self):
        prefix = self.package + '.' if self.package != 'std' else ''
        name, _, inputs = self.call.partition('(')
        # Table rows can pass a literal selector after their entry parameters.
        selector = re.search(r', (\d+)\)$', inputs) if self.argv is not None else None
        suffix = ':' + selector[1] if selector else ''
        return f'{prefix}{self.file.stem}:{name}{suffix}' + (':' + self.reviewed_id if self.reviewed_id is not None else '')


def masked_source(source):
    return re.sub(r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'',
                    lambda m: ' ' * len(m[0]), source, flags=re.S)


def declared_names(source):
    # Inspect only named module-level declarations, not callable parameter types.
    masked = masked_source(source)
    depth = 0
    names = []
    tokens = list(re.finditer(r'[A-Za-z_]\w*|[{}]', masked))
    for i, token in enumerate(tokens):
        text = token[0]
        if text == '{':
            depth += 1
        elif text == '}':
            depth -= 1
        elif depth == 0 and text in ('fn', 'type', 'const') and i + 1 < len(tokens) and re.match(r'\s+[A-Za-z_]', masked[token.end():]):
            names.append((text, tokens[i + 1][0]))
    return names


def test_module(root, file, source):
    first = source.splitlines()[0] if source.splitlines() else ''
    if not first.startswith('// test-of:'):
        return None
    match = re.fullmatch(r'// test-of: (core|std)\.([a-z][a-z0-9_]*)', first)
    if not match:
        raise ValueError(f'{file}: invalid first-line test-of marker')
    package, module = match.groups()
    if file.parent != root / 'core' / package / 'tests':
        raise ValueError(f'{file}: test-of must name its own library package')
    directory = root / 'core' / package
    if package == 'std':
        from contract_exec import library_sources
        files = [Path(source['file']) for source in library_sources(directory, False)
                 if source['modules'] == [module]]
    else:
        library = directory / (module + '.hirsel')
        files = [library] if library.is_file() else []
    if not files:
        raise ValueError(f'{file}: test-of module does not exist')
    if not re.search(r'^// test-reason: \S.+', source, re.M):
        raise ValueError(f'{file}: marked test needs // test-reason: why public API cannot express it')
    names = declared_names(source)
    if any(kind != 'fn' for kind, _ in names) or re.search(r'^\s*pub\b', source, re.M):
        raise ValueError(f'{file}: marked test may add only private test/helper functions')
    masked = masked_source(source)
    functions = list(re.finditer(r'\bfn\s+[A-Za-z_]\w*', masked))
    if any('{' not in masked[f.end():functions[i+1].start() if i+1 < len(functions) else len(masked)]
           for i, f in enumerate(functions)):
        raise ValueError(f'{file}: marked helper functions must have bodies')
    original = {name for path in files for _, name in declared_names(path.read_text())}
    additions = [name for _, name in names]
    if len(additions) != len(set(additions)) or original.intersection(additions):
        raise ValueError(f'{file}: test-of declaration name collision')
    if 'native_contract' in original or 'native_contract' in additions:
        raise ValueError(f'{file}: reserved adapter name collision')
    return module


def matches_filter(root, case, selector):
    return (case.name.startswith(selector)
            or case.package == 'std' and ('std.' + case.name).startswith(selector)
            or str(case.file.relative_to(root)).startswith(selector))


def env_fixture(file, source):
    # // test-env-fixture: {"MISSING": null, "TEXT": "value", "RAW": [255]}
    fixtures = re.findall(r'^// test-env-fixture: (.+)$', source, re.M)
    if not fixtures:
        return ()
    if len(fixtures) != 1:
        raise ValueError(f'{file}: expected one Env fixture')
    entries = json.loads(fixtures[0])
    if not isinstance(entries, dict) or not entries:
        raise ValueError(f'{file}: Env fixture must name at least one key')
    result = []
    for name, value in entries.items():
        if not re.fullmatch(r'[A-Z0-9_]+', name):
            raise ValueError(f'{file}: invalid Env fixture key {name!r}')
        if isinstance(value, str):
            value = value.encode()
        elif isinstance(value, list):
            value = bytes(value)
        elif value is not None:
            raise ValueError(f'{file}: invalid Env fixture value for {name}')
        if value is not None and b'\0' in value:
            raise ValueError(f'{file}: NUL in Env fixture value for {name}')
        result.append((name, value))
    return tuple(result)


def discover(root, filters):
    contracts = []
    files = [p for package in ['core', 'std'] for p in (root / 'core' / package / 'tests').glob('*.hirsel')]
    files += list((root / 'core/programs/runner/tests').glob('*.hirsel'))
    for file in sorted(files):
        source = file.read_text()
        test_of = test_module(root, file, source)
        backend = re.findall(r'^// test-backend: (.+)$', source, re.M)
        if backend and backend != ['evaluator']:
            raise ValueError(f'{file}: only // test-backend: evaluator is supported')
        reason = re.search(r'^// test-reason: (\S.+)$', source, re.M)
        if backend and not reason:
            raise ValueError(f'{file}: evaluator-only law needs // test-reason:')
        evaluator_only = reason[1] if backend else None
        run_env = tuple(tuple(pair) for pair in re.findall(r'^// test-env: ([A-Z0-9_]+)=(\S+)$', source, re.M))
        fixture = env_fixture(file, source)
        stdout = stderr = b""
        first_write, host_op = None, 0
        engine_fact = None
        schedule = None
        root_limit = 64 << 20
        evaluator_instructions = 1_000_000_000
        native_only = None
        net_grants = []
        argv = None
        arc_releases_after_capacity = None
        for line, text in enumerate(source.splitlines(), 1):
            if text.startswith("// test-argv: "):
                argv = json.loads(text.removeprefix("// test-argv: "))
                if not isinstance(argv, list) or any(not isinstance(a, str) or '\0' in a for a in argv):
                    raise ValueError(f'{file}:{line}: argv must be a list of strings without NUL')
            if text.startswith("// test-limit: "):
                root_limit = int(text.removeprefix("// test-limit: "))
                if not 0 < root_limit < 1 << 64:
                    raise ValueError(f'{file}:{line}: test limit is outside u64')
            if text.startswith("// test-instructions: "):
                evaluator_instructions = int(text.removeprefix("// test-instructions: "))
                if not 0 < evaluator_instructions < 1 << 64:
                    raise ValueError(f'{file}:{line}: evaluator instruction limit is outside u64')
            if text.startswith("// test-native-only:"):
                marker = re.fullmatch(r'// test-native-only: (host-capability|budget|timing|until [\w-]+): (\S.*)',
                                      text)
                if not marker or native_only or evaluator_only:
                    raise ValueError(f'{file}:{line}: expected one classed native-only reason on a native law')
                native_only = NativeOnly(*marker.groups())
            if text.startswith("// test-net:"):
                rule = text.removeprefix("// test-net:").strip()
                if not rule:
                    raise ValueError(f'{file}:{line}: test-net requires a Net grant rule')
                net_grants.append(rule)
            if text.startswith("// schedule: "):
                words = text.removeprefix("// schedule: ").split()
                if len(words) not in (2, 4) or words[0] != 'seeds' or words[2:3] not in ([], ['max_events']):
                    raise ValueError(f'{file}:{line}: unreadable schedule line')
                schedule = (int(words[1]), int(words[3]) if len(words) == 4 else None)
            if text.startswith("// engine-fact: "):
                engine_fact = text.removeprefix("// engine-fact: ").strip()
            if text.startswith("// expect: stdout "):
                stdout = json.loads(text.removeprefix("// expect: stdout ")).encode()
            if text.startswith("// expect: stderr "):
                stderr = json.loads(text.removeprefix("// expect: stderr ")).encode()
            if text.startswith("// expect: arc releases after capacity "):
                arc_releases_after_capacity = text.removeprefix("// expect: arc releases after capacity ")
                if not re.fullmatch(r'[01]+', arc_releases_after_capacity):
                    raise ValueError(f'{file}:{line}: expected a prefix of Arc release outcomes (0 or 1)')
            if text.startswith("// host: first_write "):
                words = text.removeprefix("// host: first_write ").split()
                first_write = int(words[0])
                host_op = 2 if words[1:] == ["file"] else 0
            if text == "// host: remove_tree_prefix a":
                first_write, host_op = 0, 9
            if text == "// host: replace_faults":
                first_write, host_op = 0, 119
            if text == "// host: glob_list_paths":
                first_write, host_op = 0, 44
            match = re.fullmatch(r'\s*// expect: (reference )?run (.*?) = (.*?)\s*', text)
            if not match:
                if text.strip().startswith(('// expect: run ', '// expect: reference run ')):
                    raise ValueError(f'{file}:{line}: unreadable run oracle')
                continue
            reference, call, expected = match.groups()
            reference_reason = evaluator_only or ('Reference count under MEM-30' if reference else None)
            takes_args = re.search(r'\(args(?:,|\))', call) is not None
            if argv is not None and not takes_args:
                raise ValueError(f'{file}:{line}: test-argv requires an Args entry')
            if ('(env)' in call or '(args, env' in call) and not fixture:
                raise ValueError(f'{file}:{line}: Env law needs a fixture')
            if expected.startswith('fault ') and not reference_reason:
                raise ValueError(f'{file}:{line}: fault oracle requires a reference-only run')
            if net_grants and '(network)' not in call:
                raise ValueError(f'{file}:{line}: test-net requires a network entry')
            if expected.startswith('fault '):
                if not isinstance(json.loads(expected.removeprefix('fault ')), str):
                    raise ValueError(f'{file}:{line}: fault oracle must be an exact JSON string')
            if reference_reason and (native_only or not call.endswith('()') or first_write is not None or schedule):
                raise ValueError(f'{file}:{line}: evaluator-only laws take no host arguments')
            name = call.split('(')[0]
            header = re.search(r'\bfn\s+' + re.escape(name) + r'\s*\([^)]*\)([^\{]*)\{', source)
            if header is None:
                raise ValueError(f'{file}:{line}: no function for {call}')
            package = 'runner' if file.parent == root / 'core/programs/runner/tests' else file.relative_to(root).parts[1]
            case = Contract(file, line, call, expected, bool(re.search(r'\bwaits\b', header[1])), stdout, stderr, first_write, test_of, host_op, package, reference_reason, engine_fact, schedule, root_limit, evaluator_instructions, run_env, fixture,
                            native_only=native_only, net_grants=';'.join(net_grants) or None,
                            argv=tuple(argv or ()) if takes_args else None,
                            arc_releases_after_capacity=arc_releases_after_capacity)
            argv = None
            arc_releases_after_capacity = None
            schedule = None
            root_limit = 64 << 20
            evaluator_instructions = 1_000_000_000
            native_only = None
            net_grants = []
            stdout = stderr = b""
            first_write = None
            host_op = 0
            engine_fact = None
            if not filters or any(matches_filter(root, case, selector) for selector in filters):
                contracts.append(case)
    if not contracts:
        raise ValueError(f'no expect: run tests match {filters!r}')
    return contracts


def host_parameter(case):
    if case.argv is not None:
        return 'native_args:Args' + (',native_env:Env' if '(args, env' in case.call else ''), ''
    for pattern, parameters in (
        ('(https)', 'native_net:Net,native_clock:Clock,token:Secret,native_out:Stdout,native_err:Stderr'),
        ('(network)', 'native_net:Net,native_clock:Clock,native_tasks:Tasks'),
        ('(unix, dir, tasks)', 'native_net:Net,native_dir:Dir,native_tasks:Tasks'),
        ('(exec, tasks)', 'native_tasks:Tasks,native_exec:Exec'),
        ('(granted, tasks)', 'native_tasks:Tasks,native_granted:Secret'),
        ('(dir, tasks)', 'native_dir:Dir,native_tasks:Tasks'),
        ('(out, tasks)', 'native_tasks:Tasks,native_out:Stdout'),
        ('(clock, tasks)', 'native_clock:Clock,native_tasks:Tasks'),
    ):
        if pattern in case.call:
            return parameters, ''
    for argument, kind in [('dir', 'Dir'), ('out', 'Stdout'), ('err', 'Stderr'), ('clock', 'Clock'), ('random', 'Random'), ('tasks', 'Tasks'), ('env', 'Env'), ('compiler', 'Compiler')]:
        if '(' + argument + ')' in case.call:
            name = 'native_' + argument
            return name + ':' + kind, name
    return '', ''


# The bodies whose arms decide on the bucket index of a Map. A map places each
# key by `hash`, `place` or `strong`, which the runtime keys per process from
# getrandom (`map_hash_key`), so which groups a walk visits, whether a group
# has a match or an empty lane, and whether a 7-bit tag match is the key are
# not functions of the program. Their entries are still compared, except
# more_groups', which a walk calls only past a group with no empty lane. The
# Crowded path (probe_staged and put_absent arms, commit_crowded, promote)
# depends on the seed only when eight groups are full, and stays compared.
SEEDED_ARMS = ('core@1/map/probe@', 'core@1/map/vacancy@', 'core@1/map/reprobe_crowded@', 'core@1/map/more_groups@',
               'core@1/map/more_groups#e')


def reached_sites(profile_path):
    """Each site key of a written coverage profile, with whether a run reached
    it, less the arms whose reach depends on the map hash seed."""
    profile = json.loads(profile_path.read_text())
    return {row['site']: bool(row['passed_runs'] or row['failed_runs']) for row in profile['sites']
            if not row['site'].startswith(SEEDED_ARMS)}


METER_REPEATS = 3


def check_metering(run, *, first=None, reference=None):
    samples = [run(None) if first is None else first]
    samples.extend(run(None) for _ in range(METER_REPEATS - 1))
    floor = samples[0]['step_floor'] if reference is None else reference['floor']
    counts = [sample['steps'] for sample in samples]
    if len(set(counts)) != 1:
        raise ValueError(f'step count differs within one build: {counts}')
    if counts[0] < floor:
        raise ValueError(f'{counts[0]} steps below the MEM-30 floor of {floor}')
    used = max(sample['used'] for sample in samples)
    if reference is not None and used > reference['used']:
        raise ValueError(f"{used} native bytes exceed {reference['used']} evaluator bytes")
    sites = []
    if counts[0]:
        limit = counts[0] // 2
        refused = [run(limit) for _ in range(METER_REPEATS)]
        if any(sample['steps'] > limit for sample in refused):
            raise ValueError(f'injected step limit of {limit} was exceeded')
        sites = [sample['refusal_site'] for sample in refused]
    if sites and (not sites[0] or any(site != sites[0] for site in sites[1:])):
        raise ValueError(f'injected step limit did not consistently refuse at one source point: {sites}')
    return dict(steps=counts, floor=floor, used=used, refusal_sites=sites)


def evaluator_meter(resident, inputs, entry, case, progress, observation, compiler_worker=None):
    def run(limit):
        result = resident.evaluate(inputs, entry, instructions=case.evaluator_instructions,
                                   progress=progress, meter=True, meter_limit=limit, root_limit=case.root_limit,
                                   compiler_worker=compiler_worker)
        report = json.loads(result.stdout)
        if limit is None:
            _, cause = observation(case, result)
            if cause:
                raise ValueError(cause)
        return report

    return check_metering(run)


def native_meter(invoke, validate, environment, report_path, initial, reference):
    def run(limit):
        report_path.unlink(missing_ok=True)
        env = environment.copy()
        if limit is not None:
            env[b'HIRSEL_TEST_METER_LIMIT'] = str(limit).encode()
        result = invoke(env)
        if limit is None and (cause := validate(result)):
            raise ValueError(cause)
        if not report_path.exists():
            raise ValueError('native runtime produced no step report (use the testing runtime archive)')
        return json.loads(report_path.read_text())

    return check_metering(run, first=json.loads(initial), reference=reference)


def contract_dir_fixture(case_name, host, scratch):
    """The scripted links a Dir contract reads."""
    if case_name == 'dir:walkdir_preorder':
        (host / 'link').symlink_to('a', target_is_directory=True)
        return
    if not case_name.startswith('containment:'):
        return
    (scratch / 'secret.txt').write_text('secret')
    (host / 'sub').mkdir()
    (host / 'inside.txt').write_text('inside')
    (host / 'sub/inside.txt').write_text('inside')
    (host / 'link').symlink_to('../secret.txt')
    (host / 'dirlink').symlink_to('..', target_is_directory=True)
    (host / 'abslink').symlink_to('/etc/passwd')


def native_compiler_contract(name, compiler, runtime, root, scratch, run, cc, engine, profile, cross):
    if name == 'core.compiler:admission':
        return authority_contract(compiler, runtime, root / 'core', scratch, run, cc, engine, profile, cross)
    if name not in {'codec_refusals:value_determined', 'http_connection_request:http_serving_grant',
                    'json:json_compact_helpers'}:
        return None

    from contract_exec import source_manifest
    if name.endswith(':http_serving_grant'):
        stem = 'http_serve'
        expected = [('LANG-11', 'http.serve(Listeners(take listeners, None)', 'expected 7 arguments')]
    elif name == 'json:json_compact_helpers':
        stem = 'json'
        expected = [('OWN-19', '    }', 'a scoped value cannot leave its region anchor')]
    else:
        stem = 'codec'
        expected = [('LANG-11', 'code.describe(old_put)', 'std@1/codec_sink/Sink'),
                    ('SEM-10', 'fn project(', 'a codec via projection must return a field view'),
                    ('SEM-10', 'let mut b: Bytes', 'a codec walk may inspect fields'),
                    ('LANG-11', 'code.describe(old_key)', 'std@1/key_sink/Sink'),
                    ('SEM-10', 'let mut scratch: Bytes', 'a codec_value function may only compute with scalars')]
    source = root / f'core/std/tests/refusals/{stem}.hirsel'
    inputs = scratch / 'refusals.json'
    inputs.write_text(json.dumps(source_manifest(root, 'std', ['tests', 'refusals', stem + '_checks'], source)))
    checked = run([str(compiler), 'check', '--source-core', '--inputs', str(inputs),
                   '--store', str(scratch / 'check-store'), '--json'], capture_output=True)
    if checked.returncode != 1:
        return f'{stem} refusal check exited {checked.returncode}: {checked.stdout!r} {checked.stderr!r}'
    envelope = json.loads(checked.stdout)
    product = envelope['result']
    diags = envelope['diagnostics']
    diagnostics = [d for d in diags if d.get('kind') == 'refusal']
    incomplete = [d for d in diags if d.get('kind') == 'gap']
    resources = [d for d in diags if d.get('kind') == 'resource']
    if (product['accepted'] or incomplete or resources or len(diagnostics) != len(expected)
            or not all(any(d.get('rule') == rule and site in (d.get('primary') or {}).get('line_text', '') and message in d['message']
                           for d in diagnostics) for rule, site, message in expected)):
        return f'expected {stem} refusals: {diags!r}'
    return None


def authority_contract(compiler, runtime, libraries, scratch, run, cc, engine, profile, cross):
    """Exercise launch-grant and dependency-ceiling refusal for core.compiler."""
    project = scratch / 'authority'
    app, dep = project / 'app', project / 'dep'
    for directory in (app, dep):
        directory.mkdir(parents=True)
    (project / 'hirsel.hcfg').write_text('pkg_v1.Workspace(members: ["app", "dep"])\n')
    for directory in (app, dep):
        (directory / 'hirsel.hcfg').write_text(
            f'pkg_v1.Package(name: "fixture.test/{directory.name}", version: "1.0.0", min_hirsel: "0.4.4", '
            'charge: ChargeV1, sources: [("api.hirsel", "api")], dependencies: [])\n')
    (dep / 'api.hirsel').write_text(
        'pub fn inspect(c: Compiler, request: compiler.CheckLibrary) -> bool waits {\n'
        '    if let Error(Rejected(_)) = compiler.check_library(c, request) { true } else { false }\n}\n')
    (app / 'api.hirsel').write_text(
        'pub fn main(admission: Compiler) -> Result[(), Exit] waits {\n'
        '    let request = compiler.CheckLibrary(root: "", content: b"", closure: list.new(), history: list.new())\n'
        '    if dep.api.inspect(admission, request) { Ok(()) } else { fail("missing refusal") }\n}\n')
    manifest = app / 'hirsel.hcfg'
    template = manifest.read_text()
    common = [str(app), '--libraries', str(libraries), '--store', str(scratch / 'ceiling-store'),
              '--package-store', str(scratch / 'packages')]

    def policy(grants, ceiling):
        manifest.write_text(template.replace('dependencies: []',
            f'build: Some(Build(root_limit: Some(67108864))), program: Some(Program(module: Some("api"), function: Some("main"), '
            f'grants: {grants})), dependencies: [("dep", Path(package: "fixture.test/dep", major: 1, '
            f'path: "../dep", authority: [{ceiling}]))]'))

    policy('Some([Compiler])', 'Compiler')
    launch = [str(compiler), 'run', *common, '--runtime', str(runtime), '--backend', engine, *cross]
    if profile == 'release':
        launch.append('--release')
    if cc:
        launch.extend(['--cc', str(cc)])
    allowed = run(launch, capture_output=True)
    if allowed.returncode:
        return f'Compiler ceiling refused granted launch: {allowed.stderr!r}'
    # An explicit empty grant list is checked before launch.
    policy('None', 'Compiler')
    missing = run(launch, capture_output=True)
    if (missing.returncode != 103 or missing.stderr.splitlines() != [
            b"not started: grant `Compiler` for parameter `admission` is not in the run's configuration; pass --grant Compiler",
            b'hirsel: main did not start, exit status 103']):
        return f'missing Compiler launch grant: {missing.returncode}, {missing.stderr!r}'
    policy('Some([Compiler])', 'Exec')
    denied = run([str(compiler), 'check', *common], capture_output=True)
    if (denied.returncode != 2 or b'dependencies.dep: fixture.test/dep@1 reaches Compiler' not in denied.stderr
            or b'CheckLibrary' not in denied.stderr):
        return f'Exec-only dependency ceiling: {denied.returncode}, {denied.stderr!r}'
    return None
