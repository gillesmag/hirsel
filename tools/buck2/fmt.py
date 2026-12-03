#!/usr/bin/env python3
"""Format first-party Rust with the pinned toolchain, as `cargo fmt`.

`--check` checks changed Rust files against the merge-base with origin/main.
`--check --full-tree` starts from every target root and follows its modules.
Changed new-language sources are checked, never rewritten. Documentation references
and the std operation index must match the code. Workflows must pass the pinned actionlint. Changed source files must fit
their line limits, cleaned specs must stay free of revision history,
production sources must keep test code out, and platform decisions
must be exhaustive on the target with host `cfg`s only in host seams. A Rust change
must pass the Apple target checks (tools/apple_check.py). The Darwin runtime
must link against the shipped link kit when archive or link-kit inputs change.
Use `--darwin-import-law` to run that check by itself during a lint fallback.
A changed-only check runs the static-PIE openat2 suite, the std operation index and recipes,
and the launch settings reference only when the change touches what they read: their targets'
Buck inputs, the build graph, and the files the check scripts read. A full run runs them all.
Native host source, ABI row and build-rule changes must compile every shipped
standalone runtime slot on its release targets.
The editor parser checks the corpus when its grammar or corpus inputs change.
Explicit
expectation comments exclude refusal/gap fixtures to preserve diagnostic coordinates.
"""

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools'))
from check_boundaries import check as check_boundaries
from check_pool_budgets import check as check_pool_budgets
from check_file_lengths import check_changed as check_file_lengths
from check_repo_hygiene import check as check_repo_hygiene
from check_spec_narration import check as check_spec_narration
from check_target import check as check_target
from check_workflows import check as check_workflows
from check_test_runners import check as check_runners
import apple_check
from lib import hcfg

BUCK2 = ROOT / '.buck2/bin/buck2'
RUSTFMT = ROOT / 'tools/buck2/toolchains/rust-files/bin/rustfmt'
SHARED_RUST_MODULES = {'core/front/support/cases.rs', 'core/front/support/refusals.rs', 'tools/decoder-fuzz/host_target.rs', 'core/tools/foreign_kit.rs'}


SOURCE_ROOTS = ('core/core', 'core/std', 'core/front/cases', 'core/programs/m1', 'core/programs/m2b',
                'core/langarena')
PROGRAM_ROOT = 'core/programs'
BYTE_SENSITIVE_FIXTURES = {'core/front/fixtures/slots-needs-drop.hirsel'}
FIXTURE_EXPECTATION = re.compile(r'^\s*//\s*expect:\s*(?:refuse|gap|resource)\b', re.MULTILINE)
DARWIN_IMPORT_LAW = 'root//:hirsel-core-rt-archives-darwin-import-law'
# Sources of the generated graph and toolchains that Buck cannot name as target inputs.
DARWIN_GRAPH_ROOTS = (
    '.cargo', 'rust-toolchain', 'third-party/fixups', 'third-party/reindeer.toml',
    'tools/native-toolchain/apple-targets.json', 'tools/native-toolchain/darwin/zig-headers.lock.json',
    'tools/native-toolchain/dist-sysroot.lock.json', 'tools/native-toolchain/llvm-23.lock',
    'tools/native-toolchain/llvm_lock.py', 'tools/native-toolchain/native.lock.json',
    'tools/toolchain-dist/product.hcfg',
)
# What defines every Buck target, beside the sources `buck2 uquery inputs()` names: build files,
# Cargo manifests sync.py turns into BUCK, and the toolchains and prelude prepare.py materializes
# from tools/buck2 pins (ignored files, so a change shows up only in their generator's inputs).
BUILD_GRAPH_NAMES = {'BUCK', 'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', '.buckconfig', '.buckroot'}
BUILD_GRAPH_ROOTS = ('.cargo', 'tools/buck2', 'tools/native-toolchain')
OPENAT2_SUITE = 'root//:core-driver-static-pie-openat2'
COMPILER = 'root//:hirsel-cli-bin-hirsel'
# `hirsel settings describe launch` prints hirsel_config_schema::launch::reference() and nothing else.
LAUNCH_SETTINGS = 'root//:hirsel-config-schema'
LAUNCH_SETTINGS_PATHS = ('crates/hirsel-cli/src/request/dispatch.rs', 'crates/hirsel-cli/src/launch_settings.rs',
                         'docs/launch-settings.md', 'core/tools/settings_reference.py')
# `--libraries core` reads core and std whole; the scripts read the std API contracts and index there.
COMPILER_METADATA_PATHS = ('core/core', 'core/std', 'core/tools/std_api_index.py',
                           'core/tools/check_std_api_recipes.py')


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


class Change:
    """The paths a `--check` changes, or None for a full run, which runs every check."""

    def __init__(self, paths):
        self.paths = paths
        self.inputs = None

    def target_inputs(self, targets):
        if self.inputs is None:
            query = subprocess.run([str(BUCK2), 'uquery', '--json', 'inputs(deps(%s))',
                                    OPENAT2_SUITE, COMPILER, LAUNCH_SETTINGS, DARWIN_IMPORT_LAW],
                                   cwd=ROOT, check=True, capture_output=True, text=True)
            self.inputs = {target: set(paths) for target, paths in json.loads(query.stdout).items()}
        return set().union(*(self.inputs[target] for target in targets))

    def reads(self, targets=(), roots=()):
        """Whether the change touches a path a check reads: the Buck inputs of `targets` with the build
        graph that defines them, or a path under `roots`."""
        if self.paths is None:
            return True
        if not self.paths:
            return False
        sources = self.target_inputs(targets) if targets else set()
        return any(path in sources or any(under(path, root) for root in roots)
                   or (targets and build_graph(path)) for path in self.paths)


def build_graph(path):
    return not path.endswith('.md') and (Path(path).name in BUILD_GRAPH_NAMES or path.endswith('.bzl')
                                         or any(under(path, root) for root in BUILD_GRAPH_ROOTS))


def changed_files(*paths):
    return [path for path in changed_paths(*paths) if (ROOT / path).is_file()]


def editor_corpus_input(path):
    # Keep this inventory in step with editors/tree-sitter-hirsel/check-corpus.
    file = Path(path)
    return (under(path, 'editors/tree-sitter-hirsel')
            or (file.suffix == '.hirsel' and under(path, 'core'))
            or file.suffix == '.hcfg'
            or (file.suffix == '.md' and file.parent == Path('docs/spec'))
            or path == 'docs/PRIMER.md')


def config_projection(path, schema='--auto'):
    return hcfg.projected(ROOT / path, schema, projections=hcfg.projection_path(ROOT))


def darwin_import_changed(change):
    if change.paths is None:
        return True
    if not change.paths:
        return False
    for path in map(Path, change.paths):
        if (path.name in BUILD_GRAPH_NAMES or path.suffix == '.bzl'
                or (path.parent == Path('tools/buck2') and path.suffix in {'.py', '.json'})
                or any(under(path, root) for root in DARWIN_GRAPH_ROOTS)):
            return True
    inputs = change.target_inputs((DARWIN_IMPORT_LAW,))
    if not inputs.isdisjoint(change.paths):
        return True
    # A deleted file drops out of Buck's current src glob. Retain the src roots
    # of the crates in the graph for deletions and the old side of a rename.
    missing = {Path(path).parts[:3] for path in change.paths if not (ROOT / path).is_file()}
    return bool(missing) and any(parts[:1] == ('crates',) and parts[2:3] == ('src',) and parts[:3] in missing
                                 for parts in (Path(path).parts for path in inputs))


def check_darwin_import_law():
    return subprocess.run(
        [str(BUCK2), 'test', DARWIN_IMPORT_LAW], cwd=ROOT).returncode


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


def check_compiler_metadata(change):
    """The std operation index and std API recipes match the compiler built from this tree."""
    if not change.reads((COMPILER,), COMPILER_METADATA_PATHS):
        return 0
    compiler = build_executable(COMPILER)
    with tempfile.TemporaryDirectory(prefix='hirsel-api-index-') as work:
        config = Path(work) / 'config'
        config.mkdir()
        env = dict(os.environ, HIRSEL=str(compiler), XDG_CONFIG_HOME=str(config))
        index = subprocess.run([sys.executable, str(ROOT / 'core/tools/std_api_index.py'), '--check'],
                               cwd=work, env=env)
        if index.returncode:
            return index.returncode
        return subprocess.run(
            [sys.executable, str(ROOT / 'core/tools/check_std_api_recipes.py'), '--compiler', str(compiler)],
            cwd=ROOT, env=env).returncode


def check_settings_reference(change):
    """docs/launch-settings.md matches the compiler and docs/operator-settings.md matches its
    declarations, each whenever the change touches one of its inputs."""
    sys.path.insert(0, str(ROOT / 'core/tools'))
    import settings_reference
    launch = change.reads((LAUNCH_SETTINGS,), LAUNCH_SETTINGS_PATHS)
    operator = bool(changed_paths(*settings_reference.operator_inputs()))
    if not (launch or operator):
        return 0
    compiler = build_executable(COMPILER)
    command = [sys.executable, str(ROOT / 'core/tools/settings_reference.py'), '--check', '--compiler', str(compiler)]
    if launch:
        command.append('launch')
    with tempfile.TemporaryDirectory(prefix='hirsel-settings-config-') as config:
        env = dict(os.environ, XDG_CONFIG_HOME=config)
        if operator:
            runtime = build_executable('root//:core-driver-runtime-pic')
            command.extend(('operator', '--runtime', str(runtime)))
            # The bare driver links the probe with the prepared LLVM, not an installed toolchain's.
            env['LLVM_SYS_231_PREFIX'] = str(ROOT / 'tools/buck2/toolchains/llvm-files')
        return subprocess.run(command, cwd=ROOT, env=env).returncode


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


def main():
    status = run(sys.argv[1:])
    print(f'fmt: {"fail" if status else "pass"}', flush=True)
    return status


def check_notices():
    """Every libexec/hirsel file the declarations ship has exactly one notice class.
    The dist bundle's own check (//:gate-distribution-notices) needs the whole toolchain built."""
    dist_dir = str(ROOT / 'tools/toolchain-dist')
    if dist_dir not in sys.path:
        sys.path.insert(0, dist_dir)
    import notices
    try:
        notices.check_declared()
    except ValueError as error:
        print(f'fmt: notices: {error}', file=sys.stderr)
        return False
    return True


def run(argv):
    if argv == ['--darwin-import-law']:
        return check_darwin_import_law()
    if (not check_file_lengths(ROOT) or not check_repo_hygiene(ROOT)
            or not check_spec_narration(ROOT, blocking=True)
            or not check_boundaries(ROOT) or not check_target(ROOT) or not check_workflows(ROOT)
            or not check_pool_budgets(ROOT) or not check_notices()):
        return 1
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
        return synced.returncode
    if apple_check.rust_changed():
        status = apple_check.check() or status
    if status:
        return status
    change = Change(changed_paths() if changed_only else None)
    if darwin_import_changed(change):
        status = check_darwin_import_law()
        if status:
            return status
    if '--check' in flags and change.reads((OPENAT2_SUITE,)):
        status = subprocess.run([str(BUCK2), 'test', '-j4', OPENAT2_SUITE],
                                cwd=ROOT).returncode
        if status:
            return status
    if changed_paths('crates/hirsel-core-ids/src/native_import.rs', 'crates/hirsel-core-rt/src/pack_rows.rs',
                     'crates/hirsel-pack/src', 'crates/hirsel-pack/Cargo.toml', 'crates/hirsel-mod/src/rows.rs',
                     'tools/buck2/core_gates.py', 'tools/buck2/defs.bzl', 'tools/buck2/runtime_archives.bzl',
                     'tools/buck2/rust_rules.bzl', 'tools/buck2/toolchain_dist.bzl', 'tools/buck2/profile.bzl',
                     'tools/buck2/sync.py', 'tools/buck2/starlark_emit.py', 'tools/buck2/distribution_gates.py',
                     'tools/toolchain-dist/product.hcfg'):
        status = subprocess.run([str(BUCK2), 'build', '--target-platforms', '//tools/buck2:release',
                                 '--materializations', 'none', '//:native-host-release-archives'], cwd=ROOT).returncode
        if status:
            return status
    if change.paths is None or any(map(editor_corpus_input, change.paths)):
        corpus = subprocess.run(
            [sys.executable, str(ROOT / 'editors/tree-sitter-hirsel/check-local')], cwd=ROOT)
        if corpus.returncode:
            return corpus.returncode
    try:
        docs = (subprocess.run([sys.executable, str(ROOT / 'tools/check_doc_refs.py')], cwd=ROOT).returncode
                or subprocess.run([sys.executable, str(ROOT / 'tools/skill_primer.py'), '--check'],
                                  cwd=ROOT).returncode
                or check_settings_reference(change)
                or subprocess.run([sys.executable, str(ROOT / 'tools/doc_gate.py')], cwd=ROOT).returncode)
        if docs or not check_runners(ROOT):
            return docs or 1
        return check_compiler_metadata(change) or check_cases(changed_cases())
    except subprocess.CalledProcessError as error:
        return error.returncode
    except hcfg.ProjectionUnavailable as error:
        print(f'fmt: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
