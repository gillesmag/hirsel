#!/usr/bin/env python3
"""Audit the installed Runner's backing constructors, binding API and a Disk-only Place."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


LOCAL = ['Dir', 'Clock', 'Random', 'Tasks']
STREAMED = ['Dir', 'Net', 'Clock', 'Random', 'Tasks']
BUCKET = ['Dir', 'Net', 'Clock', 'Random', 'Tasks', 'Secret', 'Cred']
DISK_PLACE = ['Dir', 'Net', 'Clock', 'Random', 'Stderr', 'Process', 'Tasks', 'Args', 'Telemetry']
BACKINGS = {
    'memory_backing': ['Random'],
    'disk_backing': LOCAL,
    'temp_backing': LOCAL,
    'sim_backing': LOCAL,
    'bucket_backing': BUCKET,
    'streamed_bucket_backing': STREAMED,
    'seat': BUCKET,
    'managed_backing': BUCKET,
    'group_store_target': BUCKET,
}



def check_binding_interface(interface):
    leaked = set()
    for module in interface['modules']:
        for item in module['items']:
            if item['name'] == 'pair_ingress' or module['path'] in [['ingress'], ['ingress_fixture']]:
                leaked.add(item['definition'])
            if item['kind'] != 'function':
                continue
            inputs, _, output = item['signature'].rpartition('->')
            takes_policy = re.search(r'\b(Wire|BindGrant)\b', inputs) or (
                'StaticFn' in inputs and re.search(r'\b(BoundCaller|WatchedCaller|LiveBinding|Caller)\b', inputs))
            caller_result = re.match(
                r'\s*(?:Result\[)?(?:[\w@./]+[./])?(?:BoundCaller|WatchedCaller|LiveBinding|Caller)\b', output)
            binds_credential = re.search(r'\bBytes\b', inputs) and caller_result
            builds_binding = re.search(r'\b(Wire|BindGrant)\b', output)
            if (binds_credential or builds_binding) and not takes_policy:
                leaked.add(item['definition'])
    assert not leaked, f"Runner exports a fixed caller binding: {sorted(leaked)}"


VIA_KERNEL_SOURCE = '''pub opaque scoped type Proof {
    who: store.Caller
}

fn adapt_q[H, A, R](tx: store.Tx, h: H, c: store.Caller, take a: A, f: StaticFn[fn(store.Tx, H,
    Proof, take A) -> Result[runner.Answer[R], Capacity]]) -> Result[runner.Answer[R], Capacity] {
    (code.callable(f))(tx, h, Proof(who: clone(c)), take a)
}

fn adapt_t[H, A, R, E](mut tx: store.Tx, h: H, c: store.Caller, take a: A, f: StaticFn[fn(
    mut store.Tx, H, Proof, take A) -> Result[R, E]]) -> Result[R, E] {
    (code.callable(f))(mut tx, h, Proof(who: clone(c)), take a)
}

fn adapt_p[H, S, A, R, E](mut tx: store.Tx, h: H, c: store.Caller, boot: u64, session: S,
    take a: A, f: StaticFn[fn(mut store.Tx, H, Proof, u64, S, take A) -> Result[R, E]]) -> Result[
    R, E] {
    (code.callable(f))(mut tx, h, Proof(who: clone(c)), boot, session, take a)
}

pub fn reg_query[G: send, H: shareable + inert + send, A: codec, R: codec](
    mut r: runner.Registry[G, H], f: StaticFn[fn(store.Tx, H, Proof, take A) -> Result[
    runner.Answer[R], Capacity]], take slots: runner.Slots[H], n: u64, s: u64) -> Result[(),
    runner.RegisterError] {
    runner.query_as_via(mut r, f, f, adapt_q, take slots, n, s)
}

pub fn reg_transact_rec[G: send, H: shareable + inert + send, A: codec, R: codec, E: codec](
    mut r: runner.Registry[G, H], f: StaticFn[fn(mut store.Tx, H, Proof, take A) -> Result[R, E]],
    n: u64, s: u64) -> Result[(), runner.RegisterError] {
    runner.transact_via_recovered(mut r, f, f, adapt_t, n, s)
}

pub fn reg_transact_unrec[G: send, H: shareable + inert + send, A: codec, R: codec, E: codec](
    mut r: runner.Registry[G, H], f: StaticFn[fn(mut store.Tx, H, Proof, take A) -> Result[R, E]],
    n: u64, s: u64) -> Result[(), runner.RegisterError] {
    runner.transact_via_unrecovered(mut r, f, f, adapt_t, n, s)
}

pub fn reg_transact_part[G: send, H: shareable + inert + send, S: codec, A: codec, R: codec,
    E: codec](mut r: runner.Registry[G, H], f: StaticFn[fn(mut store.Tx, H, Proof, u64, S,
    take A) -> Result[R, E]], n: u64, s: u64) -> Result[(), runner.RegisterError] {
    runner.transact_via_participating(mut r, f, f, adapt_p, n, s)
}

pub fn trig_entry[H, A: codec, R, E](f: StaticFn[fn(mut store.Tx, H, Proof, take A) -> Result[R,
    E]]) -> Result[runner.triggers.Entry[A], std.codec.EncodeError] {
    let run: fn(mut store.Tx, H, store.Caller, take A, StaticFn[fn(mut store.Tx, H, Proof,
        take A) -> Result[R, E]]) -> Result[R, E] = adapt_t
    runner.triggers.transact_via(f, run)
}

pub fn client_q_entry[H: send, A: codec, R: codec](f: StaticFn[fn(store.Tx, H, Proof, take A) ->
    Result[runner.Answer[R], Capacity]], declared: runner.Slots[H]) -> runner.client.ViewEntry[A,
    R] {
    let run: fn(store.Tx, H, store.Caller, take A, StaticFn[fn(store.Tx, H, Proof, take A) ->
        Result[runner.Answer[R], Capacity]]) -> Result[runner.Answer[R], Capacity] = adapt_q
    runner.client.query_as_via_entry(f, run, declared)
}

pub fn fixture_q_entry[H: send, A: codec, R: codec](f: StaticFn[fn(store.Tx, H, Proof, take A) ->
    Result[runner.Answer[R], Capacity]], declared: runner.Slots[H]) -> runner.fixture.ViewEntry[A,
    R] {
    let run: fn(store.Tx, H, store.Caller, take A, StaticFn[fn(store.Tx, H, Proof, take A) ->
        Result[runner.Answer[R], Capacity]]) -> Result[runner.Answer[R], Capacity] = adapt_q
    runner.fixture.query_as_via_entry(f, run, declared)
}
'''

VIA_CONSUMER_SOURCE = '''pub type Handles: shareable + send {
    rows: store.Table[u64, u64]
}

fn read_row(tx: store.Tx, h: Handles, _p: via_kernel.Proof, take k: u64) -> Result[runner.Answer[
    Option[u64]], Capacity] {
    let v = result.unwrap(store.fetch(tx, h.rows, k))
    Ok(runner.Answer(value: v, covers: runner.covers()))
}

fn write_row(mut tx: store.Tx, h: Handles, _p: via_kernel.Proof, take k: u64) -> Result[u64, u64] {
    let _ = store.put(mut tx, h.rows, k, k)
    Ok(k)
}

fn write_part(mut tx: store.Tx, h: Handles, _p: via_kernel.Proof, _boot: u64, _session: u64,
    take k: u64) -> Result[u64, u64] {
    let _ = store.put(mut tx, h.rows, k, k)
    Ok(k)
}

pub fn register_all(mut r: runner.Registry[(), Handles]) -> Result[(), runner.RegisterError] {
    via_kernel.reg_query(mut r, code.describe(read_row), runner.slots(), 65536u64, 100000u64)?;
    via_kernel.reg_transact_rec(mut r, code.describe(write_row), 65536u64, 100000u64)?;
    via_kernel.reg_transact_unrec(mut r, code.describe(write_row), 65536u64, 100000u64)?;
    via_kernel.reg_transact_part(mut r, code.describe(write_part), 65536u64, 100000u64)?;
    let _ = via_kernel.trig_entry(code.describe(write_row));
    let _ = via_kernel.client_q_entry(code.describe(read_row), runner.slots());
    let _ = via_kernel.fixture_q_entry(code.describe(read_row), runner.slots());
    Ok(())
}
'''

VIA_EXPECTED = {
    'via_kernel/reg_query': [],
    'via_kernel/reg_transact_rec': [],
    'via_kernel/reg_transact_unrec': [],
    'via_kernel/reg_transact_part': [],
    'via_kernel/trig_entry': [],
    'via_kernel/client_q_entry': [],
    'via_kernel/fixture_q_entry': [],
}


def audit(work):
    prefix = work / 'toolchain'
    compiler = Path(os.environ['HIRSEL_BACKING_COMPILER']).resolve()
    for product in ['core-product', 'std-product']:
        subprocess.run([compiler, product, '--install', prefix], check=True, stdout=subprocess.DEVNULL)
    for archive in Path(os.environ['HIRSEL_BACKING_PACKAGES']).glob('*.hpkg'):
        shutil.copyfile(archive, prefix / 'core-packages' / archive.name)
    hirsel = prefix / 'hirsel'
    probe = work / 'probe'
    probe.mkdir()
    shutil.copyfile('core/programs/runner/tests/backing_authority.hirsel', probe / 'probe.hirsel')
    (probe / 'hirsel.hcfg').write_text('''pkg_v1.Package(
        name: "local/probe", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("probe.hirsel", "probe")],
        dependencies: [("runner", Toolchain(package: "runner", major: 1, authority: [])),
                       ("store", Toolchain(package: "store", major: 1, authority: []))])
''')
    via_work = work / 'via'
    via_kernel = via_work / 'via_kernel'
    via_kernel.mkdir(parents=True)
    (via_kernel / 'kernel.hirsel').write_text(VIA_KERNEL_SOURCE)
    (via_kernel / 'hirsel.hcfg').write_text('''pkg_v1.Package(
        name: "via.test/via_kernel", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [("kernel.hirsel", "via_kernel")],
        dependencies: [("std", Toolchain(package: "std", major: 1, authority: [])),
                       ("runner", Toolchain(package: "runner", major: 1, authority: [])),
                       ("store", Toolchain(package: "store", major: 1, authority: []))])
''')
    via_consumer = via_work / 'via_consumer'
    via_consumer.mkdir()
    (via_consumer / 'consumer.hirsel').write_text(VIA_CONSUMER_SOURCE)
    (via_consumer / 'hirsel.hcfg').write_text('''pkg_v1.Package(
        name: "via.test/consumer", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [("consumer.hirsel", "consumer")],
        dependencies: [("std", Toolchain(package: "std", major: 1, authority: [])),
                       ("runner", Toolchain(package: "runner", major: 1, authority: [])),
                       ("store", Toolchain(package: "store", major: 1, authority: [])),
                       ("via_kernel", Path(package: "via.test/via_kernel", major: 1, path: "../via_kernel",
                                           authority: []))])
''')
    (via_work / 'hirsel.hcfg').write_text('''pkg_v1.Workspace(
        members: ["via_kernel", "via_consumer"], root_package: Some(Package(
        name: "local/via_app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [("main.hirsel", "main")],
        dependencies: [("via_consumer", Path(package: "via.test/consumer", major: 1, path: "via_consumer",
                                             authority: []))])))
''')
    (via_work / 'main.hirsel').write_text('pub fn main() -> Result[(), Exit] { Ok(()) }\n')
    subprocess.run([hirsel, 'lock', '.'], cwd=via_work, check=True)
    subprocess.run([hirsel, 'check', 'via_consumer', '--frozen'], cwd=via_work, check=True)
    subprocess.run([hirsel, 'pack', 'via_consumer', '-o', str(via_work / 'via_consumer.hpkg'), '--frozen'],
                   cwd=via_work, check=True)
    via_report = json.loads(subprocess.check_output([hirsel, 'audit', '.', '--frozen', '--json'], cwd=via_work))['result']
    via_cards = {p['id']: p['card']['reached'] for p in via_report['packages']}
    for package, expected in [('via.test/via_kernel@1', VIA_EXPECTED),
                              ('via.test/consumer@1', {'consumer/register_all': []})]:
        reached = via_cards[package]
        assert all(row['unresolved'] is None for row in reached.values()), reached
        actual = {name: set(row['kinds']) for name, row in reached.items()}
        assert actual == {name: set(kinds) for name, kinds in expected.items()}, (package, actual, expected)

    disk = work / 'disk'
    disk.mkdir()
    for file in ['hirsel.hcfg', 'main.hirsel']:
        shutil.copyfile(Path('bench/place-density') / file, disk / file)
    (work / 'hirsel.hcfg').write_text(f'''pkg_v1.Workspace(
        members: ["probe", "disk"], root_package: Some(Package(
        name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")],
        dependencies: [("probe", Path(package: "local/probe", major: 1, path: "probe",
                                     authority: [{", ".join([*BUCKET, "Env"])}])),
                       ("disk", Path(package: "local/place_density", major: 1, path: "disk",
                                    authority: [{", ".join(DISK_PLACE)}]))])))
''')
    (work / 'main.hirsel').write_text('pub fn main() -> Result[(), Exit] { Ok(()) }\n')
    subprocess.run([hirsel, 'lock', '.'], cwd=work, check=True)
    interface = json.loads(subprocess.check_output(
        [hirsel, 'inspect', 'runner', '--interface', '--json', '--frozen'], cwd=probe))['result']
    check_binding_interface(interface)
    constructors = {item['name'] for module in interface['modules'] for item in module['items']
                    if item['kind'] == 'function' and '->' in item['signature']
                    and re.search(r'\bBacking\b', item['signature'].rsplit('->', 1)[1])}
    assert constructors == BACKINGS.keys(), (constructors, BACKINGS.keys())

    report = json.loads(subprocess.check_output([hirsel, 'audit', '.', '--frozen', '--json'], cwd=work))['result']
    cards = {p['id']: p['card']['reached'] for p in report['packages']}
    assert cards.keys().isdisjoint({'hirsel.ai/runner_fixtures@1', 'hirsel.ai/checkbox@1'}), cards.keys()
    # A describe-only caller still reaches the Env read in its named factory.
    # The factory also takes Stdout, which it never uses (packages §11).
    placement = cards['local/probe@1'].pop('probe/describe_place')
    assert placement['unresolved'] is None, placement
    assert set(placement['kinds']) & {'Env', 'Stdout'} == {'Env'}, placement
    for package, expected in [('local/probe@1', {f'probe/{k}': v for k, v in BACKINGS.items()}),
                              ('local/place_density@1', {'main/main': DISK_PLACE})]:
        reached = cards[package]
        assert all(row['unresolved'] is None for row in reached.values()), reached
        actual = {name: set(row['kinds']) for name, row in reached.items()}
        assert actual == {name: set(kinds) for name, kinds in expected.items()}, (
            package, actual, expected, {name: row.get('witness') for name, row in reached.items()})


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='runner-backing-authority-') as directory:
        audit(Path(directory).resolve())
