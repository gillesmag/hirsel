#!/usr/bin/env python3
"""Run the store package's tests and the store's S1 laws, on each selected engine.

Natively, `hirsel test core/programs/store` runs every test of the package under
the run configuration its manifest declares (PROG-4). What it cannot express
stays here: the evaluator laws, the checker's refusal controls, and
follow_schedules across 32 seeded schedules, which links a scheduling observer
through --cc.
"""
import argparse
import hashlib
import json
import os
import sys
from pathlib import Path
import shutil
import tempfile

try:
    from tools.lib import hcfg
except ModuleNotFoundError:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
    from tools.lib import hcfg

from case_progress import run_case
from std_native import ROOT, Evaluator, library_sources


BYTE_LAWS = ('refused_reply', 'directory_overwrite_images',
             'model', 'snapshots', 'reads_ranges', 'call_info', 'resident', 'foreign', 'frames', 'follow', 'node_ids',
             'typed_indexes', 'schema_numbers', 'catalog_invalid', 'index_refusal', 'put_validation',
             'typed_foreign', 'drop_recreate', 'typed_resident', 'typed_model', 'close_follow', 'abort_budget',
             'look', 'look_faults', 'changes', 'shared_changes', 'changes_identity', 'info_mut', 'changes_rewritten_equal',
             'assembly_indexed_recreate', 'read_liveness', 'overwrite_account', 'index_writes', 'read_cover', 'read_spans', 'range_prefix', 'published_value',
             'frame_size', 'stored_size', 'shared_payload_copy', 'branches', 'pin_settle',
             'fork_shared_head', 'fork_old_snapshot', 'fork_settle', 'pinned_delete', 'step_bounds',
             'streams', 'request_digest', 'keyset_pages')


# Measured on 100,000 overwrites with every resident-account check, plus 25% rounded up.
INSTRUCTION_ALLOWANCES = {'overwrite_account': 2_938_057_059}  # measured 2_350_445_647


# package_content::TOOLCHAIN in hirsel-core-driver, std aside.
TOOLCHAIN_PACKAGES = {'store', 'doc', 'runner', 'lease_directory', 'replay', 'platform', 'search', 'mcp', 'cli'}


def _decode_vendored(path, expected_hex):
    """Decode one `core/vendor/<2>/<62>` canonical content `C` file after checking its root."""
    data = path.read_bytes()
    domain = b'hirsel.library-root.v1'
    h = hashlib.sha256()
    h.update(len(domain).to_bytes(8, 'little'))
    h.update(domain)
    h.update(len(data).to_bytes(8, 'little'))
    h.update(data)
    if h.hexdigest() != expected_hex:
        raise ValueError(f'{path}: vendored copy does not match sha256:{expected_hex}')
    at = 0
    n = len(data)

    def read_num():
        nonlocal at
        val = 0
        shift = 0
        while True:
            b = data[at]
            at += 1
            val |= (b & 0x7f) << shift
            if (b & 0x80) == 0:
                return val
            shift += 7

    def read_frame():
        nonlocal at
        length = read_num()
        out = data[at:at + length]
        at += length
        return out

    def read_text():
        return read_frame().decode('utf-8')

    def read_module():
        return [read_text() for _ in range(read_num())]

    if (version := read_num()) != 7:
        raise ValueError(f'{path}: unknown version {version}; publisher must repack')
    _min = (read_num(), read_num(), read_num())
    name = read_text()
    major = read_num()
    _minor = read_num()
    _patch = read_num()
    _pre = read_text()
    _charge = read_text()
    comptime = {name: read_num() for name in ('steps', 'bytes', 'activations', 'package_steps')}
    deps = []
    for _ in range(read_num()):
        _alias = read_text()
        dep_name = read_text()
        dep_major = read_num()
        kind = read_num()
        dep_root = None
        if kind == 1:
            dep_root = 'sha256:' + data[at:at + 32].hex()
            at += 32
        elif kind == 2:
            dep_root = 'sha256:' + data[at:at + 32].hex()
            at += 32
            _ = (read_num(), read_num())
        deps.append((dep_name, dep_major, dep_root))
    files = []
    for _ in range(read_num()):
        rel = read_text()
        mod = read_module()
        body = read_frame()
        files.append((rel, mod, body))
    # The source corpus ends at item 6. Foreign artifacts and assets are opaque here.
    assert at <= n
    return name, major, comptime, deps, files


def _vendored_corpus(root, hex_digest):
    """The corpus package of one `core/vendor` copy, its files written under
    .buck2/vendor-sources/<digest>, and the roots of the pins it binds."""
    blob = root / 'core/vendor' / hex_digest[:2] / hex_digest[2:]
    name, major, comptime, deps, files = _decode_vendored(blob, hex_digest)
    dest_root = root / '.buck2/vendor-sources' / hex_digest
    sources = []
    for rel, mod, body in files:
        dest = dest_root / rel
        if not dest.is_file() or dest.read_bytes() != body:
            dest.parent.mkdir(parents=True, exist_ok=True)
            tmp = dest.with_suffix(dest.suffix + f'.{os.getpid()}.tmp')
            tmp.write_bytes(body)
            os.replace(tmp, dest)
        sources.append({'file': str(dest), 'modules': mod, 'signatures': False})
    package = {
        'package': {'name': name, 'version': str(major)},
        'comptime': comptime,
        'dependencies': [{'name': 'core', 'version': '1'}] +
                        [{'name': dep_name, 'version': str(dep_major)}
                         for dep_name, dep_major, _ in deps],
        'sources': sources,
        'toolchain': False,
    }
    return package, [dep_root for _, _, dep_root in deps]


def vendored_package(root, name):
    """The corpus package of the copy of `name` that core/vendor holds, for a source outside
    core/programs that uses a pinned package; refuses unless exactly one copy is vendored."""
    found = []
    for shard in sorted((root / 'core/vendor').iterdir()):
        if not shard.is_dir():
            continue
        for entry in sorted(shard.iterdir()):
            package, _ = _vendored_corpus(root, shard.name + entry.name)
            if package['package']['name'] == name:
                found.append(package)
    if len(found) != 1:
        raise ValueError(f'core/vendor holds {len(found)} copies of {name}; expected one')
    return found[0]


def inputs(root, tests=False, package='store', with_tests=(), compiler=None):
    """Core, std and a package of core/programs with the program packages it binds by path
    or vendored pin, each before the packages that bind it, the selected package last;
    `tests` adds the selected package's test sources, and `with_tests` names the bound
    packages whose test sources are added too. `package` names the directory (store,
    runner, platform, store-crash)."""
    packages = []
    for name in ('core', 'std'):
        packages.append({
            'package': {'name': name, 'version': '1'},
            'comptime': {} if name == 'core' else hcfg.package(root / 'core/std', compiler)['comptime'],
            'dependencies': [] if name == 'core' else [{'name': 'core', 'version': '1'}],
            'sources': library_sources(root / 'core' / name, name == 'core', compiler=compiler)})
    placed = set()
    placed_roots = set()

    def place_vendored(root_ref):
        hex_digest = root_ref.removeprefix('sha256:')
        if hex_digest in placed_roots:
            return
        placed_roots.add(hex_digest)
        package, deps = _vendored_corpus(root, hex_digest)
        for dep_root in deps:
            if dep_root is not None:
                place_vendored(dep_root)
        packages.append(package)

    def place(directory, selected):
        if directory in placed:
            return
        placed.add(directory)
        manifest = hcfg.package(directory, compiler)
        for dep in manifest['dependencies'].values():
            if 'path' in dep:
                place((directory / dep['path']).resolve(), False)
            elif 'root' in dep:
                place_vendored(dep['root'])
        listed = dict(manifest['sources'])
        if (tests and selected) or manifest['name'] in with_tests:
            listed.update(manifest.get('tests', {}).get('sources', {}))
        # A CorpusManifest binds a dependency by package, and its source names that
        # package by the last `/` component; it carries no hcfg aliases.
        for alias, dep in manifest['dependencies'].items():
            if alias != dep['package'].rsplit('/', 1)[-1]:
                raise ValueError(f"{manifest['name']}: --inputs cannot carry alias {alias} for {dep['package']}")
        packages.append({
            'package': {'name': manifest['name'], 'version': str(manifest['version'].split('.')[0])},
            'comptime': manifest['comptime'],
            'dependencies': [{'name': 'core', 'version': '1'}] +
                            [{'name': dep['package'], 'version': str(dep['major'])}
                             for dep in manifest['dependencies'].values()],
            'sources': [{'file': str(directory / file), 'modules': module.split('.'), 'signatures': False}
                        for file, module in listed.items()],
            # These are the toolchain's own package sources, which the installed toolchain
            # supplies: only a package so marked is the toolchain's runner (launch.md).
            'toolchain': manifest['name'] in TOOLCHAIN_PACKAGES,
        })

    place((root / 'core/programs' / package).resolve(), True)
    return {'core': {'name': 'core', 'version': '1'}, 'packages': packages}


def runner_inputs(root):
    """The runner package with its test sources, over the store package with its own:
    the runner laws bind store law helpers."""
    return inputs(root, tests=True, package='runner', with_tests=('store',))


def crash_inputs(root):
    """The store_crash package over the store and runner packages with their test sources,
    which hold the crash harnesses' laws and entries."""
    return inputs(root, package='store-crash', with_tests=('store', 'runner'))


def runner_manifest(root, work, name, runner=None, extra=(), crash=False):
    m = crash_inputs(root) if crash else runner_inputs(root)
    sources = next(p for p in m['packages'] if p['package']['name'] == 'runner')['sources']
    if runner is not None:
        for s in sources:
            if s['file'].endswith('/runner.hirsel'):
                s['file'] = str(runner)
    for path, module in extra:
        m['packages'][-1]['sources'].append(dict(file=str(path), modules=[module], signatures=False))
    out = work / (name + '.json')
    out.write_text(json.dumps(m))
    return out


def split_entry(entry):
    """Split `<package>@<version>/<module>.../<function>` into its parts. A
    registry-qualified package name (`hirsel.ai/store_crash`) has slashes of its
    own: the package ends at the segment carrying `@<version>`."""
    segments = entry.split('/')
    at = next(i for i, segment in enumerate(segments) if '@' in segment)
    name, version = '/'.join(segments[:at + 1]).rsplit('@', 1)
    *modules, function = segments[at + 1:]
    return name, version, modules, function


def place_fixture(work, corpus, entry, exports=None):
    """Materialize the law's chosen sources as a named workspace for a Place build."""
    package_name, _, modules, function = split_entry(entry)
    module = '.'.join(modules)
    packages = corpus['packages']
    paths = {p['package']['name']: p['package']['name'].rsplit('/', 1)[-1]
             for p in packages if p['package']['name'] not in ('core', 'std')}
    libraries = work / 'libraries'
    libraries.mkdir(parents=True)
    programs = libraries / 'programs'
    programs.mkdir()
    # The corpus already says which package roots the fixture trusts. Moving
    # to package manifests keeps the same corpus package identities and sources.
    hcfg.workspace(programs, paths.values())
    for package in packages:
        name = package['package']['name']
        sources = package['sources']
        if name == 'core':
            for row in sources:
                destination = (libraries / name).joinpath(*row['modules']).with_suffix('.hirsel')
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(row['file'], destination)
            continue
        directory = libraries / 'std' if name == 'std' else programs / paths[name]
        directory.mkdir()
        source_rows = []
        for row in sources:
            source = Path(row['file'])
            filename = row['package_path'] if name == 'std' else source.name
            if name != 'std' and (directory / filename).exists():
                filename = f'{len(source_rows)}-{filename}'
            (directory / filename).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, directory / filename)
            source_rows.append(f'({json.dumps(filename)}, {json.dumps(".".join(row["modules"]))})')
        # Raw compiler inputs had no dependency authority policy. This test
        # workspace gives the same capabilities under explicit Path bindings.
        authority = '[Args, Compiler, Clock, Random, Tasks, Stdin, Stdout, Stderr, Dir, Net, Exec, Foreign, Secret, Cred, Env, Process, Places, Telemetry]'
        dependencies = []
        for dependency in package['dependencies']:
            dep = dependency['name']
            major = dependency['version']
            if dep == 'core':
                continue
            if dep == 'std':
                dependencies.append('("std", Toolchain(package: "std", major: 1, authority: []))')
            else:
                alias = paths[dep]
                dependencies.append(f'("{alias}", Path(package: "{dep}", major: {major}, '
                                    f'path: "../{alias}", authority: {authority}))')
        fields = ''
        if name == package_name:
            if exports is None:
                declared = hcfg.package(Path(sources[0]['file']).parent)['program']['exports']
                exports = [(label, hcfg.option(row['module']) or 'main', row['function'])
                           for label, row in declared if row['role']['case'] == 'Replay']
            rows = ', '.join(f'("{label}", Export(role: Replay, module: Some("{mod}"), function: "{fn}"))'
                             for label, mod, fn in exports)
            fields = (f'program: Some(Program(module: Some("{module}"), function: Some("{function}"),'
                      f' exports: Some([{rows}]))),')
        tag = package['package']['version']
        # MIN-1: a scoped or local package declares a minimum; a bare name is a toolchain package's and declares none.
        minimum = ' min_hirsel: "0.4.4",' if '/' in name else ''
        (directory / 'hirsel.hcfg').write_text(
            f'pkg_v1.Package(name: "{name}", version: "{tag}.0.0",{minimum} charge: ChargeV1,\n'
            f'    sources: [{", ".join(source_rows)}],\n'
            f'    dependencies: [{", ".join(dependencies)}],\n'
            f'    {fields}\n)\n')
    return [str(programs / paths[package_name]), '--libraries', str(libraries)]


DEPENDENT_CONTROLS = ('journal_input_refused', 'holder_table_refused', 'declare_state_refused',
                      'pack_disk_state_refused', 'pager_state_refused', 'disk_pager_state_refused',
                      'record_retention_refused', 'dir_journal_state_refused',
                      'history_register_refused', 'history_locator_refused', 'history_open_base_refused',
                      'history_pack_stream_refused', 'prepared_register_head_refused',
                      'prepared_capture_state_refused', 'capture_lock_refused', 'capture_packs_refused',
                      'stream_settle_view_refused', 'stream_follow_material_refused',
                      'stream_hold_guard_refused', 'stream_claim_machine_refused',
                      'issued_register_head_refused', 'object_writer_state_refused',
                      'object_worker_open_refused', 'object_cut_published_refused',
                      'object_journal_start_refused', 'object_journal_session_refused',
                      'index_owner_refused', 'index_bindings_refused', 'index_registry_refused',
                      'index_registration_refused', 'registered_index_refused',
                      'reader_state_refused', 'read_only_state_refused', 'entry_cursor_refused',
                      'i8_row_escape_refused', 'tx_state_refused', 'transfer_state_refused', 'index_walk_refused')
CHECKER_CONTROLS = ('look_put_refused', 'look_info_refused', 'index_rows_escape_refused',
                    'index_rows_write_refused', 'completion_unreachable',
                    'view_tx_write_refused', *DEPENDENT_CONTROLS)


def checker_controls(root, compiler, work, controls=CHECKER_CONTROLS):
    rows = []
    for control in controls:
        negative = inputs(root)
        source = dict(
            file=str(root / ('core/programs/store/' + control + '.hirsel')),
            modules=[control], signatures=False)
        if control in DEPENDENT_CONTROLS:
            dependencies = ['core', 'store']
            if control == 'history_pack_stream_refused':
                dependencies.append('std')
            if control in ('history_register_refused', 'stream_settle_view_refused',
                           'stream_hold_guard_refused', 'issued_register_head_refused'):
                dependencies.append('hirsel.ai/s3')
            negative['packages'].append({
                'package': {'name': control, 'version': '1'},
                'dependencies': [{'name': name, 'version': '1'} for name in dependencies],
                'sources': [source],
            })
        else:
            negative['packages'][-1]['sources'].append(source)
        rejected = work / (control + '.json')
        rejected.write_text(json.dumps(negative))
        result = run_case(control, 'checker', [str(compiler), 'check', '--inputs', str(rejected),
                                 '--source-core', '--source-std', '--store', str(work / control),
                                 '--json'], capture_output=True, text=True)
        envelope = json.loads(result.stdout)
        report = envelope['result']
        diags = envelope.get('diagnostics', [])
        ds = [d for d in diags if d.get('kind') == 'refusal']
        expected = {
            'completion_unreachable': [('PROG-2', '`store@1/store/Completion` is private or opaque')],
            'journal_input_refused': [('PROG-2', '`store@1/format/JournalInput` is private or opaque')],
            'holder_table_refused': [('PROG-2', '`store@1/pages/HolderTable` is private or opaque')],
            'pack_disk_state_refused': [('PROG-2', '`store@1/manifest/PackDiskState` is private or opaque')],
            'pager_state_refused': [('PROG-2', '`store@1/pager/PagerState` is private or opaque')],
            'disk_pager_state_refused': [('PROG-2', '`store@1/pager/DiskPagerState` is private or opaque')],
            'record_retention_refused': [('PROG-2', '`store@1/journal/RecordRetention` is private or opaque')],
            'dir_journal_state_refused': [('PROG-2', '`store@1/journal/DirJournalState` is private or opaque')],
            'history_register_refused': [('PROG-2', '`store@1/history/HistoryRegister` is private or opaque')],
            'history_locator_refused': [('PROG-2', '`store@1/history/HistoryLocator` is private or opaque')],
            'history_open_base_refused': [('PROG-2', '`store@1/history/HistoryOpenBase` is private or opaque')],
            'history_pack_stream_refused': [('PROG-2', '`store@1/history/HistoryPackStream` is private or opaque')],
            'prepared_register_head_refused': [('PROG-2', '`store@1/history/PreparedRegisterHead` is private or opaque')],
            'prepared_capture_state_refused': [('PROG-2', '`store@1/capture/PreparedState` is private or opaque')],
            'capture_lock_refused': [('PROG-2', '`store@1/capture/CaptureLock` is private or opaque')],
            'capture_packs_refused': [('PROG-2', '`store@1/capture/CapturePacks` is private or opaque')],
            'stream_settle_view_refused': [('PROG-2', '`store@1/host_stream/SettleView` is private or opaque')],
            'stream_follow_material_refused': [('PROG-2', '`store@1/host_stream/StreamFollowMaterial` is private or opaque')],
            'stream_hold_guard_refused': [('PROG-2', '`store@1/host_stream/HoldGuard` is private or opaque')],
            'stream_claim_machine_refused': [('PROG-2', '`store@1/host_stream/ClaimMachine` is private or opaque')],
            'issued_register_head_refused': [('PROG-2', '`store@1/history/IssuedRegisterHead` is private or opaque')],
            'object_writer_state_refused': [('PROG-2', '`store@1/object_writer/ObjectWriterState` is private or opaque')],
            'object_worker_open_refused': [('PROG-2', '`store@1/object_writer/ObjectWorkerOpen` is private or opaque')],
            'object_cut_published_refused': [('PROG-2', '`store@1/object_writer/PublishedCut` is private or opaque')],
            'object_journal_start_refused': [('PROG-2', '`store@1/object_writer/ObjectJournalStart` is private or opaque')],
            'object_journal_session_refused': [('PROG-2', '`store@1/object_writer/ObjectJournalSession` is private or opaque')],
            'index_owner_refused': [('PROG-2', '`store@1/indexes/IndexOwner` is private or opaque')],
            'index_bindings_refused': [('PROG-2', '`store@1/indexes/IndexBindings` is private or opaque')],
            'index_registry_refused': [('PROG-2', '`store@1/indexes/IndexRegistry` is private or opaque')],
            'index_registration_refused': [('PROG-2', '`store@1/indexes/IndexRegistration` is private or opaque')],
            'registered_index_refused': [('PROG-2', '`store@1/indexes/RegisteredIndex` is private or opaque')],
            'reader_state_refused': [('PROG-2', '`store@1/read/ReaderState` is private or opaque')],
            'tx_state_refused': [('PROG-2', '`store@1/txn/TxState` is private or opaque')],
            'transfer_state_refused': [('PROG-2', '`store@1/transfer/TransferState` is private or opaque')],
            'index_walk_refused': [('PROG-2', '`store@1/maintenance/IndexWalk` is private or opaque')],
            'read_only_state_refused': [('PROG-2', '`store@1/read/ReadOnlyState` is private or opaque')],
            'entry_cursor_refused': [('PROG-2', '`store@1/read/EntryCursor` is private or opaque')],
            'i8_row_escape_refused': [('LANG-13', 'scoped[view] fn results with anchors are reserved')],
            'declare_state_refused': [('PROG-2', '`store@1/catalog/DeclareState` is private or opaque')],
            'index_rows_escape_refused': [('LANG-13', 'scoped[view] fn results with anchors are reserved')],
            'index_rows_write_refused': [('OWN-10', '`tx` is viewed')],
            'view_tx_write_refused': [('OWN-10', '`tx` is viewed')],
            'look_info_refused': [('OWN-5', '`tx` is not writable'),
                                  ('PROG-2', '`Tx` is opaque outside its module'),
                                  ('PROG-2', '`RequestDigest` is opaque outside its module'),
                                  ('PROG-2', '`RequestDigest` is opaque outside its module')],
        }.get(control, [('OWN-5', '`tx` is not writable')])
        actual = [(d.get('rule'), d.get('message')) for d in ds]
        good = (result.returncode == 1 and report.get('accepted') is False
                and sorted(actual) == sorted(expected)
                and not any(d.get('kind') in ('gap', 'resource') for d in diags))
        rows.append(dict(engine='checker', law=control, passed=good, result=report))
        if (work / control).is_dir():
            shutil.rmtree(work / control)
        print(f'checker {control}: {"PASS" if good else "FAIL"}', flush=True)
    return rows


S1_EVAL_SHARDS = 8
S1_NATIVE_SHARDS = 16
# The optimized durability paths the primary graph keeps (`--smoke`); the full optimized package runs
# nightly (S&R, SENTINEL-LEVERS-5372). Each is a path where an optimizer bug loses acknowledged data.
RELEASE_SMOKE = (
    'store@1/store/projector_survives_power_cut_in_merge_and_retire',  # O5 cut mid merge and retire
    'store@1/store/tend_cut_survives_power_cut_with_commits_between_quanta',  # O5 commits between tended-cut quanta
    'store@1/store/test_la5_backup_fresh_child',  # restore END-first and two-fault law (5f5e907e)
    'store@1/store/disk_test_manifest_dual_slot_rot_recovery',  # MANIFEST.a/.b slot select (80d7d145)
    'store@1/store/test_crash_arm_second_branch_after_rename',  # branch recovery across a cut's rename
)


def parse_eval_shard(spec):
    parts = spec.split('/')
    if len(parts) != 2 or not all(p.isdigit() for p in parts):
        raise argparse.ArgumentTypeError(f'expected I/N shard spec, got {spec!r}')
    index, total = int(parts[0]), int(parts[1])
    if total < 1 or not 1 <= index <= total:
        raise argparse.ArgumentTypeError(f'shard index must be in 1..{total}, got {index}')
    return index, total


def eval_shard_laws(index, total):
    return BYTE_LAWS[index - 1::total]


def native_shard_definitions(report, index, total):
    body = report['result'] if report.get('v') == 2 else report
    definitions = sorted({row['definition'] for row in body['tests']})
    return definitions[index - 1::total]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--root', type=Path, default=ROOT)
    p.add_argument('--compiler', type=Path)
    p.add_argument('--evaluator', type=Path)
    p.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    p.add_argument('--schedule-runtime', type=Path, default=os.environ.get('HIRSEL_STD_SCHEDULE_RUNTIME'))
    p.add_argument('--cc', type=Path)
    p.add_argument('--backend', action='append', choices=['evaluator', 'cranelift', 'llvm', 'llvm-release'])
    p.add_argument('--no-checker', action='store_true', help='skip checker_controls when covered by another target')
    p.add_argument('--checker-only', action='store_true', help='run only checker_controls')
    p.add_argument('--eval-shard', type=parse_eval_shard, help='run 1-based shard I/N of evaluator BYTE_LAWS')
    native_mode = p.add_mutually_exclusive_group()
    native_mode.add_argument('--native-shard', type=parse_eval_shard)
    native_mode.add_argument('--schedules-only', action='store_true')
    native_mode.add_argument('--smoke', action='store_true', help='run only RELEASE_SMOKE, without schedules')
    p.add_argument('--report', type=Path)
    p.add_argument('--test-threads', type=int, choices=[1], default=1)
    args = p.parse_args()
    engines = () if args.checker_only else (args.backend or ['evaluator', 'cranelift', 'llvm', 'llvm-release'])
    if (args.native_shard or args.schedules_only or args.smoke) and (len(engines) != 1 or 'evaluator' in engines):
        p.error('select one native backend for --native-shard, --schedules-only or --smoke')
    if not os.environ.get('HIRSEL_CONFIG_EXPORTER'):
        p.error('Store S1 requires HIRSEL_CONFIG_EXPORTER from the test inputs')
    rows = []
    with tempfile.TemporaryDirectory(prefix='hirsel-store-laws-') as tmp:
        work = Path(tmp)
        manifest = work / 'inputs.json'
        manifest.write_text(json.dumps(inputs(args.root.resolve(), tests=True)))
        if args.compiler is not None and not args.no_checker:
            rows.extend(checker_controls(args.root.resolve(), args.compiler.resolve(), work))
        for engine in engines:
            if engine == 'evaluator':
                if args.evaluator is None:
                    p.error('evaluator backend requires --evaluator')
                laws = eval_shard_laws(*args.eval_shard) if args.eval_shard else BYTE_LAWS
                with Evaluator(args.evaluator.resolve()) as evaluator:
                    for name in laws:
                        result = evaluator.evaluate(manifest, 'store@1/store/law_' + name,
                                                    instructions=INSTRUCTION_ALLOWANCES.get(name))
                        try:
                            report = json.loads(result.stdout)
                        except ValueError:
                            report = {'stdout': result.stdout.decode(errors='replace'), 'stderr': result.stderr.decode(errors='replace')}
                        good = result.returncode == 0 and report.get('outcome') == {'kind': 'returned', 'values': [1]}
                        rows.append(dict(engine=engine, law=name, passed=good, result=report))
                        print(f'{engine} {name}: {"PASS" if good else "FAIL"}; admitted={report.get("used")}'
                              + (f'; {report.get("error")}' if not good else ''), flush=True)
            else:
                if args.compiler is None or args.runtime is None:
                    p.error('native backends require --compiler and --runtime')
                package = [str(args.compiler.resolve()), 'test', str(args.root.resolve() / 'core/programs/store'),
                           '--libraries', str(args.root.resolve() / 'core'), '--source-core', '--source-std',
                           '--backend', 'llvm' if engine == 'llvm-release' else engine,
                           '--store', str(work / engine), '--json']
                if engine == 'llvm-release':
                    package.append('--release')
                if args.cc:
                    package += ['--cc', str(args.cc.resolve())]
                if not args.schedules_only:
                    selected = None
                    test_command = [*package, '--runtime', str(args.runtime.resolve())]
                    if args.native_shard:
                        listed = run_case('list Store tests', engine, [*test_command, '--list'],
                                          check=True, capture_output=True, text=True)
                        selected = native_shard_definitions(json.loads(listed.stdout), *args.native_shard)
                        if not selected:
                            raise ValueError(f'empty Store native shard {args.native_shard}')
                    elif args.smoke:
                        selected = list(RELEASE_SMOKE)
                    for definition in selected or ():
                        test_command.extend(['--exact', definition])
                    result = run_case('store package', engine, test_command, capture_output=True, text=True)
                    try:
                        report = json.loads(result.stdout)
                        if isinstance(report, dict) and report.get('v') == 2 and isinstance(report.get('result'), dict):
                            report = report['result']
                    except ValueError:
                        report = {'stdout': result.stdout, 'stderr': result.stderr}
                    tests = report.get('tests', [])
                    good = result.returncode == 0 and report.get('passed') is True
                    if selected is not None:
                        native_definitions = {
                            test.get('definition') for test in tests if test.get('refusal') is not True
                        }
                        good = good and native_definitions == set(selected)
                    rows.append(dict(engine=engine, passed=good, result=report))
                    print(f'{engine}: {sum(bool(t.get("passed")) for t in tests)}/{len(tests)} passed', flush=True)
                if args.native_shard or args.smoke:
                    continue
                # Only the concurrent law runs under seeded scheduling. Repeating
                # the serial laws would have no alternative event streams.
                from store_crash_tests import fixture_compiler, qualify_fixture_image, run_fixture

                if args.schedule_runtime is None:
                    p.error('follow_schedules requires its private schedule runtime')
                compiler = fixture_compiler(work / 'fault-install', args.runtime)
                output = work / f'{engine}-schedule-images'
                scheduled = [*package[1:], '--runtime', str(args.schedule_runtime.resolve()),
                             '--filter', 'store@1/store/follow_schedules', '-o', str(output)]
                if '--cc' in scheduled:
                    at = scheduled.index('--cc')
                    del scheduled[at:at + 2]
                result = run_fixture([compiler, '32', str((1 << 64) - 1)],
                                     test=scheduled, launch=lambda command, **options:
                                     run_case('follow_schedules', engine, command, **options),
                                     capture_output=True, text=True)
                qualify_fixture_image(output)
                try:
                    report = json.loads(result.stdout)
                    if isinstance(report, dict) and report.get('v') == 2 and isinstance(report.get('result'), dict):
                        report = report['result']
                except ValueError:
                    report = {'stdout': result.stdout, 'stderr': result.stderr}
                # The report also carries the package's checked refusal rows; the run is the one executed row.
                tests = report.get('tests', [])
                runs = [test for test in tests if not test.get('refusal')]
                good = (result.returncode == 0 and all(test.get('passed') for test in tests) and len(runs) == 1
                        and runs[0].get('definition') == 'store@1/store/follow_schedules'
                        and runs[0].get('source') == 'executed')
                rows.append(dict(engine=engine, schedules=32, passed=good, result=report))
                print(f'{engine}: follow across 32 schedules {"PASS" if good else "FAIL"}', flush=True)
                if (work / engine).is_dir():
                    shutil.rmtree(work / engine)
    if args.report:
        args.report.write_text(json.dumps(rows, indent=2) + '\n')
    failures = [row for row in rows if row['passed'] is False]
    if failures:
        print(json.dumps(failures, indent=2))
    return int(bool(failures))


if __name__ == '__main__':
    raise SystemExit(main())
