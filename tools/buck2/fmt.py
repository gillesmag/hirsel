#!/usr/bin/env python3
"""Format first-party Rust with the pinned toolchain, as `cargo fmt`.

Without `--check` the script only formats: rustfmt rewrites the changed Rust files (every target
root and its modules with `--full-tree`), then `sync.py --if-stale` refreshes the build files.

`--check` is the local pre-land gate. It checks changed Rust files against the merge-base with
origin/main and runs the source, hygiene, boundary, corpus and case checks below; it builds no
Buck target beyond what a changed case or a direct edit to a launch settings, operator settings
or std metadata input needs. `--check --full-tree` starts from every target root and follows its
modules. `--full-tree` or `--heavy` adds the heavy stages (Apple checks, Darwin import law,
openat2 suite, release archives) and gates the settings reference and std metadata on every Buck
input of the compiler, not only on direct edits.
Selected Hirsel and HCFG sources are checked, never rewritten. Documentation references
and the std operation index must match the code. Workflows must pass the pinned actionlint, and every
Buck test target must reach a hosted lane on landed code or be declared in tools/ci/reach.toml
(tools/check_ci_reach.py). Changed source files must fit
their line limits, cleaned specs must stay free of revision history,
production sources must keep test code out and justify discarded try_sends and
unbounded reads (tools/check_bug_classes.py), and platform decisions
must be exhaustive on the target with host `cfg`s only in host seams. Under `--heavy`, a Rust
change must pass the Apple target checks (tools/apple_check.py), the Darwin runtime must link
against the shipped link kit when archive or link-kit inputs change, native host source, ABI row
and build-rule changes must compile every shipped standalone runtime slot on its release targets,
and the static-PIE openat2 suite, the std operation index and recipes, and the launch settings
reference run when the change touches what they read: their targets' Buck inputs, the build
graph, and the files the check scripts read. A full run runs them all.
Use `--darwin-import-law` to run that check by itself during a lint fallback.
The editor parser checks the corpus when its grammar or corpus inputs change.
Explicit
expectation comments exclude refusal/gap fixtures to preserve diagnostic coordinates.

The checks run as stages: formatting and build file synchronization, then every source check
at once (each red reported), then the stages that build with Buck, one at a time; the run stops
after the first group with a red and each stage prints its elapsed time. `--budget SECONDS` bounds the whole run: the stage running when it runs out
is stopped, and the run fails as incomplete (exit 124), naming the stages that passed and
those that never ran. A `--check` stage that passes records a receipt keyed on a superset
of what it reads (the exact contents of its tracked and untracked inputs, its Buck targets'
inputs with the build graph) and on the tool and environment identity: this script, the
generated build inputs, toolchain receipts, config projections, the execution configuration
with the pool's worker fingerprint, Python and the environment. A later run with the same
key reports the stage as passed without running it. A failure, a stopped stage or one that
did not run records nothing. Only stages that build or test Buck targets keep receipts: hashing
the tree and the tools would cost a source check more than running it.
"""

import argparse
import hashlib
import json
import math
import multiprocessing
import os
from pathlib import Path
import platform
import re
import signal
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import tomllib
import traceback


ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'tools/buck2')]
from check_boundaries import check as check_boundaries
from check_bug_classes import check as check_bug_classes
from check_ci_reach import check as check_ci_reach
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
BUILD_GRAPH_ROOTS = ('.cargo', 'tools/buck2', 'tools/lib', 'tools/native-toolchain', 'third-party')
OPENAT2_SUITE = 'root//:core-driver-static-pie-openat2'
COMPILER = 'root//:hirsel-cli-bin-hirsel'
SYNTAX = 'root//:hirsel-core-syntax-bin-hirsel-core-syntax'
RUNTIME_PIC = 'root//:core-driver-runtime-pic'
APPLE_CHECK = 'root//:apple-check'
RELEASE_ARCHIVES = 'root//:native-host-release-archives'
# What the release archives build reads that the change may touch.
RELEASE_ARCHIVE_INPUTS = (
    'crates/hirsel-core-ids/src/native_import.rs', 'crates/hirsel-core-rt/src/pack_rows.rs', 'crates/hirsel-pack/src',
    'crates/hirsel-pack/Cargo.toml', 'crates/hirsel-mod/src/rows.rs', 'tools/buck2/core_gates.py', 'tools/buck2/defs.bzl',
    'tools/buck2/runtime_archives.bzl', 'tools/buck2/rust_rules.bzl', 'tools/buck2/toolchain_dist.bzl',
    'tools/buck2/profile.bzl', 'tools/buck2/sync.py', 'tools/buck2/starlark_emit.py',
    'tools/buck2/distribution_gates.py', 'tools/toolchain-dist/product.hcfg',
)
# `hirsel settings describe launch` prints hirsel_config_schema::launch::reference() and nothing else.
LAUNCH_SETTINGS = 'root//:hirsel-config-schema'
LAUNCH_SETTINGS_PATHS = ('crates/hirsel-cli/src/request/dispatch.rs', 'crates/hirsel-cli-launcher/src/launch_settings.rs',
                         'docs/launch-settings.md', 'core/tools/settings_reference.py')
# `--libraries core` reads core and std whole; the scripts read the std API contracts and index there.
COMPILER_METADATA_PATHS = ('core/core', 'core/std', 'core/tools/std_api_index.py',
                           'core/tools/check_std_api_recipes.py')
# Every Buck target a stage's receipt keys on, queried once.
QUERIED = (OPENAT2_SUITE, COMPILER, LAUNCH_SETTINGS, DARWIN_IMPORT_LAW,
           SYNTAX, RUNTIME_PIC, APPLE_CHECK, RELEASE_ARCHIVES)


RECEIPTS = Path('.buck2/fmt-receipts.json')
RECEIPTS_PER_STAGE = 16
# The exit status of a run the budget stopped, as timeout(1) reports it.
INCOMPLETE = 124


class Exhausted(Exception):
    """The budget ran out before a stage finished."""


class Budget:
    def __init__(self, seconds=None):
        self.deadline = None if seconds is None else time.monotonic() + seconds

    def remaining(self):
        """Seconds left, None without a budget; raises Exhausted when none are."""
        if self.deadline is None:
            return None
        left = self.deadline - time.monotonic()
        if left <= 0:
            raise Exhausted
        return left


BUDGET = Budget()


def call(command, check=False, **popen):
    """subprocess.run within the budget. Under a budget the command gets its own process group,
    which is stopped, TERM then KILL, when the budget runs out; that raises Exhausted."""
    timeout = BUDGET.remaining()
    process = subprocess.Popen(command, start_new_session=timeout is not None, **popen)
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except BaseException as error:
        if timeout is not None:
            stop(process)
        if isinstance(error, subprocess.TimeoutExpired):
            raise Exhausted from None
        raise
    if check and process.returncode:
        raise subprocess.CalledProcessError(process.returncode, command, stdout, stderr)
    return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


def stop(process):
    try:
        os.killpg(process.pid, signal.SIGTERM)
        process.wait(timeout=2)
    except (ProcessLookupError, subprocess.TimeoutExpired):
        pass
    # A child can outlive the process that started it, even after wait returns.
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait()


def is_refusal_fixture(path):
    """Coordinate-bearing refusal/gap fixtures are input bytes, not formatting targets."""
    return bool(FIXTURE_EXPECTATION.search((ROOT / path).read_text(errors='replace')))


def under(path, root):
    parts = Path(path).parts
    root_parts = Path(root).parts
    return parts[:len(root_parts)] == root_parts


def git_output(*args):
    return call(['git', *args], cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout.decode('utf-8', 'surrogateescape')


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

    def target_inputs(self, targets, *, refresh=False):
        if self.inputs is None or refresh:
            query = call([str(BUCK2), 'uquery', '--json', 'inputs(deps(%s))', *QUERIED],
                         cwd=ROOT, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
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
    return call([str(BUCK2), 'test', DARWIN_IMPORT_LAW], cwd=ROOT).returncode


def manifest_paths():
    paths = set(git_output('ls-files', '-z', '--', 'hirsel.hcfg', '**/hirsel.hcfg').split('\0'))
    paths.update(git_output('ls-files', '--others', '--exclude-standard', '-z', '--', 'hirsel.hcfg', '**/hirsel.hcfg').split('\0'))
    return sorted(path for path in paths if path and (ROOT / path).is_file())


def declared_foreign_sources(manifests, project):
    """Every source file its package manifest declares as a foreign module."""
    foreign = set()
    for manifest in manifests:
        projection = project(manifest)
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


def case_mode(path, foreign):
    file = Path(path)
    if file.suffix == '.hcfg':
        return 'data'
    if path in foreign:
        return 'foreign'
    if under(path, 'core/core') and not under(path, 'core/core/tests'):
        return 'signatures'
    return 'source'


def case_modes(changed_only):
    """Select changed cases or the full tracked case set, with modes resolved before checking."""
    paths = changed_files() if changed_only else sorted(workspace_paths())
    candidates = [p for p in paths if Path(p).suffix in ('.hirsel', '.hcfg')]
    if not candidates:
        return {}
    foreign = declared_foreign_sources(manifest_paths(), config_projection)
    return {path: case_mode(path, foreign) for path in candidates
            if (Path(path).suffix == '.hcfg' or covered_case(path, foreign))
            and path not in BYTE_SENSITIVE_FIXTURES
            and 'reports' not in Path(path).parts
            and (ROOT / path).is_file()
            and not (ROOT / path).is_symlink()
            and not is_refusal_fixture(path)}


def build_executable(target):
    built = call([str(BUCK2), 'build', '--show-json-output', target],
                 check=True, cwd=ROOT, stdout=subprocess.PIPE, text=True).stdout
    return ROOT / json.loads(built)[target]


def check_compiler_metadata():
    """The std operation index and std API recipes match the compiler built from this tree."""
    compiler = build_executable(COMPILER)
    with tempfile.TemporaryDirectory(prefix='hirsel-api-index-') as work:
        config = Path(work) / 'config'
        config.mkdir()
        env = dict(os.environ, HIRSEL=str(compiler), XDG_CONFIG_HOME=str(config))
        index = call([sys.executable, str(ROOT / 'core/tools/std_api_index.py'), '--check'],
                     cwd=work, env=env)
        if index.returncode:
            return index.returncode
        return call(
            [sys.executable, str(ROOT / 'core/tools/check_std_api_recipes.py'), '--compiler', str(compiler)],
            cwd=ROOT, env=env).returncode


def settings_module():
    sys.path.insert(0, str(ROOT / 'core/tools'))
    import settings_reference
    return settings_reference


def check_settings_reference(launch, operator):
    """docs/launch-settings.md matches the compiler and docs/operator-settings.md matches its
    declarations, each as selected."""
    compiler = build_executable(COMPILER)
    command = [sys.executable, str(ROOT / 'core/tools/settings_reference.py'), '--check', '--compiler', str(compiler)]
    if launch:
        command.append('launch')
    with tempfile.TemporaryDirectory(prefix='hirsel-settings-config-') as config:
        env = dict(os.environ, XDG_CONFIG_HOME=config)
        if operator:
            runtime = build_executable(RUNTIME_PIC)
            command.extend(('operator', '--runtime', str(runtime)))
            # The bare driver links the probe with the prepared LLVM, not an installed toolchain's.
            env['LLVM_SYS_231_PREFIX'] = str(ROOT / 'tools/buck2/toolchains/llvm-files')
        return call(command, cwd=ROOT, env=env).returncode


def check_cases(cases):
    executable = build_executable(SYNTAX)
    status = 0
    for mode in ('foreign', 'signatures', 'source', 'data'):
        selected = [path for path, effective_mode in cases.items() if effective_mode == mode]
        if selected:
            flags = [] if mode == 'source' else [f'--{mode}']
            status = call([str(executable), '--check', *flags, *selected], cwd=ROOT).returncode or status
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
    attributes = json.loads(call(
        [str(BUCK2), 'uquery', query, '--output-attribute', 'crate_root', '--output-attribute', 'edition'],
        cwd=ROOT, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True).stdout)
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




def check_notices():
    """`tools/toolchain-dist/notices.py --check`: every declared shipped file has exactly one
    notice class, and each Linux host's committed record (`NOTICES.md`, `NOTICES-aarch64.md`) is
    what its configuration, Cargo.lock, native pins and retained texts derive. Hashing and
    rendering only, so a stale record fails here in milliseconds; the packaging gate
    (`//:gate-distribution-notices`) needs the whole toolchain built, and the link-graph and crate
    facts only Buck and Cargo can derive arrive with it."""
    return call([sys.executable, str(ROOT / 'tools/toolchain-dist/notices.py'), '--check'],
                cwd=ROOT).returncode == 0


def workspace_paths():
    return set(filter(None, git_output('ls-files', '--cached', '--others', '--exclude-standard', '-z').split('\0')))


def file_digest(path):
    try:
        link = os.readlink(path) if path.is_symlink() else None
        with open(path, 'rb') as source:
            mode = stat.S_IMODE(os.fstat(source.fileno()).st_mode)
            return (link, mode, hashlib.file_digest(source, 'sha256').hexdigest())
    except (FileNotFoundError, IsADirectoryError, NotADirectoryError):
        return ''


def file_identity(path, *, follow_symlinks=True):
    try:
        info = path.stat(follow_symlinks=follow_symlinks)
    except (FileNotFoundError, NotADirectoryError):
        return None
    return info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_ctime_ns


def tool_digests(paths, cache):
    result = {}
    for path in paths:
        resolved = path.resolve()
        identity = (resolved, file_identity(resolved), file_identity(path, follow_symlinks=False))
        previous, digest = cache.get(path, (None, None))
        if identity != previous:
            digest = file_digest(path)
            cache[path] = (identity, digest)
        result[str(path)] = (str(resolved), digest)
    return result


def environment(cache):
    """What every stage runs with besides the tracked files it reads: this script, the ignored
    build inputs, toolchain receipts and config projections that prepare.py writes, the
    execution configuration with the pool's worker fingerprint, Python, and the environment."""
    import generated

    files = [Path(__file__).resolve(), *(ROOT / name for name in generated.BUILD_INPUTS),
             ROOT / '.buckconfig.local', ROOT / 'tools/buck2/toolchains/rust-files/.hirsel-toolchain.json',
             *sorted((ROOT / 'tools/buck2/toolchains').glob('llvm-files*/.hirsel-llvm.json')),
             hcfg.projection_path(ROOT)]
    paths = (shutil.which(name) for name in ('bash', 'sh', 'git', 'cc', 'clang', 'ld', 'ar', 'nm',
                                           'bwrap', 'node', 'python3', 'cargo', 'rustc', 'rustfmt'))
    tools = [BUCK2, RUSTFMT, Path(sys.executable), *(Path(path) for path in paths if path),
             *BUCK2.parent.glob('buck2-*'), *(ROOT / '.buck2/prelude').rglob('*.bzl'),
             *(ROOT / 'tools/buck2/toolchains').glob('*/bin/*')]
    return {'python': sys.version, 'host': tuple(os.uname()), 'uid': os.getuid(),
            'files': {str(path): file_digest(path) for path in files},
            'tools': tool_digests(tools, cache), 'environment': dict(os.environ)}


class Reads:
    """A superset of what a stage reads from the tree: the Buck inputs of `targets` with the build
    graph that defines them, every path under `roots`, every path `match` accepts, and `paths`.
    `extra` names whatever else selects the stage's work, such as the files it was given."""

    def __init__(self, targets=(), roots=(), match=None, paths=(), extra=None):
        self.targets, self.roots, self.match, self.paths, self.extra = targets, roots, match, paths, extra

    def key(self, plan, stage, *, refresh=False):
        sources = plan.change.target_inputs(self.targets, refresh=refresh) if self.targets else set()
        selected = {path for path in workspace_paths()
                    if path in sources or any(under(path, root) for root in self.roots)
                    or (self.targets and build_graph(path)) or (self.match and self.match(path))}
        selected.update((*self.paths, *sources))
        record = {'stage': stage, 'environment': environment(plan.tool_cache), 'extra': self.extra,
                  'files': {path: file_digest(ROOT / path) for path in sorted(selected)}}
        return hashlib.sha256(json.dumps(record, sort_keys=True).encode()).hexdigest()


class Receipts:
    """Keys of stages that passed, newest last. Only a stage that ran to completion and passed is
    recorded: never a failure, a stage the budget stopped, or one that did not run."""

    def __init__(self):
        self.path = ROOT / RECEIPTS

    def load(self):
        try:
            receipts = json.loads(self.path.read_text())
        except (OSError, ValueError):
            return {}
        return ({name: keys for name, keys in receipts.items() if isinstance(keys, list)}
                if isinstance(receipts, dict) else {})

    def passed(self, stage, key):
        return key in self.load().get(stage, [])

    def record(self, stage, key):
        import generated

        receipts = self.load()
        receipts[stage] = [*(k for k in receipts.get(stage, []) if k != key), key][-RECEIPTS_PER_STAGE:]
        generated.write(self.path, json.dumps(receipts, sort_keys=True) + '\n')


class Plan:
    """One run: its mode, the change it checks, and the tree and environment its receipts key on."""

    def __init__(self, check, full_tree, heavy=False):
        self.check, self.full_tree = check, full_tree
        # Heavy stages build and test Buck targets; the local pre-land check leaves them to CI.
        self.heavy = check and (full_tree or heavy)
        self.changed_only = not full_tree
        self.change = Change(changed_paths() if self.changed_only else None)
        self.roots = None
        self.cases = None
        self.tool_cache = {}

    def rust_roots(self):
        if self.roots is None:
            self.roots = changed_rust_roots() if self.changed_only else rust_roots()
        return self.roots

    def case_modes(self):
        if self.cases is None:
            self.cases = case_modes(self.changed_only)
        return self.cases


def preflight(check):
    def run(_plan):
        timeout = BUDGET.remaining()
        if timeout is None:
            return int(not check())

        def expired(_signal, _frame):
            raise Exhausted

        handler = signal.signal(signal.SIGALRM, expired)
        try:
            signal.setitimer(signal.ITIMER_REAL, timeout)
            return int(not check())
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, handler)

    return run


def run_rustfmt(plan):
    flags = ['--check'] if plan.check else []
    if plan.changed_only:
        flags.extend(('--config', 'skip_children=true'))
    status = 0
    for edition, files in sorted(plan.rust_roots().items()):
        status = call([str(RUSTFMT), '--edition', edition, *flags, '--', *sorted(files)], cwd=ROOT).returncode or status
    return status


def script(path, *args):
    return lambda plan: call([sys.executable, str(ROOT / path), *args], cwd=ROOT).returncode


def corpus_applies(plan):
    return plan.change.paths is None or any(map(editor_corpus_input, plan.change.paths))


def release_archives_applies(plan):
    return bool(changed_paths(*RELEASE_ARCHIVE_INPUTS))


def run_release_archives(plan):
    return call([str(BUCK2), 'build', '--target-platforms', '//tools/buck2:release',
                 '--materializations', 'none', RELEASE_ARCHIVES], cwd=ROOT).returncode


def settings_selection(plan):
    """(launch, operator): which settings references the change can stale. A heavy run follows
    every Buck input of the launch settings; the local check only direct edits to their sources."""
    targets = (LAUNCH_SETTINGS,) if plan.heavy else ()
    return (plan.change.reads(targets, LAUNCH_SETTINGS_PATHS),
            bool(changed_paths(*settings_module().operator_inputs())))


def settings_reads(plan):
    paths = settings_module().operator_inputs()
    selected = settings_selection(plan)
    return Reads((LAUNCH_SETTINGS, COMPILER, RUNTIME_PIC), ('core/tools', 'tools/lib'),
                 paths=(*LAUNCH_SETTINGS_PATHS, *paths), extra=selected)


def cases_reads(plan):
    modes = plan.case_modes()
    return Reads((SYNTAX,), match=lambda path: Path(path).name == 'hirsel.hcfg',
                 paths=modes, extra=modes)


def compiler_metadata_applies(plan):
    """A heavy run follows every Buck input of the compiler; the local check only direct edits."""
    return plan.change.reads((COMPILER,) if plan.heavy else (), COMPILER_METADATA_PATHS)


# FORMAT runs in every mode; SOURCE and CHECK only under `--check`; HEAVY only under `--check` with
# `--heavy` or `--full-tree`. SOURCE stages read the tree and build nothing, so they run at once.
FORMAT, SOURCE, CHECK, HEAVY = 'format', 'source', 'check', 'heavy'


class Stage:
    def __init__(self, name, run, applies=lambda plan: True, reads=None, kind=CHECK):
        self.name, self.run, self.applies, self.reads, self.kind = name, run, applies, reads, kind

    def selected(self, plan):
        return self.kind == FORMAT or (plan.check and (self.kind != HEAVY or plan.heavy))


def source(name, run, applies=lambda plan: True):
    return Stage(name, run, applies, kind=SOURCE)


# Format and synchronize first: the runner census reads the generated build files. Then every source
# check at once, then the stages that build with Buck, one at a time.
STAGES = (
    Stage('rustfmt', run_rustfmt, lambda plan: bool(plan.rust_roots()), kind=FORMAT),
    Stage('build inputs', script('tools/buck2/sync.py', '--if-stale'), kind=FORMAT),
    source('file lengths', preflight(lambda: check_file_lengths(ROOT))),
    source('repo hygiene', preflight(lambda: check_repo_hygiene(ROOT))),
    source('spec narration', preflight(lambda: check_spec_narration(ROOT, blocking=True))),
    source('boundaries', preflight(lambda: check_boundaries(ROOT))),
    source('bug classes', preflight(lambda: check_bug_classes(ROOT))),
    source('developer environment', script('tools/check_env_vars.py')),
    source('unreachable rationale', script('tools/check_unreachable_rationale.py')),
    source('workflows', preflight(lambda: check_workflows(ROOT))),
    source('pool budgets', preflight(lambda: check_pool_budgets(ROOT))),
    source('notices', preflight(lambda: check_notices())),
    source('doc references', script('tools/check_doc_refs.py')),
    source('skill primer', script('tools/skill_primer.py', '--check')),
    source('doc gate', script('tools/doc_gate.py')),
    source('ci reach', preflight(lambda: check_ci_reach(ROOT))),
    source('target', lambda plan: preflight(lambda: check_target(ROOT, paths=plan.change.paths))(plan)),
    source('runners', preflight(lambda: check_runners(ROOT))),
    source('editor corpus', script('editors/tree-sitter-hirsel/check-local'), corpus_applies),
    Stage('apple check', lambda plan: call(apple_check.command(), cwd=ROOT).returncode, lambda plan: apple_check.rust_changed(),
          lambda plan: Reads((APPLE_CHECK,), paths=('tools/apple_check.py',)), HEAVY),
    Stage('darwin import law', lambda plan: check_darwin_import_law(), lambda plan: darwin_import_changed(plan.change),
          lambda plan: Reads((DARWIN_IMPORT_LAW,), DARWIN_GRAPH_ROOTS), HEAVY),
    Stage('openat2 suite', lambda plan: call([str(BUCK2), 'test', '-j4', OPENAT2_SUITE], cwd=ROOT).returncode,
          lambda plan: plan.change.reads((OPENAT2_SUITE,)), lambda plan: Reads((OPENAT2_SUITE,)), HEAVY),
    Stage('release archives', run_release_archives, release_archives_applies,
          lambda plan: Reads((RELEASE_ARCHIVES,)), HEAVY),
    Stage('settings reference', lambda plan: check_settings_reference(*settings_selection(plan)),
          lambda plan: any(settings_selection(plan)), settings_reads),
    Stage('compiler metadata', lambda plan: check_compiler_metadata(), compiler_metadata_applies,
          lambda plan: Reads((COMPILER,), COMPILER_METADATA_PATHS)),
    Stage('cases', lambda plan: check_cases(plan.case_modes()), lambda plan: bool(plan.case_modes()), cases_reads),
)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--check', action='store_true', help='Check; change nothing.')
    parser.add_argument('--full-tree', action='store_true',
                        help='Format or check every target, not only the change; with --check, implies --heavy.')
    parser.add_argument('--heavy', action='store_true',
                        help='With --check, also run the Buck build and test stages the local check leaves to CI.')
    parser.add_argument('--budget', type=float, metavar='SECONDS',
                        help='Fail as incomplete when the stages cannot finish within SECONDS.')
    parser.add_argument('--darwin-import-law', action='store_true', help='Run only the Darwin archive import law.')
    args = parser.parse_args()
    if args.budget is not None and (not math.isfinite(args.budget) or args.budget <= 0):
        parser.error('--budget must be a positive, finite number of seconds')
    if args.heavy and not args.check:
        parser.error('--heavy needs --check')
    global BUDGET
    BUDGET = Budget(args.budget)
    try:
        if args.darwin_import_law:
            status = check_darwin_import_law()
            BUDGET.remaining()
        else:
            status = run(Plan(args.check, args.full_tree, args.heavy), args.budget)
    except Exhausted:
        where = 'darwin import law' if args.darwin_import_law else 'stage selection'
        print(f'fmt: budget of {args.budget:g}s exhausted during {where}', flush=True)
        status = INCOMPLETE
    print(f'fmt: {"incomplete" if status == INCOMPLETE else "fail" if status else "pass"}', flush=True)
    return status


def run(plan, budget):
    started = time.monotonic()
    receipts = Receipts() if plan.check else None
    results = []
    index = 0
    while index < len(STAGES):
        if STAGES[index].kind == SOURCE:
            end = index
            while end < len(STAGES) and STAGES[end].kind == SOURCE:
                end += 1
            status = run_sources(plan, STAGES[index:end], STAGES[end:], results, budget)
            index = end
        else:
            status = run_stage(plan, STAGES[index], STAGES[index + 1:], receipts, results, budget)
            index += 1
        if status:
            return status
    print(f'fmt: every stage passed in {time.monotonic() - started:.1f}s', flush=True)
    return 0


def exhausted(budget, running, spent, results, later):
    print(f'fmt: budget of {budget:g}s exhausted during {", ".join(running)} (stopped after {spent:.1f}s); '
          f'completed: {", ".join(results) or "none"}; not run: {", ".join(stage.name for stage in later) or "none"}',
          flush=True)
    return INCOMPLETE


def run_stage(plan, stage, later, receipts, results, budget):
    began = time.monotonic()
    try:
        BUDGET.remaining()
        if not stage.selected(plan) or not stage.applies(plan):
            BUDGET.remaining()
            return 0
        reads = stage.reads(plan) if receipts and stage.reads else None
        key = reads.key(plan, stage.name) if reads else None
        BUDGET.remaining()
        if key and receipts.passed(stage.name, key):
            results.append(f'{stage.name} (receipt)')
            print(f'fmt: {stage.name}: passed before with these exact inputs in '
                  f'{time.monotonic() - began:.1f}s (receipt lookup)', flush=True)
            return 0
        status = stage.run(plan)
        BUDGET.remaining()
        if not status and key:
            if key != reads.key(plan, stage.name, refresh=True):
                print(f'fmt: {stage.name}: inputs changed during the check, run fmt again', flush=True)
                return INCOMPLETE
            BUDGET.remaining()
            receipts.record(stage.name, key)
    except Exhausted:
        return exhausted(budget, [stage.name], time.monotonic() - began, results, later)
    except subprocess.CalledProcessError as error:
        status = error.returncode or 1
    except hcfg.ProjectionUnavailable as error:
        print(f'fmt: {error}', file=sys.stderr)
        status = 1
    spent = time.monotonic() - began
    print(f'fmt: {stage.name}: {"fail" if status else "pass"} in {spent:.1f}s', flush=True)
    if not status:
        results.append(f'{stage.name} {spent:.1f}s')
    return status


def source_child(stage, plan, output, results):
    """One source stage in a forked child, its output and its subprocesses' into `output`. Sends
    (status, exhausted, seconds); the child enforces the budget itself."""
    os.dup2(output, 1)
    os.dup2(output, 2)
    sys.stdout = sys.stderr = open(output, 'w', buffering=1, errors='replace', closefd=False)
    began = time.monotonic()
    stopped = False
    try:
        status = stage.run(plan)
    except Exhausted:
        status, stopped = INCOMPLETE, True
    except subprocess.CalledProcessError as error:
        status = error.returncode or 1
    except hcfg.ProjectionUnavailable as error:
        print(f'fmt: {error}')
        status = 1
    except Exception:
        traceback.print_exc()
        status = 1
    sys.stdout.flush()
    results.send((status, stopped, time.monotonic() - began))


def run_sources(plan, stages, later, results, budget):
    """Run the source stages at once, then report each in order with its output. Every red is
    reported; the first decides the status."""
    began = time.monotonic()
    try:
        BUDGET.remaining()
        selected = [stage for stage in stages if stage.selected(plan) and stage.applies(plan)]
    except Exhausted:
        return exhausted(budget, [stage.name for stage in stages], time.monotonic() - began, results, later)
    context = multiprocessing.get_context('fork')
    sys.stdout.flush()
    sys.stderr.flush()
    children = []
    for stage in selected:
        output = tempfile.TemporaryFile()
        receive, send = context.Pipe(duplex=False)
        child = context.Process(target=source_child, args=(stage, plan, output.fileno(), send))
        child.start()
        send.close()
        children.append((stage, child, receive, output))
    status, stopped = 0, []
    for stage, child, receive, output in children:
        try:
            code, budget_ran_out, spent = receive.recv()
        except EOFError:
            code, budget_ran_out, spent = None, False, time.monotonic() - began
        child.join()
        if code is None:
            code = child.exitcode or 1
        with output:
            output.seek(0)
            sys.stdout.write(output.read().decode(errors='replace'))
        if budget_ran_out:
            stopped.append(stage.name)
            continue
        print(f'fmt: {stage.name}: {"fail" if code else "pass"} in {spent:.1f}s', flush=True)
        if code:
            status = status or code
        else:
            results.append(f'{stage.name} {spent:.1f}s')
    if stopped:
        return exhausted(budget, stopped, time.monotonic() - began, results, later)
    return status


if __name__ == '__main__':
    sys.exit(main())
