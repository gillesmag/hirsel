#!/usr/bin/env python3
"""Run the runner's named laws and cases (RUNNER-SPEC v2.5 §8).

R0 owns core, session, and frame laws, including the generated p19 and L12
fixtures. Its L4/L20 cases compare exact retained bytes across native runs.
R1 owns calls and admission. The wire target runs the socket cases.
Without --part, both R0 and R1 run.

The package's own tests run natively under `hirsel test core/programs/runner`
(store_tests.py). Natively this driver keeps what that cannot express: the
generated p19 and L12 modules, the calls laws that link an event observer
through --cc or need the scheduled runtime, retained bytes, crash cuts, the
socket cases and the host laws.

"""
import argparse
import json
import os
from pathlib import Path
import re
import resource
import shlex
import shutil
import sys
import tempfile

from case_progress import run_case
from frame_vectors import frame_module
from runner_host import runner_idle_stop
from runner_host_laws import HOST_LAWS, host_law, install_child_law
from runner_rest import (
    ADMISSION_PART_GROUPS, ALL_PARTS, EVAL_ONLY_PARTS, NATIVE_ENGINES, R1_CRASH_LAWS,
    build_partitions, crash_part, no_jwt_at_rest, no_secret_at_rest, split_eval_calls, split_subs,
)
from std_native import ROOT, simulation_support
from store_crash_tests import checked, run_crashes
from store_tests import crash_inputs, place_fixture, runner_inputs, runner_manifest as manifest, split_entry


LAWS = ('granted_tasks_copy_steps', 'p01_call', 'p02_start_finish', 'p09_describe', 'p13_duplicate_refused', 'p15_types_roundtrip',
        'p19_place_bound', 'l4_malformed_flood', 'step_bounds')
SIZES = (1, 100, 1000, 10000)
# place_n registers in chunks of CHUNK calls, one function each, so no one function's
# frame grows with n (N13(b): a frame holds about 3,000 calls).
CHUNK = 500
# The bound one `place` and its describe run in: 10,000 entries take about 13 MiB on the
# evaluator (the registry's map grows while its old table is live).
N_PLACE = 16 * 1024 * 1024

CALLS = ('atomic_migration', 'serve_bounded_and_settled', 'duplicate_own_reply', 'release_digest', 'ready_after_activation', 'drain_answers_once', 'drain_reopened', 'lag_window', 'calls_two_streams', 'calls_group_version', 'calls_joiners', 'calls_duplicate', 'anonymous_fresh', 'granted_copied', 'bind_granted', 'calls_refusals',
         'calls_runs_once', 'calls_session_charge', 'calls_store_refusal', 'calls_one_outcome_per_send', 'calls_deadline_held', 'calls_deadline_hung', 'calls_held_head', 'calls_retired_head', 'calls_session_mismatch', 'subs_wired', 'query_as_caller', 'publisher_never_blocks', 'repair_delivered',
         'local_one_head', 'local_route_during_unload', 'local_idle_unload', 'local_reopen_keeps')
# The in-process host's laws (RUNNER-SPEC §14.9) bind sockets and use disk stores.
NATIVE_ONLY_CALLS = {'drain_reopened', 'lag_window', 'local_one_head', 'local_route_during_unload', 'local_idle_unload', 'local_reopen_keeps'}
PERSISTENT_PLACE_CALLS = {'atomic_migration', 'ready_after_activation'}

# L3 counts the body, four publisher answers, and the retirement wake.
HUNG_STEPS, HUNG_TOLDS = 65538, 3
COUNTS = {'calls_runs_once': (7, 6), 'calls_deadline_hung': (7, None)}
PLACEMENT_OBSERVERS = {'ready_after_activation': 'READY_BEFORE_ACCEPT', 'lag_window': 'LAG_ADMISSION'}

# Wire floods retain all 10,000 frames. The evaluator's generic 1B test envelope
# predates framing. At 1/100 frames, refusals use 8,148,075/20,157,978 steps,
# session_charge 80,393,142/325,732,340. Extrapolate the 99-frame difference
# to 10,000, double it for margin, then round up. Entry step bounds stay fixed.
WIRE_TEST_INSTRUCTIONS = {
    'runner@1/runner_calls/law_calls_refusals': 2_500_000_000,
    'runner@1/runner_calls/law_calls_session_charge': 50_000_000_000,
}
# Flood laws read through an 8 KiB model window. Byte-split reads stay on every other wire law:
# under the default 8-byte window a 4 KiB frame costs about 830 Decode round trips.
WIDE_WINDOW_LAWS = {'runner@1/runner_calls/law_calls_session_charge'}

# R2's publisher laws, in runner.hirsel itself (RUNNER-SPEC §8.2).
SUBS = ('subs_main', 'range_reruns', 'subs_reset_keeps_diff', 'rows_normalized', 'projection_isolated', 'subscribe_order', 'retired_without_waiting', 'stale_never_released', 'slot_images')


def counted(name, report):
    if name not in COUNTS:
        return True
    kind, want = COUNTS[name]
    events = report.get('events', [])
    sources = report.get('event_sources', [])
    if len(sources) != len(events) or any(e[0] == kind and site is None for e, site in zip(events, sources)):
        return False
    # Match the body/publisher/compute-marker observation of runner_count.c.
    # Keep other event kinds in place for the head's slice-order assertion.
    bodies = {'runner@1/runner_calls/tally', 'runner@1/runner_calls/hung'}
    marker = 'runner@1/runner_calls/answer'
    retirement = 'runner@1/runner/HeadLease'
    port = 'runner@1/runner/port_try'
    heads = {e[1] for e, site in zip(events, sources) if e[0] == kind and site in bodies}
    # Each head spawns its publisher directly. Other port senders belong to the Front.
    children = {e[2] for e in events if e[0] == 0 and e[1] in heads}
    attributed = [(e, site) for e, site in zip(events, sources)
                  if e[0] != kind or site in bodies or site in (marker, retirement)
                  or (site == port and e[1] in children)]
    if name != 'calls_deadline_hung':
        sends = [site for e, site in attributed if e[0] == kind]
        return (len(sends) == want and sends.count('runner@1/runner_calls/tally') == 1
                and sends.count(port) == 4 and sends.count(retirement) == 1)
    counts, group = [], []
    for event, site in attributed:
        group.append((event, site))
        if event[0] == kind and site == retirement:
            count = hung_count(group, HUNG_STEPS + 2 * len(counts))
            if count is None:
                return False
            counts.append(count)
            group.clear()
    return len(counts) == 2 and counts[1] == counts[0] + 1 and not any(
        e[0] in (kind, 21) for e, _ in group)


def hung_count(events, steps):
    sends = {}
    slices = []
    for at, (e, site) in enumerate(events):
        if e[0] == 7:
            sends.setdefault(e[2], []).append((at, e[1], site.rsplit('/', 1)[-1]))
        elif e[0] == 21:
            slices.append((at, e[1]))
    by_site = {seq[0][2]: seq for seq in sends.values()}
    if len(sends) != 4 or set(by_site) != {'hung', 'answer', 'port_try', 'HeadLease'} or len(slices) != 1:
        return None
    body, marker, told, retirement = (by_site[site] for site in ('hung', 'answer', 'port_try', 'HeadLease'))
    cut, head = slices[0]
    if (len(marker) == len(retirement) == 1 and len(told) == HUNG_TOLDS
            and 1 <= len(body) <= (steps + 1) // 2
            and marker[0][0] < told[0][0] and cut < told[0][0] < retirement[0][0]
            and marker[0][1] != head and all(t == head and site == 'hung' for _, t, site in body)
            and all(t != head and site == 'port_try' for _, t, site in told)):
        return len(body)
    return None


# L4 compares the exact retained peak for 10 and 10,000 malformed calls on one build.
def charged(args, root, work, engine, module, modes, figure, cc=None, entry=None):
    """Build an entry on the charge-observation runtime and run it in
    each (argv, label) mode: {label: (exit status, figure(charge report))}, or None and the
    build's error."""
    extra = () if entry else [(root / f'core/programs/runner/{module}.hirsel', module)]
    inputs_path = manifest(root, work, module, extra=extra)
    binary = work / f'{module}_{engine}'
    charges = work / f'{module}_{engine}.json'
    definition = f"runner@1/{entry or module + '/main'}"
    package = ['--inputs', str(inputs_path), '--entry', definition]
    if module in ('runner_rss', 'runner_cover'):
        package = place_fixture(work / f'{module}-{engine}-package', json.loads(inputs_path.read_text()),
                                definition, [('replay', module, 'replay')])
    command = [str(args.compiler.resolve()), 'build', *package, '--source-core',
               '--source-std', '--backend', engine, '--runtime', str(args.observed.resolve()),
               '--store', str(work / f'store-{module}-{engine}'), '--grant', 'Clock',
               '--grant', 'Random',
               '--logical-charge-report', str(charges), '-o', str(binary)]
    if module in ('runner_rss', 'runner_cover'):
        command += ['--grant', 'Tasks', '--grant', 'Telemetry', '--grant', 'Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 0-65535']
    if engine == 'llvm':
        command.extend(['--release', '--set', 'build.root_limit=67108864'])
    if cc or args.cc:
        command += ['--cc', str(cc or args.cc.resolve())]
    built = run_case(f'{module}:build', engine, command, capture_output=True, text=True)
    if built.returncode != 0:
        return None, built.stderr[-2000:]
    figures = {}
    rss = {}
    for mode, label in modes:
        charges.unlink(missing_ok=True)
        command = [str(binary), mode]
        use_time = module == 'runner_rss' and Path('/usr/bin/time').is_file()
        if use_time:
            peak = work / f'{module}_{engine}_{label}.rss'
            command = ['/usr/bin/time', '-f', '%M', '-o', str(peak), *command]
        run = run_case(f'{module}:{label}', engine, command, capture_output=True)
        figures[label] = (run.returncode, figure(json.loads(charges.read_text())) if charges.exists() else None)
        if run.returncode:
            figures.setdefault('errors', {})[label] = run.stderr.decode(errors='replace')[-2000:]
        if module == 'runner_rss':
            rss[label] = int(peak.read_text().splitlines()[-1]) if use_time else resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    if rss:
        figures['rss_kib'] = rss
    return figures, None


def l4_retained(args, root, work, engine):
    figures, error = charged(args, root, work, engine, 'runner_rss', (('10', 'ten'), ('10000', 'flood')),
                             lambda r: r['peak_retained_bytes'])
    if figures is None:
        return False, {'build': error}
    held = (figures['ten'][0] == 0 and figures['flood'][0] == 0 and figures['ten'][1] is not None
            and figures['flood'][1] == figures['ten'][1])
    return held, figures


# L20 uses runner_mark.c to observe retained bytes after dropping the initial Batch.
# The Table covers span 10 or all 1,954 rows. The Log covers select windows of 10
# over Logs of 100 and 100,000 rows, or a window of 100 over the larger Log.
def subscribed_bytes(report):
    marks = [p for p in report['phases'] if p['name'] == 'subscribed']
    return marks[0]['retained_bytes'] if len(marks) == 1 else None


def l20_retained(args, root, work, engine, modes=(('0', 'ten'), ('1', 'all')), entry=None):
    name = 'slot_image_retention' if entry else 'runner_cover'
    cc = c_compiler(args)
    support = work / f'{name}_mark_{engine}.o'
    run_case(f'{name}:observer', engine, [str(cc), '-c', '-fPIC', str(root / 'core/tools/runner_mark.c'),
                    '-I' + str(root / 'crates/hirsel-core-rt/include'), '-o', str(support)], check=True)
    wrapper = work / f'{name}_mark_{engine}-cc'
    wrapper.write_text('#!/bin/sh\nexec ' + shlex.quote(str(cc)) + ' "$@" '
                       + shlex.quote(str(support)) + ' -Wl,--wrap=hirsel_core_os_run_with_sources -Wl,--wrap=hirsel_core_os_run_with_units\n')
    wrapper.chmod(0o755)
    figures, error = charged(args, root, work, engine, name, modes, subscribed_bytes, wrapper, entry)
    if figures is None:
        return None, {'build': error}
    samples = [figures[label] for _, label in modes]
    return all(status == 0 and size is not None and size == samples[0][1] for status, size in samples), figures


def p19_module(path):
    lines = ['// Generated by core/tools/runner_tests.py: RUNNER-SPEC p19_place_twice.', 'type Reg = runner.Registry[(), ()]', '']
    lines.extend(f'fn e{i}(take x: u64) -> Result[u64, Capacity] {{ Ok(x + {i}u64) }}' for i in range(max(SIZES)))
    for n in SIZES:
        chunks = range(0, n, CHUNK)
        for c in chunks:
            lines += ['', f'fn place_{n}_{c}(mut r: Reg) -> Result[(), runner.RegisterError] {{']
            lines += [f'    runner.compute(mut r, code.describe(e{i}), 65536u64, runner.DEFAULT_STEPS)?' for i in range(c, min(n, c + CHUNK))]
            lines += ['    Ok(())', '}']
        lines += ['', f'fn place_{n}(mut r: Reg) -> Result[(), runner.RegisterError] {{']
        lines += [f'    place_{n}_{c}(mut r)?' for c in chunks] + ['    Ok(())', '}']
    lines += ['', 'fn described(n: u64, entries: u64) -> Bytes {',
              '    // The caller owns the capture buffer. Place still has its own fixed byte bound.',
              '    let mut schema: Bytes = list.new()',
              '    result.unwrap(std.codec.schema(std.codec.of_u64(), mut schema))',
              '    let schema_size = list.len(schema)',
              f'    let identity_size = list.len(code.identity(code.describe(e{max(SIZES) - 1})))',
              '    // Kind, two option tags, three byte-list lengths, and the reply limit.',
              '    let row_bytes = 6u64 * 4u64 + 8u64 + identity_size + 2u64 * schema_size',
              '    let mut b: Bytes = list.with_capacity(4u64 + entries * row_bytes)', '    let made = bound bytes n {',
              '        let mut r: Reg = runner.registry()', '        let placed = match entries {']
    lines += [f'            {n}u64 => place_{n}(mut r),' for n in SIZES]
    lines += ['            _ => Ok(()),', '        }', '        match placed {',
              '            Ok(()) => { result.unwrap(runner.describe(r, mut b)); true },', '            Error(_) => false,',
              '        }', '    }', '    if let Ok(true) = made { take b } else { list.new() }', '}', '',
              'type Ask: send { entries: u64 }', '', f'fn in_task(take a: Ask) -> Bytes {{ described({N_PLACE}u64, a.entries) }}', '',
              '// Two `place` runs, in two tasks, give equal describe bytes holding every entry.',
              'fn twice(tasks: Tasks, entries: u64) -> bool waits {',
              f'    let mine = described({N_PLACE}u64, entries)',
              f'    let t = match task.try_spawn(tasks, bytes {2 * N_PLACE}u64, Ask(entries: entries), in_task) {{',
              '        Ok(take t) => take t,', '        Error(_) => return false,', '    }',
              '    let theirs = match task.join(take t) {', '        Ok(take b) => take b,', '        Error(_) => return false,', '    }',
              '    let c: std.codec.Codec[runner.Described] = std.codec.of()', '    let mut at = 0u64',
              '    match std.codec.take_list(mine, mut at, c) {',
              '        Ok(ds) => list.len(ds) == entries && at == list.len(mine) && mine == theirs,',
              '        Error(_) => false,', '    }', '}', '',
              'pub fn law_p19_place_twice(tasks: Tasks) -> bool waits {']
    lines += [line for n in SIZES for line in (f'    if !twice(tasks, {n}u64) {{', '        return false', '    }')]
    lines += ['    true', '}', '', '@test', 'fn test_p19_place_twice(tasks: Tasks) -> Result[(), ()] waits {',
              '    if law_p19_place_twice(tasks) { Ok(()) } else { Error(()) }', '}', '']
    path.write_text('\n'.join(lines))


# L12 variants: (name, A's fields, R's fields, registration order).
L12 = (('base', 'a: u64', 'x: u64', ('ea', 'eb')),
       ('permuted', 'a: u64', 'x: u64', ('eb', 'ea')),
       ('a_field', 'a: u64, b: u64', 'x: u64', ('ea', 'eb')),
       ('r_changed', 'a: u64', 'x: u64, y: u32', ('ea', 'eb')))


def l12_module(path, variant, expect=None, revision=None):
    _, a, rr, order = variant
    q = ', '.join(f'{f.split(":")[0].strip()}: {"p.a" if f.startswith("x") else "0u32"}' for f in rr.split(', '))
    lines = ['// Generated by core/tools/runner_tests.py: RUNNER-SPEC L12, server half.',
             'type Reg = runner.Registry[(), ()]', f'type P: codec {{ {a} }}', f'type Q: codec {{ {rr} }}',
             f'fn ea(take p: P) -> Result[Q, Capacity] {{ Ok(Q({q})) }}',
             'fn eb(take x: u64) -> Result[u64, Capacity] { Ok(x) }', '',
             'fn place(mut r: Reg) -> Result[(), runner.RegisterError] {']
    lines += [f'    runner.compute(mut r, code.describe({e}), 65536u64, runner.DEFAULT_STEPS)?' for e in order]
    lines += ['    Ok(())', '}', '', 'fn described() -> Bytes {', '    let mut r: Reg = runner.registry()',
              '    result.unwrap(place(mut r))', '    let mut b: Bytes = list.new()',
              '    result.unwrap(runner.describe(r, mut b))', '    b', '}', '',
              '// The fingerprint of describe, or 0 when two runs in this process disagree.',
              'pub fn law_l12_describe() -> u64 {', '    let b = described()',
              '    if b != described() {', '        return 0u64', '    }', '    std.codec.fingerprint_of(b)', '}', '',
              "// The fingerprint of ea's 32-byte code revision; 0 when it has none or another length.",
              'pub fn law_l12_revision() -> u64 {', '    match code.revision(code.describe(ea)) {',
              '        Some(r) => {', '            if list.len(r) != 32u64 {', '                return 0u64', '            }',
              '            let mut b: Bytes = list.new()', '            list.append(mut b, r)',
              '            std.codec.fingerprint_of(b)', '        }', '        None => 0u64,', '    }', '}', '']
    if expect is not None:
        lines += ['@test', 'fn test_l12_describe() -> Result[(), ()] {',
                  f'    if law_l12_describe() == {expect}u64 {{ Ok(()) }} else {{ Error(()) }}', '}', '']
    if revision is not None:
        lines += ['@test', 'fn test_l12_revision() -> Result[(), ()] {',
                  f'    if law_l12_revision() == {revision}u64 {{ Ok(()) }} else {{ Error(()) }}', '}', '']
    path.write_text('\n'.join(lines))


# RUNNER-SPEC v2.11.2 L10, E-only case: one transact entry whose error type E keeps its path
# and changes only its fields. code.identity hashes the path, not the fields, so the entry's
# identity is the same in both variants; its result schema covers Result[R, E], so result_fp
# (and with it the Key a Hello names) differs, and a stale Hello cannot match (Gone, never
# Ready). The Hello half is R4's.
L10 = (('base', 'x: u32'), ('e_field', 'x: u32, y: u32'))


def l10_module(path, e):
    lines = ['// Generated by core/tools/runner_tests.py: RUNNER-SPEC L10, E-only case.',
             'type Reg = runner.Registry[(), ()]', f'type E: codec {{ {e} }}',
             'fn te(mut tx: store.Tx, h: (), caller: runner.Caller, take a: u64) -> Result[u64, E] { Ok(a) }', '',
             'fn entry() -> Option[runner.Described] {', '    let mut r: Reg = runner.registry()',
             '    result.unwrap(runner.transact_recovered(mut r, code.describe(te), 65536u64, runner.DEFAULT_STEPS))',
             '    let mut b: Bytes = list.new()', '    result.unwrap(runner.describe(r, mut b))',
             '    let c: std.codec.Codec[List[runner.Described]] = std.codec.of()',
             '    match std.codec.decode(c, b) {',
             '        Ok(take ds) => if list.len(ds) == 1u64 && ds[0].identity == code.identity(code.describe(te)) {',
             '            Some(clone(ds[0]))', '        } else {', '            None', '        },',
             '        _ => None,', '    }', '}', '',
             "// The fingerprint of te's identity, or 0 when its one Described is not found.",
             'pub fn law_l10_identity() -> u64 {', '    match entry() {',
             '        Some(d) => std.codec.fingerprint_of(d.identity),', '        None => 0u64,', '    }', '}', '',
             "// te's result_fp, or 0 when its one Described is not found.",
             'pub fn law_l10_result() -> u64 {', '    match entry() {',
             '        Some(d) => std.codec.fingerprint_of(d.result),', '        None => 0u64,', '    }', '}', '']
    path.write_text('\n'.join(lines))


def l10_values(evaluator, root, work, tag):
    """(identity fp, result fp) per variant, None where a run did not return."""
    values = {}
    for name, e in L10:
        mod = work / f'runner_l10_{tag}_{name}.hirsel'
        l10_module(mod, e)
        m = manifest(root, work, f'l10_{tag}_{name}', extra=[(mod, 'runner_l10')])
        values[name] = tuple(evaluate(evaluator, m, 'runner@1/runner_l10/law_l10_' + law)[0] for law in ('identity', 'result'))
    return values


def l10_holds(values):
    (bi, br), (ei, er) = values['base'], values['e_field']
    return None not in (bi, br, ei, er) and 0 not in (bi, br, ei, er) and bi == ei and br != er


# R1b (RUNNER-SPEC v2.10 L1): runner_crash's scenarios, each run at every W2 cut, and
# its poison scenario, whose one failed journal sync the adapter checks in count mode.
CRASHES = ('runner-cross', 'runner-order')
POISON = 'poison-segment'
STOP_CASES = ('runner-deadline', 'runner-stop-early', 'runner-stop-twice')


def crashes(args, root, work, engine, name, scenarios=CRASHES, include_poison=True):
    """L1 at every cut of each scenario, then POISON once; raises on the first failure."""
    inputs_path = manifest(root, work, 'crash_' + name, crash=True)
    env = dict(os.environ)
    env['LD_LIBRARY_PATH'] = ':'.join([str(args.bridge.resolve().parent),
                                       str(root / 'tools/buck2/toolchains/llvm-files/lib'),
                                       env.get('LD_LIBRARY_PATH', '')])
    build = work / f'crash_{name}'
    build.mkdir()
    rows = run_crashes(root, args.compiler, args.runtime, args.bridge, args.cc, inputs_path, build, engine,
                       entry='hirsel.ai/store_crash@1/runner_crash/main', scenarios=scenarios, environment=env,
                       adapter='runner_crash.c')
    if include_poison:
        for scenario in (POISON, 'provider-concurrent'):
            checked([str(build / (engine + '-crash') / 'store'), scenario, 'count'], env, engine=engine)
    return rows

def drain_deadline(args, root, work, engine, name, runner=None, part='deadline'):
    return crash_part(args, root, work, engine, name, manifest(root, work, name, runner, crash=True), STOP_CASES, part)


# The evaluator records CONC-10 events only for the laws that read them (counted,
# children_joined): a wire flood makes about 7,500 per frame.
EVENT_LAWS = {*(f'runner@1/runner_calls/law_{name}' for name in COUNTS), 'runner@1/runner/law_children_joined_on_close', 'runner@1/runner/law_shared_view_once'}


def simulation_entry(inputs_path, definition, scratch, window):
    inputs = json.loads(inputs_path.read_text())
    package_name, version, modules, name = split_entry(definition)
    sources = next(p['sources'] for p in inputs['packages']
                   if p['package'] == {'name': package_name, 'version': version})
    pattern = re.compile(rf'^pub fn {re.escape(name)}\(([^)]*)\)\s*->\s*([a-zA-Z0-9_]+)\s+waits\s*{{', re.M)
    for module in sources:
        if module['modules'] != modules:
            continue
        source = Path(module['file']).read_text()
        if (signature := pattern.search(source)) is not None and re.search(r':\s*Net\b', signature[1]):
            break
    else:
        return inputs_path, definition
    parameters = [tuple(part.strip() for part in pair.split(':')) for pair in signature[1].split(',') if pair.strip()]
    task_name = next((name for name, ty in parameters if ty == 'Tasks'), None)
    others = [f'{name}: {ty}' for name, ty in parameters if ty not in ('Clock', 'Net', 'runner.WireSockets')]
    if task_name is None:
        task_name = 'simulation_tasks'
        others.append('simulation_tasks: Tasks')
    replacements = {'Clock': 'simulation_time', 'Net': 'simulation_net', 'runner.WireSockets': 'ProvidedSockets'}
    arguments = ', '.join(replacements.get(ty, name) for name, ty in parameters)
    # The repair law stalls A at its 64-message publisher inbox. B drains every
    # reply. Buffer B's socket while retaining 8-byte fragments and all 452 writes.
    queue_bytes = 8192 if name == 'law_repair_delivered' else None
    source += simulation_support('std.sim', queue_bytes=queue_bytes)
    source += f"""
pub fn run_simulation({', '.join(others)}) -> {signature[2]} waits {{
    let (simulation_net, simulation_time, simulation_server, simulation_clock) =
        start_contract_simulation({task_name}, {window})
    let simulation_result = {name}({arguments})
    result.unwrap(task.join(take simulation_server))
    result.unwrap(task.join(take simulation_clock))
    simulation_result
}}
"""
    new_source = scratch / Path(module['file']).name
    new_source.write_text(source)
    module['file'] = str(new_source)
    manifest = scratch / 'simulation-inputs.json'
    manifest.write_text(json.dumps(inputs))
    return manifest, '/'.join([f'{package_name}@{version}', *modules, 'run_simulation'])


def evaluate(evaluator, inputs_path, definition, launch_image=None, *, root_limit=None):
    with tempfile.TemporaryDirectory(prefix='runner-simulation-', dir=inputs_path.parent) as directory:
        manifest, entry = simulation_entry(inputs_path, definition, Path(directory),
                                           8192 if definition in WIDE_WINDOW_LAWS else 8)
        request = dict(manifest=str(manifest), entry=entry, events=definition in EVENT_LAWS)
        if root_limit is not None:
            request['root_limit'] = root_limit
        if launch_image is not None:
            request['launch_image'] = str(launch_image)
        if definition in WIRE_TEST_INSTRUCTIONS:
            request['instructions'] = WIRE_TEST_INSTRUCTIONS[definition]
        result = run_case(f'{definition} [{inputs_path.stem}]', 'evaluator', [str(evaluator)],
                          input=json.dumps(request) + '\n', capture_output=True, text=True)
    try:
        report = json.loads(result.stdout)
    except ValueError:
        report = {'stdout': result.stdout, 'stderr': result.stderr}
    out = report.get('outcome') or {}
    value = out.get('values', [None])[0] if result.returncode == 0 and out.get('kind') == 'returned' else None
    return value, report


def mint_waits(args, root, work, row):
    """L36 mint_waits (RUNNER-SPEC v2.69 F3): a Mint whose mint waits is refused on its type."""
    name = 'mint_waits'
    rejected = manifest(root, work, name, extra=[(root / f'core/programs/runner/{name}.hirsel', name)])
    command = [str(args.compiler.resolve()), 'check', '--inputs', str(rejected),
               '--source-core', '--source-std', '--store', str(work / name), '--json']
    checked = run_case(name, 'checker', command, capture_output=True, text=True)
    report = json.loads(checked.stdout)['result']
    actual = [(d.get('rule'), d.get('message')) for d in report.get('diagnostics', [])]
    expected = [('LANG-13', 'the callable does not fit the written callable type')]
    passed = (checked.returncode == 1 and report.get('accepted') is False and actual == expected
              and not report.get('incomplete') and not report.get('resources'))
    row(engine='checker', law=name, passed=passed, result=report)


def activation_body_edit(root, work):
    """Keep the entry name, signature and schemas, and change only its body."""
    cases = root / 'core/programs/runner/runner_calls.hirsel'
    edited = work / cases.name
    source = cases.read_text()
    original = '    match store.put(mut tx, h.t, k, k) {'
    assert source.count(original) == 1
    edited.write_text(source.replace(original, '    match store.put(mut tx, h.t, k, 42u64) {'))
    selection = runner_inputs(root)
    for module in selection['packages'][-1]['sources']:
        if module['modules'] == ['runner_calls']:
            module['file'] = str(edited)
            break
    selected = work / 'activation-body-edit.json'
    selected.write_text(json.dumps(selection))
    return selected


def frame_vectors(args, root, work, engines, row):
    """The package's runner_wire.hirsel is this generator's formatted output;
    `hirsel test` runs it natively."""
    module = root / 'core/programs/runner/runner_wire.hirsel'
    text, count = frame_module(root)
    if args.compiler is not None:
        formatted = run_case('frame_vectors:fmt', 'fmt', [str(args.compiler.resolve()), 'fmt', '--stdin'],
                             input=text, capture_output=True, text=True)
        current = formatted.returncode == 0 and formatted.stdout == module.read_text()
        row(engine='fmt', law='frame_vectors_current', passed=current,
            result=formatted.stderr or 'regenerate core/programs/runner/runner_wire.hirsel')
    selected = manifest(root, work, 'wire', extra=[(module, 'runner_wire')])
    if 'evaluator' in engines:
        value, report = evaluate(args.evaluator.resolve(), selected, 'runner@1/runner_wire/law_frame_vectors')
        row(engine='evaluator', law='frame_vectors', vectors=count, passed=value == 1, result=report)



def children_joined(report):
    events = report.get('events', [])
    children = [e[2] for e in events if e[0] == 0 and e[1] == 0]
    cancellations = [i for i, e in enumerate(events) if e[0] == 2 and e[1] == 0 and e[2] in children]
    joins = [i for i, e in enumerate(events) if e[0] == 4 and e[1] == 0 and e[2] in children]
    return (len(children) == len(cancellations) == len(joins) == 2
            and max(cancellations) < min(joins))


SESSION_LAWS = ('serving_budget', 'subscription_room_refunded')


def session_laws(args, root, work, engines, row):
    text = (root / 'core/programs/runner/runner.hirsel').read_text()
    laws = (root / 'core/programs/runner/session-laws.hirsel').read_text()
    adapted = work / 'session' / 'runner.hirsel'
    adapted.parent.mkdir()
    adapted.write_text(text + '\n' + laws)
    selected = manifest(root, work, 'session', adapted)
    names = args.session_law or SESSION_LAWS
    if 'evaluator' in engines:
        for name in names:
            value, report = evaluate(args.evaluator.resolve(), selected, 'runner@1/runner/law_' + name)
            holds = value == 1 and (name != 'children_joined_on_close' or children_joined(report))
            row(engine='evaluator', law=name, passed=holds, result=report)


ARGUMENT_LAWS = ('call_argument_bounds', 'call_argument_crash_recovery', 'call_reply_bounds')
SETTLEMENT_LAWS = ('after_publication',)
# L28's owner half: a dropped unit's Outcome rows ride in a Reset that never closes 1008,
# and an owner removal reaches the publisher only while the writer holds no content unit.
RELEASE_LAWS = ('dropped_keeps_outcomes', 'removal_waits_for_writer')
# L24's owner half: repairs queued behind a busy writer coalesce, so the newest board arrives
# with no Reset.
REPAIR_LAWS = ('repair_coalesced', 'repair_one_unsent', 'join_waits')


def admission_laws(args, root, work, engines, row, selected_laws=None):
    # runner_inputs includes both packages' declared test sources.
    selected = manifest(root, work, 'admission-laws')
    durable = ('gone_slot_v5', 'request_mismatch_wire', 'history_below_latest', 'reply_over_done_max')
    state = ('unread_client', 'hello_and_slots', 'join_cleanup', 'full_head_waits')
    names = args.admission_law or selected_laws or (*state, *durable, 'wire_replacement_generation', *ARGUMENT_LAWS, *SETTLEMENT_LAWS, *RELEASE_LAWS, *REPAIR_LAWS)
    if 'evaluator' in engines:
        for name in names:
            value, report = evaluate(args.evaluator.resolve(), selected, 'runner@1/runner/law_' + name)
            row(engine='evaluator', law=name, passed=value == 1, result=report)

def socket_laws(args, root, work, engines, row):
    names = {'store_identity_placement', 'hello_order', 'slot_out_of_range', 'gone_slot_v5', 'second_hello_closes',
             'request_mismatch_wire', 'resend_same_p', 'held_request_mismatch', 'hello_deadline', 'resume_unknown', 'history_below_latest', 'reply_over_done_max', 'faulted_owner_releases_slot', 'welcome_with_small_budget',
             'cli_call_exact_value', 'cli_call_fingerprint_mismatch', 'supplied_id_never_rotates', 'welcome_samples_store_stream_time', 'cli_query_caller_cuts', 'cli_mcp_drive', 'cli_mcp_lost_reply'}
    for engine in (e for e in engines if e != 'evaluator'):
        output = work / ('socket-' + engine)
        command = [sys.executable, str(root / 'tools/tests/wire_build.py'),
                   '--compiler', str(args.compiler.resolve()), '--runtime', str(args.runtime.resolve()),
                   '--admission-only', '--backend', engine, '--output', str(output)]
        if args.cc:
            command += ['--cc', str(args.cc.resolve())]
        built = run_case('wire_socket_build', engine, command, cwd=root, capture_output=True, text=True)
        if built.returncode:
            row(engine=engine, law='wire_socket_build', passed=False, result=(built.stdout + built.stderr)[-4000:])
            continue
        report = output / 'laws.json'
        laws = [sys.executable, str(root / 'tools/tests/wire_admission.py'), '--server', str(output / ('admission-' + engine)),
                '--report', str(report), '--compiler', str(args.compiler.resolve()), '--runtime', str(args.runtime.resolve())]
        run = run_case('wire_socket_selection', engine, laws + (['--cc', str(args.cc.resolve())] if args.cc else []),
                             cwd=root, capture_output=True, text=True)
        cases = json.loads(report.read_text()) if report.is_file() else []
        for case in cases:
            row(engine=engine, **case)
        row(engine=engine, law='wire_socket_selection', passed=run.returncode == 0
            and len(cases) == len(names) and {r['law'] for r in cases} == names
            and all(r.get('passed') for r in cases), result=(run.stdout + run.stderr)[-4000:])


def l12_values(evaluator, root, work, tag, variants=None):
    """The fingerprint per variant (base twice by default), or None where a run did not return."""
    selected = variants if variants is not None else L12 + (('base_again',) + L12[0][1:],)
    values = {}
    for v in selected:
        mod = work / f'runner_l12_{tag}_{v[0]}.hirsel'
        l12_module(mod, v)
        m = manifest(root, work, f'l12_{tag}_{v[0]}', extra=[(mod, 'runner_l12')])
        values[v[0]], _ = evaluate(evaluator, m, 'runner@1/runner_l12/law_l12_describe')
    return values


def l12_revisions(evaluator, root, work, variants=None):
    """ea's revision fingerprint per variant, over l12_values(.., 'tree')'s manifests."""
    selected = variants if variants is not None else L12 + (('base_again',),)
    return {v[0]: evaluate(evaluator, work / f'l12_tree_{v[0]}.json', 'runner@1/runner_l12/law_l12_revision')[0]
            for v in selected}


def revision_holds(revisions):
    """PROG-9 by hand: ea has a revision (Some, 32 bytes), which the registration order
    and the run leave alone and which a change to ea's argument or result type moves.
    The native builds then expect the evaluator's value: one revision on every engine."""
    base = revisions['base']
    return (bool(base) and revisions['permuted'] == base == revisions['base_again']
            and all(revisions[v] not in (None, 0, base) for v in ('a_field', 'r_changed')))


def l12_holds(values):
    base = values['base']
    return (bool(base) and values['base_again'] == base
            and all(values[v[0]] not in (None, 0, base) for v in L12[1:]))


def c_compiler(args):
    return args.cc or (Path(os.environ['LLVM_SYS_231_PREFIX']) / 'bin/clang'
                       if 'LLVM_SYS_231_PREFIX' in os.environ else Path(shutil.which('cc')))


def counting_cc(args, root, inputs_path, name):
    """A --cc wrapper that links core/tools/runner_count.c as the program's event sink."""
    kind, want = COUNTS.get(name, (7, 0))
    assert kind == 7, 'runner_count.c observes TRY_SEND'
    cc = c_compiler(args)
    work = inputs_path.parent.absolute()
    support = work / f'count_{name}.o'
    run_case(f'{name}:observer', 'cc', [str(cc), '-c', '-fPIC', str(root / 'core/tools/runner_count.c'),
                    '-I' + str(root / 'crates/hirsel-core-rt/include'), f'-DTRY_SENDS={want or 0}',
                    f'-DSOURCE_MANIFEST_DIR={json.dumps(str(work), ensure_ascii=False)}',
                    f'-DSOURCE_RUNNER_DIR={json.dumps(str((root / "core/programs/runner").resolve()), ensure_ascii=False)}',
                    *([f'-D{PLACEMENT_OBSERVERS[name]}'] if name in PLACEMENT_OBSERVERS else []),
                    *(['-DSHARED_VIEW_ONCE'] if name == 'shared_view_once' else []),
                    *([f'-DHUNG_STEPS={HUNG_STEPS}', f'-DHUNG_TOLDS={HUNG_TOLDS}'] if name == 'calls_deadline_hung' else []),
                    '-o', str(support)], check=True)
    wrapper = work / f'count_{name}-cc'
    wrapped = ['os_run_with_sources', 'os_run_with_units', 'spawn', 'channel_new',
               'finalizer_begin', 'finalizer_end']
    if name in PLACEMENT_OBSERVERS:
        wrapped.append('send')
    wrapper.write_text('#!/bin/sh\nexec ' + shlex.quote(str(cc)) + ' "$@" '
                       + shlex.quote(str(support)) + ''.join(' -Wl,--wrap=hirsel_core_' + fn for fn in wrapped) + '\n')
    wrapper.chmod(0o755)
    return wrapper


# calls_recorded's disk store goes in a directory of its own beside the test store.
def dir_for(store):
    host = Path(str(store) + '-dir')
    host.mkdir(exist_ok=True)
    return host


def native_run(args, engine, inputs_path, store, prefix, cc=None, runtime=None, output=None, use_dir=True):
    runtime = runtime or args.runtime
    command = [str(args.compiler.resolve()), 'test', '--inputs', str(inputs_path), '--source-core',
               '--source-std', '--backend', engine, '--runtime', str(runtime.resolve()),
               '--store', str(store), '--json', '--filter', prefix,
               '--set', f'tests.root_limit={64 * 1024 * 1024}', '--grant', 'Clock', '--grant', 'Tasks', '--grant', 'Random', '--grant', 'Telemetry',
               '--grant', 'Net=Listen 127.0.0.0/8 0-65535;Connect 127.0.0.0/8 0-65535']
    if use_dir:
        command += ['--dir', str(dir_for(store))]
    if output is not None:
        command += ['-o', str(output)]
    if engine == 'llvm':
        command.append('--release')
    if cc or args.cc:
        command += ['--cc', str(cc or args.cc.resolve())]
    result = run_case(f'{prefix} [{inputs_path.stem}]', engine, command, capture_output=True, text=True)
    try:
        report = json.loads(result.stdout)
    except ValueError:
        report = {'stdout': result.stdout, 'stderr': result.stderr}
    return result.returncode, report


def matched_launch(args, root, work, engine, inputs, name, label):
    """Return the selected compiled test's image and its own native outcome."""
    output = work / f'launch-{engine}-{label}'
    definition = f'runner@1/runner_calls/test_{name}'
    cc = counting_cc(args, root, inputs, name) if name in PLACEMENT_OBSERVERS else None
    native = native_run(args, engine, inputs, work / f'store-{engine}-shared', definition,
                        cc=cc, output=output)
    images = [p for p in output.glob('*') if p.is_file() and os.access(p, os.X_OK)]
    if len(images) != 1:
        raise RuntimeError(f'{definition}: expected one compiled test image, got {len(images)}: {native[1]}')
    return images[0], native


# Exact coverage partitions for Buck2 targets (verified by tools/tests/runner_partition.py).
R0_PARTITION, R1_PARTITION = build_partitions(
    SESSION_LAWS, LAWS, SUBS, CALLS, NATIVE_ONLY_CALLS, PERSISTENT_PLACE_CALLS, COUNTS, PLACEMENT_OBSERVERS,
)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--root', type=Path, default=ROOT)
    p.add_argument('--compiler', type=Path)
    p.add_argument('--evaluator', type=Path)
    p.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    p.add_argument('--schedule-runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_SCRIPTED_ARCHIVE'))
    p.add_argument('--observed', type=Path,
                   default=Path(os.environ['HIRSEL_CORE_RT_OBSERVED_ARCHIVES']) / 'x86_64-unknown-linux-gnu/libhirsel_core_rt.a'
                   if 'HIRSEL_CORE_RT_OBSERVED_ARCHIVES' in os.environ else None)
    p.add_argument('--bridge', type=Path, default=os.environ.get('HIRSEL_STORE_CRASH_BRIDGE'))
    p.add_argument('--cc', type=Path)
    p.add_argument('--backend', action='append', choices=['evaluator', 'cranelift', 'llvm'])
    p.add_argument('--stop-case', choices=STOP_CASES)
    p.add_argument('--call-law', action='append', choices=CALLS)
    p.add_argument('--host-law', choices=HOST_LAWS)
    p.add_argument('--report', type=Path)
    p.add_argument('--test-threads', type=int, choices=[1], default=1)
    p.add_argument('--session-law', action='append', choices=SESSION_LAWS)
    p.add_argument('--admission-law', action='append', choices=['wire_replacement_generation', 'unread_client', 'hello_and_slots', 'join_cleanup',
                   'full_head_waits', 'gone_slot_v5', 'request_mismatch_wire', 'history_below_latest', 'reply_over_done_max', *ARGUMENT_LAWS, *SETTLEMENT_LAWS, *RELEASE_LAWS, *REPAIR_LAWS])
    p.add_argument('--part', choices=ALL_PARTS)
    args = p.parse_args()
    part = args.part
    if part == 'host':
        if not args.host_law or not args.compiler or len(args.backend or []) != 1 or args.backend == ['evaluator']:
            p.error('host requires an installed --compiler, one native --backend, and --host-law')
        with tempfile.TemporaryDirectory(prefix='hirsel-host-law-', dir=os.environ.get('HIRSEL_OPERATOR_TEST_ROOT')) as tmp:
            host_law(args, args.root.resolve(), Path(tmp), args.backend[0], args.host_law)
        print(f'{args.backend[0]} host {args.host_law}: passed', flush=True)
        return 0
    if args.host_law:
        p.error('--host-law requires --part host')
    if args.stop_case and part not in ('deadline', 'r1-crash'):
        p.error('--stop-case requires --part deadline or r1-crash')
    r0_all, r1_all = part in (None, 'r0'), part in (None, 'r1')
    do_r0_eval_session = r0_all or part in ('r0-eval', 'r0-eval-session')
    do_r0_eval_laws = r0_all or part in ('r0-eval', 'r0-eval-laws')
    do_r0_eval_l12 = r0_all or part in ('r0-eval', 'r0-eval-l12')
    do_r0_eval_l10 = r0_all or part in ('r0-eval', 'r0-eval-l10')
    do_r0_l12_shared = r0_all or part in ('r0-l12', 'r0-l12-shared')
    do_r0_l12_fresh = r0_all or part in ('r0-l12', 'r0-l12-fresh')
    do_r0_l12 = do_r0_l12_shared or do_r0_l12_fresh
    do_r0_p19_shared = r0_all or part in ('r0-p19', 'r0-p19-shared')
    do_r0_p19_fresh = r0_all or part in ('r0-p19', 'r0-p19-fresh')
    do_r0_p19 = do_r0_p19_shared or do_r0_p19_fresh
    do_r0_rss = r0_all or part == 'r0-rss'
    do_r0_l20_cover = r0_all or part in ('r0-l20', 'r0-l20-cover')
    do_r0_l20_tail = r0_all or part in ('r0-l20', 'r0-l20-tail')
    do_r0_l20 = do_r0_l20_cover or do_r0_l20_tail
    do_r0_crash_cross = r0_all or part in ('r0-crash', 'r0-crash-cross')
    do_r0_crash_order = r0_all or part in ('r0-crash', 'r0-crash-order')
    do_r0_crash = do_r0_crash_cross or do_r0_crash_order
    do_r1_admission = r1_all or part == 'r1-admission' or part in ADMISSION_PART_GROUPS
    do_r1_mint = r1_all or part in ('r1-admission', 'r1-admission-state')
    subs_shards = split_subs(SUBS)
    do_r1_subs = r1_all or part == 'r1-admission' or part == 'r1-subs' or part in subs_shards
    eval_call_shards = split_eval_calls(CALLS, NATIVE_ONLY_CALLS, PERSISTENT_PLACE_CALLS)
    do_r1_calls_eval = r1_all or part in ('calls', 'r1-calls-eval') or part in eval_call_shards
    do_r1_calls_persistent = r1_all or part in ('calls', 'r1-calls-native', 'r1-calls-persistent')
    do_r1_calls_counts = r1_all or part in ('calls', 'r1-calls-native', 'r1-calls-counts')
    do_r1_calls_placement = r1_all or part in ('calls', 'r1-calls-native', 'r1-calls-placement')
    do_idle_core = r1_all or part in ('idle-stop', 'idle-stop-core')
    do_wake_report = r1_all or part in ('idle-stop', 'wake-report')
    do_r1_rc1_secret = r1_all or part in ('rc1', 'rc1-secret')
    do_r1_rc1_jwt = r1_all or part in ('rc1', 'rc1-jwt')
    active_crashes = {k: v for k, v in R1_CRASH_LAWS.items()
                      if r1_all or part == k or (part == 'r1-crash' and k in ('deadline', 'activation'))
                      or (part == 'l61-crash' and k in ('l61-staged', 'l61-events', 'l61-sessions'))}
    default_engines = ['evaluator'] if part in EVAL_ONLY_PARTS else ['evaluator', 'cranelift', 'llvm']
    engines = args.backend or default_engines
    natives = [e for e in engines if e != 'evaluator']
    needs_eval = (do_r0_eval_session or do_r0_eval_laws or do_r0_eval_l12 or do_r0_eval_l10 or do_r0_l12
                  or do_r1_admission or do_r1_subs or do_r1_calls_eval or part in ('session', 'admission')
                  or ('evaluator' in engines and (do_r1_calls_persistent or part == 'shared-views')))
    if needs_eval and not args.evaluator:
        p.error('--evaluator is required')
    selected_calls = args.call_law or (eval_call_shards[part] if part in eval_call_shards else CALLS)
    root = args.root.resolve()
    evaluator = args.evaluator.resolve() if args.evaluator else None
    if engines == ['evaluator'] and NATIVE_ONLY_CALLS.intersection(args.call_law or ()):
        p.error('drain_reopened and lag_window require a native backend')
    retired = sorted(set(args.call_law or ()) - set(COUNTS) - set(PLACEMENT_OBSERVERS))
    if retired and engines != ['evaluator']:
        p.error(f'{", ".join(retired)} run natively under `hirsel test core/programs/runner`; pass --backend evaluator')
    if part in ('rc1', 'rc1-secret', 'rc1-jwt') and (not args.compiler or not args.runtime or not natives):
        p.error('RC1 requires a native backend, --compiler and --runtime')
    rows = []

    def row(**r):
        rows.append(r)
        print(' '.join(f'{k}={v}' for k, v in r.items() if k != 'result' or r.get('law') == 'l4_peak_retained'), flush=True)

    with tempfile.TemporaryDirectory(prefix='hirsel-runner-laws-', dir=os.environ.get('HIRSEL_OPERATOR_TEST_ROOT')) as tmp:
        work = Path(tmp)
        if do_r0_eval_session or do_r0_l12_fresh or part == 'shared-views':
            inputs = manifest(root, work, 'shared-views')
            if 'evaluator' in engines and (do_r0_eval_session or part == 'shared-views'):
                value, report = evaluate(evaluator, inputs, 'runner@1/runner/law_shared_view_once')
                sites, events = report.get('event_sources', []), report.get('events', [])
                runs = sum(e[0] == 7 and site == 'runner@1/runner/shared_count_query' for e, site in zip(events, sites))
                passed = value == 1 and len(sites) == len(events) and runs == 2
                row(engine='evaluator', law='shared_view_once', passed=passed,
                    result={'value': value, 'runs': runs, 'error': report.get('error')})
            if natives and (do_r0_l12_fresh or part == 'shared-views'):
                for engine in natives:
                    cc = counting_cc(args, root, inputs, 'shared_view_once')
                    code, report = native_run(args, engine, inputs, work / 'shared-view-store',
                                              'runner@1/runner/test_shared_view_once', cc, use_dir=False)
                    tests = report.get('tests', [])
                    row(engine=engine, law='shared_view_once',
                        passed=code == 0 and len(tests) == 1 and tests[0]['passed'], result=report)
            if part == 'shared-views':
                if args.report:
                    args.report.write_text(json.dumps(rows, indent=2) + '\n')
                return int(any(not result['passed'] for result in rows))
        if do_idle_core or do_wake_report:
            if part in ('idle-stop', 'idle-stop-core', 'wake-report') and not natives:
                p.error('idle-stop requires a native backend')
            if natives:
                if not args.compiler or not args.runtime:
                    p.error('native backends require --compiler and --runtime')
                runner_idle_stop(args, work, natives, row, manifest(root, work, 'idle-stop'), native_run, dir_for,
                                 include_core=do_idle_core, include_wake=do_wake_report)
            if part in ('idle-stop', 'idle-stop-core', 'wake-report'):
                if args.report:
                    args.report.write_text(json.dumps(rows, indent=2) + '\n')
                for r in rows:
                    if not r['passed']:
                        print('FAIL', json.dumps(r)[:4000])
                return int(not rows or any(not result['passed'] for result in rows))
        for crash_part_name, law in active_crashes.items():
            for engine in natives:
                try:
                    row(engine=engine, law=law, passed=True,
                        result=drain_deadline(args, root, work, engine, f'{law}-{engine}', part=crash_part_name))
                except RuntimeError as error:
                    row(engine=engine, law=law, passed=False, result=str(error))
        if part in (*R1_CRASH_LAWS, 'r1-crash', 'l61-crash'):
            if args.report:
                args.report.write_text(json.dumps(rows, indent=2) + '\n')
            for r in rows:
                if not r['passed']:
                    print('FAIL', json.dumps(r)[:2000])
            return int(not rows or any(not result['passed'] for result in rows))
        if part == 'admission' or do_r1_admission:
            admission_laws(args, root, work, engines, row, selected_laws=ADMISSION_PART_GROUPS.get(part))
        if do_r0_eval_session or part == 'session':
            session_laws(args, root, work, engines, row)
        if do_r0_eval_session:
            frame_vectors(args, root, work, engines, row)
        if part in ('wire', 'socket'):
            socket_laws(args, root, work, engines, row)
        if do_r1_rc1_secret or do_r1_rc1_jwt:
            for engine in natives:
                if do_r1_rc1_secret:
                    no_secret_at_rest(args, work, engine, manifest(root, work, 'no_secret_at_rest', crash=True), row)
                if do_r1_rc1_jwt:
                    no_jwt_at_rest(args, work, engine, manifest(root, work, 'no_jwt_at_rest', crash=True), row)
        if part in ('wire', 'session', 'admission', 'socket', 'rc1', 'rc1-secret', 'rc1-jwt'):
            if args.report:
                args.report.write_text(json.dumps(rows, indent=2) + '\n')
            for r in rows:
                if not r['passed']:
                    print('FAIL', json.dumps(r)[:2000])
            return int(any(not r['passed'] for r in rows))
        if (do_r1_mint or (part == 'calls' and 'granted_copied' in selected_calls)) and args.compiler is not None:
            mint_waits(args, root, work, row)
        base = manifest(root, work, 'inputs')
        values = revisions = None
        if do_r0_eval_l12:
            values = l12_values(evaluator, root, work, 'tree')
            row(engine='evaluator', law='l12', passed=l12_holds(values), result=values)
            revisions = l12_revisions(evaluator, root, work)
            row(engine='evaluator', law='l12_revision', passed=revision_holds(revisions), result=revisions)
        elif do_r0_l12 and natives:
            oracle_variants = L12[:2] if do_r0_l12_shared else (L12[1],)
            values = l12_values(evaluator, root, work, 'tree', variants=oracle_variants)
            revisions = l12_revisions(evaluator, root, work, variants=oracle_variants)
        if do_r0_eval_l10:
            l10 = l10_values(evaluator, root, work, 'tree')
            row(engine='evaluator', law='l10_e_only', passed=l10_holds(l10), result=l10)
        p19 = work / 'runner_p19.hirsel'
        if do_r0_eval_laws or do_r0_p19:
            p19_module(p19)
        if 'evaluator' in engines and do_r0_eval_session:
            value, report = evaluate(evaluator, base, 'runner@1/runner/law_live_byte_grant', root_limit=67108864)
            row(engine='evaluator', law='live_byte_grant', passed=value == 1, result=report)
        if 'evaluator' in engines and do_r0_eval_laws:
            for name in LAWS:
                value, report = evaluate(evaluator, base, 'runner@1/runner_laws/law_' + name)
                row(engine='evaluator', law=name, passed=value == 1, result=report)
            value, report = evaluate(evaluator, manifest(root, work, 'p19', None, [(p19, 'runner_p19')]),
                                     'runner@1/runner_p19/law_p19_place_twice')
            row(engine='evaluator', law='p19_place_twice', passed=value == 1, result=report)
        launch_pairs = {}
        launch_engine = natives[0] if natives else 'cranelift'
        if 'evaluator' in engines and (do_r1_calls_eval or do_r1_calls_persistent):
            eval_calls = [n for n in selected_calls if n not in NATIVE_ONLY_CALLS
                          and ((do_r1_calls_eval and n not in PERSISTENT_PLACE_CALLS)
                               or (do_r1_calls_persistent and n in PERSISTENT_PLACE_CALLS))]
            for name in eval_calls:
                definition = 'runner@1/runner_calls/law_' + name
                image = None
                if name in PERSISTENT_PLACE_CALLS:
                    if args.compiler is None or args.runtime is None:
                        p.error('persistent-place evaluator laws require --compiler and --runtime for the launch image')
                    image, launch_pairs[name] = matched_launch(args, root, work, launch_engine, base, name, name)
                value, report = evaluate(evaluator, base, definition, image)
                if name == 'ready_after_activation':
                    revised = activation_body_edit(root, work)
                    edited_image, _ = matched_launch(args, root, work, launch_engine, revised, name, 'activation-edit')
                    changed, edited = evaluate(evaluator, revised, definition, edited_image)
                    row(engine='evaluator', law=name, passed=bool(value and changed and value != changed),
                        result={'base': report, 'body_edit': edited})
                else:
                    row(engine='evaluator', law=name, passed=value == 1 and counted(name, report), result=report)
        if 'evaluator' in engines and do_r1_subs:
            for name in subs_shards.get(part, SUBS):
                value, report = evaluate(evaluator, base, 'runner@1/runner/law_' + name)
                row(engine='evaluator', law=name, passed=value == 1, result=report)
        need_native = natives and any((do_r0_l12, do_r0_p19, do_r0_rss, do_r0_l20, do_r0_crash,
                                       do_r1_calls_persistent, do_r1_calls_counts, do_r1_calls_placement))
        if need_native:
            if args.compiler is None:
                p.error('native backends require --compiler')
            if any((do_r0_l12, do_r0_p19, do_r0_crash, do_r1_calls_persistent,
                    do_r1_calls_counts, do_r1_calls_placement)) and args.runtime is None:
                p.error('native backends require --runtime')
            if (do_r0_rss or do_r0_l20) and args.observed is None:
                p.error('retention laws require --observed')
            if do_r0_crash and args.bridge is None:
                p.error('crash laws require --bridge')
            l12_want = {'runner@1/runner_l12/test_l12_describe', 'runner@1/runner_l12/test_l12_revision'}
            groups = []
            if do_r0_l12_shared:
                l12 = work / 'runner_l12.hirsel'
                permuted = work / 'runner_l12_permuted.hirsel'
                l12_module(l12, L12[0], values['base'], revisions['base'])
                l12_module(permuted, L12[1], values['permuted'], revisions['permuted'])
                groups.append(('l12', [(l12, 'runner_l12')], 'runner@1/runner_l12/', 'shared', l12_want))
            if do_r0_p19_shared:
                groups.append(('p19', [(p19, 'runner_p19')], 'runner@1/runner_p19/', 'shared',
                               {'runner@1/runner_p19/test_p19_place_twice'}))
            if do_r0_p19_fresh:
                groups.append(('p19_fresh', [(p19, 'runner_p19')], 'runner@1/runner_p19/', 'fresh',
                               {'runner@1/runner_p19/test_p19_place_twice'}))
            if do_r0_l12_shared:
                groups.append(('l12_permuted', [(permuted, 'runner_l12')], 'runner@1/runner_l12/', 'shared', l12_want))
            if do_r0_l12_fresh:
                permuted = work / 'runner_l12_permuted.hirsel'
                if not permuted.exists():
                    l12_module(permuted, L12[1], values['permuted'], revisions['permuted'])
                groups.append(('l12_permuted_fresh', [(permuted, 'runner_l12')], 'runner@1/runner_l12/', 'fresh', l12_want))
            for engine in natives:
                for group, extra, prefix, store, want in groups:
                    native = manifest(root, work, 'native_' + group, None, extra)
                    code, report = native_run(args, engine, native, work / f'store-{engine}-{group if store == "fresh" else store}',
                                              prefix, use_dir=False)
                    tests = report.get('tests', [])
                    for t in tests:
                        row(engine=engine, test=t['definition'], passed=bool(t.get('passed')), result=t)
                    selected = {t['definition'] for t in tests}
                    row(engine=engine, group=group, selection=f'{len(selected & want)}/{len(want)}',
                        passed=code == 0 and selected == want,
                        result=sorted(want ^ selected) or report.get('stderr', ''))
                native_calls = [
                    n for n in selected_calls
                    if (do_r1_calls_counts and n in COUNTS)
                    or (do_r1_calls_placement and n in PLACEMENT_OBSERVERS
                        and not (part == 'r1-calls-placement' and engine == 'cranelift' and n in PERSISTENT_PLACE_CALLS))
                    or (part == 'r1-calls-persistent' and engine == launch_engine
                        and n in launch_pairs and n in PLACEMENT_OBSERVERS)
                ]
                for name in native_calls:
                    definition = f'runner@1/runner_calls/test_{name}'
                    cc = counting_cc(args, root, base, name)
                    runtime = args.schedule_runtime if name == 'calls_deadline_hung' else args.runtime
                    if runtime is None:
                        p.error('calls_deadline_hung requires --schedule-runtime')
                    if engine == launch_engine and name in launch_pairs:
                        code, report = launch_pairs[name]
                    else:
                        code, report = native_run(args, engine, base, work / f'store-{engine}-shared', definition, cc, runtime,
                                                  use_dir=name in ('ready_after_activation', 'lag_window'))
                    tests = report.get('tests', [])
                    row(engine=engine, law=name,
                        passed=code == 0 and [t['definition'] for t in tests] == [definition]
                        and all(t.get('passed') for t in tests),
                        result=tests or report)
                if do_r0_rss:
                    held, figures = l4_retained(args, root, work, engine)
                    row(engine=engine, law='l4_peak_retained', passed=held, result=figures)
                if do_r0_l20_cover:
                    held, figures = l20_retained(args, root, work, engine)
                    row(engine=engine, law='l20_cover_only_retention', passed=bool(held), result=figures)
                if do_r0_l20_tail:
                    held, figures = l20_retained(args, root, work, engine, (('0', 'short'), ('1', 'long'), ('2', 'wide')), 'runner/slot_image_retention')
                    row(engine=engine, law='l20_tail_retention', passed=bool(held), result=figures)
                if do_r0_crash:
                    scenarios = tuple(s for s, on in (('runner-cross', do_r0_crash_cross), ('runner-order', do_r0_crash_order)) if on)
                    try:
                        row(engine=engine, law='l1_crash', passed=True,
                            result=crashes(args, root, work, engine, engine, scenarios=scenarios, include_poison=do_r0_crash_cross))
                    except RuntimeError as error:
                        row(engine=engine, law='l1_crash', passed=False, result=str(error)[-2000:])
    if args.report:
        args.report.write_text(json.dumps(rows, indent=2) + '\n')
    failures = [r for r in rows if not r['passed']]
    for r in failures:
        print('FAIL', json.dumps(r)[:2000])
    return int(bool(failures))


if __name__ == '__main__':
    raise SystemExit(main())
