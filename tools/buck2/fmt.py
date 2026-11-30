#!/usr/bin/env python3
"""Format first-party Rust with the pinned toolchain, as `cargo fmt`.

`--check` checks changed Rust files against the merge-base with origin/main.
`--check --full-tree` starts from every target root and follows its modules.
Changed new-language sources are checked, never rewritten. Documentation references
and the std operation index must match the code. Package law locks must be current:
`hirsel laws check`, with the compiler built from this tree and std from core/. In
`--check` mode it runs only workspace members and fixture projections whose captured
manifest, source, foreign-code, lock or transitive workspace-dependency inputs changed
(core/tools/law_board.py). Compiler, std/core, toolchain, law-lock tooling and
unclassified changes run every package, as does `--full-tree`.
`--budget SECONDS` (default 300) bounds the laws stage by the whole run's wall time;
`--budget 0` is unbounded. The laws stage checks packages in parallel
(core/tools/law_board.py). If it is still running at the deadline, its
process group is killed and the remaining checks (the changed-case `hirsel fmt` check)
still run. An unchecked lock is never a pass: the run then ends
`fmt: INCOMPLETE — N law locks unchecked: <packages>` and exits 75 (EX_TEMPFAIL), unless
a finished check failed, which ends `fmt: fail via budget-exceeded`. Finish an
incomplete lock check with `--budget 0`, in the background when it may outlast a
foreground tool cap (`run_in_background`, then `t3_background_wait`). Otherwise the last
line is `fmt: pass|fail via full laws | scoped laws | no laws`.
Changed source files must fit
their line limits, cleaned specs must stay free of revision history,
production sources must keep test code out, and platform decisions
must be exhaustive on the target with host `cfg`s only in host seams. A Rust change
must pass the Apple target checks (tools/apple_check.py). The Darwin runtime
must link against the shipped link kit when archive or link-kit inputs change.
Use `--darwin-import-law` to run that check by itself during a lint fallback.
Native host source, ABI row and build-rule changes must compile every shipped
standalone runtime slot on its release targets.
The editor parser checks the core and
spec corpus. Explicit
expectation comments exclude refusal/gap fixtures to preserve diagnostic coordinates.
"""

import contextlib
import json
import os
import posixpath
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time
import tomllib


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools'))
from check_boundaries import check as check_boundaries
from check_file_lengths import check_changed as check_file_lengths
from check_spec_narration import check as check_spec_narration
from check_target import check as check_target
from check_test_runners import check as check_runners
import apple_check
import hcfg

BUCK2 = ROOT / '.buck2/bin/buck2'
RUSTFMT = ROOT / 'tools/buck2/toolchains/rust-files/bin/rustfmt'
SHARED_RUST_MODULES = {'core/front/support/cases.rs', 'tools/decoder-fuzz/host_target.rs', 'core/tools/foreign_kit.rs'}


SOURCE_ROOTS = ('core/core', 'core/std', 'core/front/cases', 'core/programs/m1', 'core/programs/m2b',
                'core/langarena')
PROGRAM_ROOT = 'core/programs'
BYTE_SENSITIVE_FIXTURES = {'core/front/fixtures/slots-needs-drop.hirsel'}
FIXTURE_EXPECTATION = re.compile(r'^\s*//\s*expect:\s*(?:refuse|gap|resource)\b', re.MULTILINE)
DARWIN_IMPORT_INPUTS = (
    '*.rs', '*.c', '*.cc', '*.cpp', '*.cxx', '*.h', '*.hh', '*.hpp', '*.S', '*.s', '*.inc',
    '*.a', 'Cargo.toml', '**/Cargo.toml', 'Cargo.lock', '.cargo', 'rust-toolchain.toml',
    'BUCK', '**/BUCK', '*.bzl', '.buckconfig', '.buckroot',
    'tools/native-toolchain/darwin', 'tools/native-toolchain/apple-targets.json',
    'tools/native-toolchain/llvm-23.lock', 'tools/buck2/native-toolchain', 'tools/buck2/toolchains',
    'tools/buck2/runtime_parts.py', 'tools/buck2/build_script_inputs.py', 'tools/buck2/cargo_units.py',
    'tools/buck2/sync.py', 'tools/buck2/distribution_gates.py', 'tools/buck2/production-features.json',
    'tools/buck2/pins.json', 'tools/buck2/toolchain-lock.json', 'tools/buck2/llvm-cxx-headers-lock.json',
    'tools/buck2/prelude_overlay.py', 'tools/toolchain-dist/product.hcfg',
    ':(exclude)*.md',
)


def is_refusal_fixture(path):
    """Coordinate-bearing refusal/gap fixtures are input bytes, not formatting targets."""
    return bool(FIXTURE_EXPECTATION.search((ROOT / path).read_text(errors='replace')))


def under(path, root):
    parts = Path(path).parts
    root_parts = Path(root).parts
    return parts[:len(root_parts)] == root_parts


def git_output(*args):
    return subprocess.check_output(['git', *args], cwd=ROOT).decode('utf-8', 'surrogateescape')


def changed_paths(*paths):
    base = git_output('merge-base', 'HEAD', 'origin/main').strip()
    files = set(git_output('diff', '--name-only', '--no-renames', '--diff-filter=ACMRD', '-z',
                          base, '--', *paths).split('\0'))
    files.update(git_output('ls-files', '--others', '--exclude-standard', '-z', '--', *paths).split('\0'))
    return sorted(path for path in files if path)


def changed_files(*paths):
    return [path for path in changed_paths(*paths) if (ROOT / path).is_file()]


def foreign_input_files(value):
    """Archive or contained-module files a foreign declaration captures."""
    if isinstance(value, dict):
        file = value.get('file')
        if isinstance(file, str):
            yield file
        for child in value.values():
            yield from foreign_input_files(child)
    elif isinstance(value, (list, tuple)):
        for child in value:
            yield from foreign_input_files(child)


def program_path(member, *parts):
    return (Path(PROGRAM_ROOT) / member / Path(*parts)).as_posix()


def package_law_inputs(member, manifest, *, include_tests=True, lock_member=None):
    """The files `law_lock::check_key` can observe for one package directory.

    The compiler captures exactly the manifest, the manifest's implementation and
    test sources, foreign code files, the dependency resolution those declarations
    produce, and the lock being compared. This is the file-level form of that
    input set; dependency edges are represented separately.
    """
    inputs = {program_path(member, 'hirsel.hcfg'),
              program_path(lock_member or member, 'hirsel.laws')}
    inputs.update(program_path(member, source) for source in manifest['sources'])
    if include_tests:
        inputs.update(program_path(member, source) for source in manifest['tests']['sources'])
    inputs.update(program_path(member, file) for file in foreign_input_files(manifest.get('foreign')))
    return inputs


def dependency_rows(dependencies):
    return list(dependencies.items()) if isinstance(dependencies, dict) else list(dependencies)


def dependency_fields(dependency):
    if isinstance(dependency, dict) and 'case' in dependency and 'fields' in dependency:
        return dependency['fields']
    return dependency


def path_dependencies(member, dependencies, members):
    """Workspace members this package's manifest resolves as path dependencies."""
    edges = set()
    for alias, row in dependency_rows(dependencies):
        fields = dependency_fields(row)
        path = fields.get('path') if isinstance(fields, dict) else None
        if path is None:
            package = fields.get('package') if isinstance(fields, dict) else None
            if package in ('core', 'std'):
                continue
            raise ValueError(f'dependency {alias} is not a workspace path dependency')
        dependency = posixpath.normpath(posixpath.join(member, path))
        if dependency not in members:
            raise ValueError(f'dependency {alias} resolves outside the law-lock workspace')
        edges.add(dependency)
    return edges


def law_lock_input_index(packages):
    inputs = {}
    for member, package in packages.items():
        for path in package['inputs']:
            inputs.setdefault(path, set()).add(member)
    return inputs


def config_projection(path, schema='--auto'):
    return hcfg.projected(ROOT / path, schema, projections=hcfg.projection_path(ROOT))


def law_lock_members():
    listed = set(config_projection(Path(PROGRAM_ROOT) / 'hirsel.hcfg', 'pkg_v1.Workspace')['value']['members'])
    tracked = git_output('ls-files', '-z', '--', 'core/programs/**/vectors/test.hcfg')
    listed.update(Path(path).parent.relative_to(PROGRAM_ROOT).as_posix()
                  for path in tracked.split('\0') if path)
    return sorted(listed)


def law_lock_index():
    """Direct file owners and reverse-resolvable dependency edges for every lock."""
    members = law_lock_members()
    member_set = set(members)
    packages = {}
    for member in members:
        if member.endswith('/vectors'):
            parent = posixpath.dirname(member)
            base = hcfg.package_fields(config_projection(program_path(parent, 'hirsel.hcfg'), 'pkg_v1.Package')['value'])
            inputs = package_law_inputs(parent, base, include_tests=False, lock_member=member)
            vector_manifest = program_path(member, 'test.hcfg')
            fragment = config_projection(vector_manifest, 'pkg_v1.VectorTests')['value']
            inputs.add(vector_manifest)
            for source, _module in fragment['tests']['sources']:
                inputs.add((Path(PROGRAM_ROOT) / member / source).as_posix())
                inputs.add((Path(PROGRAM_ROOT) / parent / source).as_posix())
            dependencies = (dependency_rows(base['dependencies'])
                            + dependency_rows(fragment['dependencies']))
            edges = path_dependencies(parent, dependencies, member_set)
        else:
            manifest = hcfg.package_fields(config_projection(program_path(member, 'hirsel.hcfg'), 'pkg_v1.Package')['value'])
            inputs = package_law_inputs(member, manifest)
            edges = path_dependencies(member, manifest['dependencies'], member_set)
        packages[member] = {'inputs': frozenset(inputs), 'dependencies': frozenset(edges)}
    return {'packages': packages, 'inputs': law_lock_input_index(packages)}


def law_lock_global_reason(path):
    """Why a non-package path can change every law lock, when it can."""
    if under(path, 'core/core') or under(path, 'core/std'):
        return 'std/core changed'
    if path in {'core/programs/hirsel.hcfg', 'core/programs/hirsel.lock',
                'core/programs/toolchain-packages.hcfg'}:
        return 'workspace resolution changed'
    if path in {'tools/buck2/fmt.py', 'core/tools/law_board.py',
                'crates/hirsel-test-runner/src/law_lock.rs'}:
        return 'law-lock tooling changed'
    if under(path, 'crates'):
        return 'compiler input changed'
    if (under(path, 'tools/buck2') or under(path, 'tools/toolchain-dist')
            or under(path, 'tools/native-toolchain') or under(path, 'third-party')
            or under(path, 'deploy') or under(path, 'sdk') or under(path, '.cargo')
            or path in {'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', '.buckconfig',
                        '.buckroot', 'PACKAGE'}
            or Path(path).name == 'BUCK' or path.endswith('.bzl')):
        return 'toolchain input changed'
    return None


def law_lock_inert(path):
    """Paths proven not to enter law_lock::check_key or the compiler it runs.

    Undeclared files below a package directory are inert because package capture
    reads only manifest-declared files; adding one to a manifest changes that
    manifest, which selects its owner.
    """
    if under(path, PROGRAM_ROOT):
        return True
    if under(path, 'core/tools') and path != 'core/tools/law_board.py':
        return True
    if under(path, 'tools') and not (under(path, 'tools/buck2')
                                     or under(path, 'tools/toolchain-dist')
                                     or under(path, 'tools/native-toolchain')):
        return True
    return (under(path, 'core/front') or under(path, 'core/langarena')
            or under(path, 'bench') or under(path, 'docs') or under(path, 'editors')
            or under(path, 'proofs') or under(path, 'skills') or under(path, '.github')
            or under(path, '.githooks') or under(path, '.excalidraw-mcp')
            or path in {'README.md', 'DECISIONS.md', 'followups.md', 'LICENSE', 'NOTICES.md',
                        '.gitattributes', '.gitignore', 'deny.toml'})


def select_law_lock_packages(paths, index):
    """Packages whose law-lock inputs changed, or all of them with a full-run reason."""
    direct = set()
    for path in paths:
        if owners := index['inputs'].get(path):
            direct.update(owners)
            continue
        if reason := law_lock_global_reason(path):
            return set(index['packages']), f'{reason}: {path}'
        if not law_lock_inert(path):
            return set(index['packages']), f'unclassified input changed: {path}'

    reverse = {}
    for member, package in index['packages'].items():
        for dependency in package['dependencies']:
            reverse.setdefault(dependency, set()).add(member)
    affected = set(direct)
    pending = list(direct)
    while pending:
        member = pending.pop()
        for consumer in reverse.get(member, ()):
            if consumer not in affected:
                affected.add(consumer)
                pending.append(consumer)
    return affected, 'affected' if affected else 'no law-lock inputs changed'


def law_lock_plan(changed_only):
    """Selected packages, their selection reason, and the workspace package count.

    A None selection means the full workspace. Failure to determine the input set
    is deliberately conservative: a stale lock is worse than a full check.
    """
    if not changed_only:
        reason = '--full-tree' if '--full-tree' in sys.argv[1:] else 'not a merge-base check'
        return None, reason, None
    try:
        index = law_lock_index()
    except hcfg.ProjectionUnavailable:
        raise
    except Exception as error:
        return None, f'lock input set unavailable: {error}', None
    selected, reason = select_law_lock_packages(changed_paths(), index)
    if reason not in ('affected', 'no law-lock inputs changed'):
        return None, reason, len(index['packages'])
    return selected, reason, len(index['packages'])


def print_law_lock_plan(plan):
    selected, reason, total = plan
    if selected is None:
        count = f'all {total} packages' if total is not None else 'all packages'
        print(f'law locks: full run ({reason}): {count}', flush=True)
    elif not selected:
        print('law locks: none checked (no law-lock inputs changed)', flush=True)
    else:
        count = f'{len(selected)}/{total}' if total is not None else str(len(selected))
        print(f'law locks: affected {", ".join(sorted(selected))} ({count} packages)', flush=True)


def check_darwin_import_law():
    base = git_output('merge-base', 'HEAD', 'origin/main').strip()
    changed = (git_output('diff', '--name-only', '--no-renames', '-z', base, '--', *DARWIN_IMPORT_INPUTS)
               or git_output('ls-files', '--others', '--exclude-standard', '-z', '--', *DARWIN_IMPORT_INPUTS))
    if not changed:
        return 0
    return subprocess.run(
        [str(BUCK2), 'test', '//:hirsel-core-rt-archives-darwin-import-law'], cwd=ROOT).returncode


def manifest_paths():
    paths = set(git_output('ls-files', '-z', '--', '**/hirsel.hcfg').split('\0'))
    paths.update(git_output('ls-files', '--others', '--exclude-standard', '-z', '--', '**/hirsel.hcfg').split('\0'))
    return sorted(path for path in paths if path and (ROOT / path).is_file())


def declared_foreign_sources():
    """Every source file its package manifest declares as a foreign module."""
    foreign = set()
    for manifest in manifest_paths():
        projection = config_projection(manifest)
        document = projection['value']
        if projection['root'] == 'pkg_v1.Workspace':
            document = hcfg.option(document['root_package'])
        if not document:
            continue
        for module, _ in hcfg.option(document['foreign']) or []:
            matches = [source for source, declared in document['sources'] if declared == module]
            if len(matches) == 1:
                foreign.add(str(Path(manifest).parent / matches[0]))
    return foreign


def covered_case(path, foreign):
    return (any(under(path, root) for root in SOURCE_ROOTS) or under(path, PROGRAM_ROOT)
            or path in foreign)


def changed_cases():
    """Branch, index, worktree and new cases; never sweep unrelated main debt."""
    foreign = declared_foreign_sources()
    selected = [*SOURCE_ROOTS, PROGRAM_ROOT, *sorted(foreign)]
    return [path for path in changed_files(*selected) if Path(path).suffix == '.hirsel'
            and covered_case(path, foreign)
            and path not in BYTE_SENSITIVE_FIXTURES
            and 'reports' not in Path(path).parts
            and not is_refusal_fixture(path)]


def build_executable(target):
    built = subprocess.check_output([str(BUCK2), 'build', '--show-json-output', target],
                                    cwd=ROOT, text=True)
    return ROOT / json.loads(built)[target]


DEFAULT_BUDGET = 300
INCOMPLETE_EXIT = 75  # EX_TEMPFAIL: nothing failed, but law locks went unchecked.


def run_bounded(command, deadline):
    """Run command in its own process group; None when the deadline stopped it."""
    process = subprocess.Popen(command, cwd=ROOT, start_new_session=True)
    try:
        return process.wait(timeout=max(0.0, deadline - time.monotonic()))
    except subprocess.TimeoutExpired:
        for sig, grace in ((signal.SIGTERM, 10), (signal.SIGKILL, None)):
            try:
                os.killpg(process.pid, sig)
            except ProcessLookupError:
                break
            try:
                process.wait(timeout=grace)
                break
            except subprocess.TimeoutExpired:
                continue
        # The leader may exit before its children; sweep the group once more.
        with contextlib.suppress(ProcessLookupError):
            os.killpg(process.pid, signal.SIGKILL)
        process.wait()
        return None


def unchecked_packages(progress, selected):
    """The planned packages the law board did not finish, from its progress file."""
    planned, done = None, set()
    for line in progress.read_text().splitlines() if progress.is_file() else ():
        kind, _, rest = line.partition(' ')
        if kind == 'plan':
            planned = rest.split()
        elif kind == 'done':
            done.add(rest.split()[0])
    if planned is None:
        return sorted(selected) if selected is not None else ['all (stopped before its plan)']
    return [member for member in planned if member not in done]


def finished_failures(progress):
    if not progress.is_file():
        return []
    return [line.split()[1] for line in progress.read_text().splitlines()
            if line.startswith('done ') and line.split()[2] != '0']


def check_compiler_metadata(changed_only=False, deadline=float('inf')):
    """Status, the laws path taken, and the packages a spent budget left unchecked."""
    compiler = build_executable('root//:hirsel-cli-bin-hirsel')
    with tempfile.TemporaryDirectory(prefix='hirsel-api-index-') as work:
        index = subprocess.run([sys.executable, str(ROOT / 'core/tools/std_api_index.py'), '--check'],
                               cwd=work, env=dict(os.environ, HIRSEL=str(compiler)))
    if index.returncode:
        return index.returncode, 'no laws', None
    recipes = subprocess.run(
        [sys.executable, str(ROOT / 'core/tools/check_std_api_recipes.py'), '--compiler', str(compiler)],
        cwd=ROOT)
    if recipes.returncode:
        return recipes.returncode, 'no laws', None
    plan = law_lock_plan(changed_only)
    selected = plan[0]
    print_law_lock_plan(plan)
    if selected is not None and not selected:
        return 0, 'no laws', None
    with tempfile.TemporaryDirectory(prefix='hirsel-fmt-laws-') as work:
        progress = Path(work) / 'progress'
        command = [sys.executable, str(ROOT / 'core/tools/law_board.py'), 'check',
                   '--compiler', str(compiler), '--progress', str(progress)]
        if selected is not None:
            command += ['--packages', *sorted(selected)]
        status = run_bounded(command, deadline)
        if status is not None:
            return status, 'full laws' if selected is None else 'scoped laws', None
        unchecked = unchecked_packages(progress, selected)
        failed = finished_failures(progress)
    print(f'law locks: budget exceeded; stopped the laws stage with {len(unchecked)} unchecked. '
          'Finish it with `fmt.py --check --budget 0` (unbounded; run it in the background '
          'with run_in_background + t3_background_wait) before landing.', flush=True)
    if failed:
        print(f'law locks: failed before the deadline: {", ".join(failed)}', flush=True)
        return 1, 'budget-exceeded', unchecked
    return 0, 'budget-exceeded', unchecked


def check_cases(paths):
    if not paths:
        return 0
    executable = build_executable('root//:hirsel-core-syntax-bin-hirsel-core-syntax')
    foreign = declared_foreign_sources()
    status = 0
    for signatures in (True, False):
        selected = [p for p in paths
                    if (p in foreign or Path(p).parts[:2] == ('core', 'core')) == signatures]
        if selected:
            flags = ['--signatures'] if signatures else []
            status = subprocess.run([str(executable), '--check', *flags, *selected], cwd=ROOT).returncode or status
    return status


def changed_rust_roots():
    paths = [path for path in changed_files('crates', *sorted(SHARED_RUST_MODULES)) if path.endswith('.rs')]
    if not paths:
        return {}
    workspace = tomllib.loads((ROOT / 'Cargo.toml').read_text())['workspace']['package']['edition']
    roots, editions = {}, {}
    for path in paths:
        edition = workspace
        if path not in SHARED_RUST_MODULES:
            crate = Path(*Path(path).parts[:2])
            if crate not in editions:
                manifest = ROOT / crate / 'Cargo.toml'
                package = tomllib.loads(manifest.read_text())['package'] if manifest.is_file() else {}
                value = package.get('edition', '2015')
                editions[crate] = workspace if isinstance(value, dict) else value
            edition = editions[crate]
        roots.setdefault(edition, set()).add(path)
    return roots


def rust_roots():
    query = 'kind("^rust_(library|binary)$", root//:)'
    attributes = json.loads(subprocess.run(
        [str(BUCK2), 'uquery', query,
         '--output-attribute', 'crate_root', '--output-attribute', 'edition'],
        cwd=ROOT, check=True, capture_output=True, text=True).stdout)
    if not attributes:
        raise SystemExit('fmt: empty target query; refusing an unchecked aggregate')
    roots = {}
    for target in attributes.values():
        roots.setdefault(target['edition'], set()).add(target['crate_root'])
        # rustfmt does not follow include!. Check each declared module as a
        # root, with its harness's edition. Declaration order is immaterial.
        registry = Path(target['crate_root']).with_name('modules.rs')
        if (ROOT / registry).is_file() and registry.parts[:1] == ('crates',):
            for line in (ROOT / registry).read_text().splitlines():
                if match := re.fullmatch(r'mod (\w+);', line):
                    source = registry.with_name(match[1] + '.rs')
                    if not (ROOT / source).is_file():
                        source = registry.parent / match[1] / 'mod.rs'
                    roots[target['edition']].add(str(source))
    return roots


def parse_budget(args):
    """The argument list without `--budget SECONDS`, and that budget; 0 is unbounded."""
    if '--budget' not in args:
        return args, DEFAULT_BUDGET
    at = args.index('--budget')
    try:
        budget = float(args[at + 1])
    except (IndexError, ValueError):
        raise SystemExit('fmt: --budget takes a number of seconds')
    if budget < 0:
        raise SystemExit('fmt: --budget takes a number of seconds, or 0 for no bound')
    return args[:at] + args[at + 2:], budget or float('inf')


def main():
    started = time.monotonic()
    args, budget = parse_budget(sys.argv[1:])
    status, laws, unchecked = run(args, started + budget)
    if unchecked and not status:
        print(f'fmt: INCOMPLETE — {len(unchecked)} law locks unchecked: {", ".join(unchecked)}',
              flush=True)
        return INCOMPLETE_EXIT
    print(f'fmt: {"fail" if status else "pass"} via {laws}', flush=True)
    return status


def run(argv, deadline):
    if argv == ['--darwin-import-law']:
        return check_darwin_import_law(), 'no laws', None
    if (not check_file_lengths(ROOT) or not check_spec_narration(ROOT, blocking=True)
            or not check_boundaries(ROOT) or not check_target(ROOT)):
        return 1, 'no laws', None
    flags = [arg for arg in argv if arg != '--full-tree']
    changed_only = '--check' in flags and '--full-tree' not in argv
    roots = changed_rust_roots() if changed_only else rust_roots()
    if changed_only:
        flags.extend(('--config', 'skip_children=true'))
    status = 0
    for edition, files in sorted(roots.items()):
        command = [str(RUSTFMT), '--edition', edition, *flags, '--', *sorted(files)]
        status = subprocess.run(command, cwd=ROOT).returncode or status
    synced = subprocess.run([sys.executable, str(ROOT / 'tools/buck2/sync.py'), '--if-stale'], cwd=ROOT)
    if synced.returncode:
        return synced.returncode, 'no laws', None
    if apple_check.rust_changed():
        status = apple_check.check() or status
    if status:
        return status, 'no laws', None
    status = check_darwin_import_law()
    if status:
        return status, 'no laws', None
    if '--check' in flags:
        status = subprocess.run([str(BUCK2), 'test', '-j4', '//:core-driver-static-pie-openat2'],
                                cwd=ROOT).returncode
        if status:
            return status, 'no laws', None
    if changed_paths('crates/hirsel-core-ids/src/native_import.rs', 'crates/hirsel-core-rt/src/pack_rows.rs',
                     'crates/hirsel-pack/src', 'crates/hirsel-pack/Cargo.toml', 'crates/hirsel-mod/src/rows.rs',
                     'tools/buck2/core_gates.py', 'tools/buck2/defs.bzl', 'tools/buck2/profile.bzl',
                     'tools/buck2/sync.py', 'tools/buck2/distribution_gates.py', 'tools/toolchain-dist/product.hcfg'):
        status = subprocess.run([str(BUCK2), 'build', '--target-platforms', '//tools/buck2:release',
                                 '--materializations', 'none', '//:native-host-release-archives'], cwd=ROOT).returncode
        if status:
            return status, 'no laws', None
    corpus = subprocess.run(
        [sys.executable, str(ROOT / 'editors/tree-sitter-hirsel/check-local')], cwd=ROOT)
    if corpus.returncode:
        return corpus.returncode, 'no laws', None
    laws = 'no laws'
    try:
        docs = (subprocess.run([sys.executable, str(ROOT / 'tools/check_doc_refs.py')], cwd=ROOT).returncode
                or subprocess.run([sys.executable, str(ROOT / 'tools/skill_primer.py'), '--check'],
                                  cwd=ROOT).returncode)
        if docs or not check_runners(ROOT):
            return docs or 1, laws, None
        status, laws, unchecked = check_compiler_metadata(changed_only, deadline)
        return status or check_cases(changed_cases()), laws, unchecked
    except subprocess.CalledProcessError as error:
        return error.returncode, laws, None
    except hcfg.ProjectionUnavailable as error:
        print(f'fmt: {error}', file=sys.stderr)
        return 1, laws, None


if __name__ == '__main__':
    sys.exit(main())
