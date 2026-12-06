"""Qualify Store Directory publication and process-crash recovery on APFS."""

import argparse
from contextlib import contextmanager
import errno
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import time

from history import History, require

SLOTS = ('MANIFEST.a', 'MANIFEST.b')
CUTS = ('1-before', '1-after', '2-before', '2-after')
CASES = ('mirrored', *CUTS, 'enospc')
FILE_SYNC = 'FULLFSYNC MANIFEST.tmp file 0 0'
DIR_SYNC = 'FULLFSYNC . directory 0 0'
MINUTES = {'qualification': (0,), 'deep': (180, 180, 180)}
BUSY_DELAYS = (0.25, 0.5, 1, 2, None)
PRESSURE_IMAGES = 3
DISK_NODE = re.compile(r'(/dev/disk[0-9]+)(?:s[0-9]+)?')
HOLDER_TOOLS = re.compile(r'fsck|mds|apfs|diskimage|fseventsd|hdiutil|diskarbitration|storagekit',
                          re.IGNORECASE)


def command(*args, **kwargs):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, **kwargs).stdout


def image_error(error):
    diagnostic = error.stderr.decode(errors='replace').rstrip()
    print(diagnostic, file=sys.stderr, flush=True)
    return diagnostic


def image_busy(error, diagnostic):
    return (error.returncode in (1, errno.EBUSY)
            and any(line.startswith('hdiutil: ') and line.endswith(' - Resource busy')
                    for line in diagnostic.splitlines()))


def image_records(image):
    info = plistlib.loads(command('hdiutil', 'info', '-plist'))
    return [row for row in info['images'] if Path(row['image-path']).resolve() == image]


def record_devices(record):
    nodes = (DISK_NODE.fullmatch(row.get('dev-entry', '')) for row in record['system-entities'])
    return {node[1] for node in nodes if node}


def image_attached(image, device, sole=True):
    records = image_records(image)
    if not records:
        return False
    require(not sole or len(records) == 1, f'multiple attachments for {image}')
    require(any(device in record_devices(row) for row in records),
            f'{image} is no longer bound to its attached device {device}')
    return True


def probe(*args):
    try:
        proc = subprocess.run(args, capture_output=True, timeout=30)
        return (proc.stdout + proc.stderr).decode(errors='replace').rstrip() or f'(exit {proc.returncode})'
    except (OSError, subprocess.SubprocessError) as error:
        return f'({error})'


def holders(image, device, stage):
    """Name what keeps a busy image attached; best effort, never raises."""
    try:
        nodes = sorted({row['dev-entry'] for record in image_records(image)
                        for row in record['system-entities'] if row.get('dev-entry')} | {device})
    except Exception as error:  # noqa: BLE001 - the capture must not replace the busy error
        nodes = [device]
        print(f'image registry unavailable: {error}', file=sys.stderr)
    raw = [node.replace('/dev/disk', '/dev/rdisk', 1) for node in nodes]
    mounts = [line for line in probe('mount').splitlines()
              if any(line.startswith(f'{node} ') for node in nodes)]
    processes = [line for line in probe('ps', '-axo', 'pid,ppid,stat,etime,comm').splitlines()
                 if HOLDER_TOOLS.search(line.rsplit('/', 1)[-1])]
    return '\n'.join([f'APFS busy holders of {image} at {device} ({stage}); nodes {nodes}',
                      f'mounted: {mounts or "no"}',
                      'lsof:', probe('sudo', '-n', 'lsof', '-n', '--', *nodes, *raw),
                      'disk daemons:', *processes])


def detach(image, device, sole=True, stage='detach'):
    require(image_attached(image, device, sole), f'{image} disappeared before detach of {device}')
    captured = None
    for delay in BUSY_DELAYS:
        # The last bounded attempt forces the ejection.
        force = ('-force',) if delay is None else ()
        try:
            command('hdiutil', 'detach', *force, device, stderr=subprocess.PIPE)
        except subprocess.CalledProcessError as error:
            diagnostic = image_error(error)
            busy = image_busy(error, diagnostic)
            missing = diagnostic == 'hdiutil: detach failed - No such file or directory'
            if not (busy or missing):
                raise
            if not image_attached(image, device, sole):
                return
            if busy and captured is None:
                # The first busy names the holder, even when a later attempt recovers.
                captured = holders(image, device, stage)
                print(captured, file=sys.stderr, flush=True)
            if not busy or delay is None:
                if captured is not None:
                    error.add_note(captured)
                raise
            time.sleep(delay)
            if not image_attached(image, device, sole):
                return
        else:
            require(not image_attached(image, device, sole), f'{image} is still attached at {device}')
            return


def release_image(image):
    """Eject every attachment that a failed create or attach left on this path."""
    for record in image_records(image):
        devices = sorted(record_devices(record))
        print(f'releasing stale attachment of {image}: {devices}', file=sys.stderr, flush=True)
        for device in devices:
            if image_attached(image, device, sole=False):
                detach(image, device, sole=False)
    require(not image_records(image), f'{image} is still attached after release')
    image.unlink(missing_ok=True)


def create_image(root, name):
    # A busy create can leave its formatting attachment behind. Release it and
    # format a fresh path, so no retry ever shares an image with a failed attempt.
    for attempt, delay in enumerate(BUSY_DELAYS):
        image = root / f'scratch-{attempt}.sparseimage'
        try:
            command('hdiutil', 'create', '-size', '96m', '-type', 'SPARSE', '-fs', 'APFS',
                    '-volname', name, image, stderr=subprocess.PIPE)
            return image
        except subprocess.CalledProcessError as error:
            if not image_busy(error, image_error(error)) or delay is None:
                raise
            release_image(image)
            time.sleep(delay)


def attach(image, volume):
    require(not image_records(image), f'refusing to attach {image} over a stale attachment')
    command('hdiutil', 'attach', '-nobrowse', '-mountpoint', volume, image)
    info = plistlib.loads(command('diskutil', 'info', '-plist', volume))
    require(info['FilesystemType'] == 'apfs' and Path(info['MountPoint']).resolve() == volume,
            f'expected a mounted APFS image at {volume}')
    # The first attach entity can be a synthesized APFS volume. Eject the physical
    # backing disk, which survives the volume unmount phase of hdiutil detach.
    stores = info['APFSPhysicalStores']
    require(len(stores) == 1, f'expected a single APFS physical store at {volume}: {stores}')
    node = DISK_NODE.fullmatch(f"/dev/{stores[0]['APFSPhysicalStore']}")
    require(node, f'invalid APFS physical store at {volume}: {stores}')
    device = node[1]
    require(image_attached(image, device), f'attachment of {image} to {device} was not registered')
    return device


@contextmanager
def scratch_image(root, case):
    volume = root / 'volume'
    volume.mkdir()
    image = create_image(root, f'Hirsel APFS {root.name}')
    device = None

    def remount():
        nonlocal device
        previous, device = device, None
        detach(image, previous, stage=f'{case} remount')
        device = attach(image, volume)

    try:
        device = attach(image, volume)
        yield volume, remount
    finally:
        if device is not None:
            detach(image, device, stage=f'{case} release')
        else:
            release_image(image)


def fixture(image, witness, store, mode, data=b'', **settings):
    env = os.environ | {'DYLD_INSERT_LIBRARIES': str(witness), 'CHAOS_STORE': str(store),
                        'CHAOS_CUT': '', 'CHAOS_FILL': ''} | settings
    proc = subprocess.run([image, mode], input=data, cwd=store, capture_output=True, env=env)
    err = proc.stderr.decode(errors='replace')
    events = [line.removeprefix('APFS ') for line in err.splitlines() if line.startswith('APFS ')]
    return proc.returncode, proc.stdout.decode(), events, err


class PressureNotEstablished(Exception):
    """The kernel admitted every manifest write, so the image never reached ENOSPC."""


def pressure_admitted(events):
    # Only a write the kernel accepted can excuse a case. A refused write followed
    # by a served checkpoint remains the Store's verdict.
    writes = [int(e.split()[2]) for e in events if e.startswith('WRITE MANIFEST.tmp ')]
    return bool(writes) and all(n >= 0 for n in writes)


def expect_exit(reply, status):
    rc, out, _, err = reply
    require(rc == status, f'fixture exit {rc}, expected {status}\n{out}\n{err}')


def manifests(store):
    state = {}
    for name in (*SLOTS, 'MANIFEST.tmp'):
        path = store / name
        if not path.exists():
            continue
        raw = path.read_bytes()
        # The 16-byte frame prefix precedes the HEADER described in STORE-FORMAT §2.3.
        # A failed ENOSPC write can leave a partial temp file.
        generation = (int.from_bytes(raw[56:64], 'little')
                      if len(raw) >= 72 and raw[16:24] == b'HIRSTORE' and raw[28] == 1 else None)
        state[name] = (generation, hashlib.sha256(raw).hexdigest())
    require(all(state.get(name, (None,))[0] is not None for name in SLOTS),
            f'missing or malformed manifest slot: {state}')
    return state


def publication_trace(events, slots, cut=None):
    expected = []
    for ordinal, slot in enumerate(slots, 1):
        expected.append(FILE_SYNC)
        if cut == f'{ordinal}-before':
            expected.append(f'CUT {ordinal} before {slot}')
            break
        expected.append(f'RENAME {ordinal} {slot} 0 0')
        if cut == f'{ordinal}-after':
            expected.append(f'CUT {ordinal} after {slot}')
            break
        expected.append(DIR_SYNC)
    relevant = [e for e in events if e.startswith(('RENAME ', 'CUT ', 'FULLFSYNC MANIFEST.tmp ',
                                                    'FULLFSYNC . '))]
    start = next((i for i, e in enumerate(relevant) if not e.startswith('FULLFSYNC . ')), 0)
    # A completed checkpoint can sync the directory again when reclaiming old files.
    trace = relevant[start:]
    require(trace[:len(expected)] == expected and
            (trace[len(expected):] == [] if cut else all(e == DIR_SYNC for e in trace[len(expected):])),
            f'expected publication {expected}, observed {relevant}')
    return trace


def check_cut(before, after, cut):
    generation = before[SLOTS[0]][0] + 1
    slots = (SLOTS[generation % 2], SLOTS[1 - generation % 2])
    require(before[slots[0]] == before[slots[1]], f'baseline must have two equal slots: {before}')
    if cut is None:
        require(after[slots[0]] == after[slots[1]] and after[slots[0]][0] == generation and
                'MANIFEST.tmp' not in after, f'checkpoint did not mirror generation {generation}: {after}')
    else:
        count = CUTS.index(cut) // 2
        if cut.endswith('after'):
            count += 1
        new = after.get('MANIFEST.tmp', (None,)) if cut.endswith('before') else after[slots[count - 1]]
        require(new[0] == generation, f'cut did not stage generation {generation}: {after}')
        require(all(after[name] == (new if i < count else before[name]) for i, name in enumerate(slots)),
                f'cut left incorrect slots: {before} -> {after}')
        require(('MANIFEST.tmp' in after) == cut.endswith('before'), f'incorrect temp state: {after}')
    return slots


def record_ack(history, op, reply):
    require(sum(line.startswith('ACK ') for line in reply[1].splitlines()) == 1,
            f'expected one durable reply for {op}: {reply[1]}')
    journal = [e for e in reply[2] if e.startswith('FULLFSYNC j-') and e.endswith(' file 0 0')
               and e.split()[1][2:].isdigit()]
    require(journal, f'missing journal F_FULLFSYNC for {op}: {reply}')
    history.returned(op, reply[1])
    return journal


def recovery_case(executable, witness, root, case, op):
    with scratch_image(root, case) as (volume, remount):
        store = volume / 'store'
        store.mkdir()
        reply = fixture(executable, witness, store, 'init')
        expect_exit(reply, 0)
        base = reply[1].split()
        require(len(base) == 2 and base[0] == 'BASE', f'incorrect initial response: {reply[1]}')
        history = History(root / 'history.ndjson', int(base[1]))
        journal_syncs = []
        traces = []
        last = manifests(store)
        initial = last
        for offset in range(2 if case == 'mirrored' else 1):
            # The second overlapping transaction is acknowledged by the writer
            # that then checkpoints, encounters ENOSPC, or exits at the cut.
            first = op + offset * 14
            history.invoke(first)
            reply = fixture(executable, witness, store, 'serve', bytes([first]))
            expect_exit(reply, 0)
            journal_syncs.append(record_ack(history, first, reply))
            second = first + 3
            history.invoke(second)
            cut = case if case in CUTS else None
            pressure = case == 'enospc'
            filler = volume / 'fill'
            reply = fixture(executable, witness, store, 'pressure' if pressure else 'serve',
                            bytes([second, 0]), CHAOS_CUT=cut or '',
                            CHAOS_FILL=str(filler) if pressure else '')
            if pressure and pressure_admitted(reply[2]):
                raise PressureNotEstablished(reply[2])
            expect_exit(reply, 4 if pressure else 86 if cut else 0)
            journal_syncs.append(record_ack(history, second, reply))
            status = [line for line in reply[1].splitlines() if not line.startswith(('FRAME ', 'ACK '))]

            if pressure:
                fills = [e.split() for e in reply[2] if e.startswith('FILL ')]
                require(len(fills) == 1 and int(fills[0][1]) == filler.stat().st_size > 0
                        and int(fills[0][2]) == errno.ENOSPC, f'no APFS fill ENOSPC: {reply}')
                require(f'WRITE MANIFEST.tmp -1 {errno.ENOSPC}' in reply[2] and
                        status == ['READY', 'CHECKPOINT Poisoned'] and
                        not any(e.startswith('RENAME ') for e in reply[2]),
                        f'checkpoint did not fail before manifest publication: {reply}')
                traces.append(reply[2])
                filler.unlink()
            else:
                expected_output = ['READY'] if cut else ['READY', 'CUT']
                require(status == expected_output, f'incorrect checkpoint response: {reply}')
                current = manifests(store)
                slots = check_cut(last, current, cut)
                traces.append(publication_trace(reply[2], slots, cut))
                if offset == 0 and case == 'mirrored':
                    last = current

        remount()
        cold = manifests(store)
        if case == 'enospc':
            require(all(cold[name] == initial[name] for name in SLOTS),
                    f'ENOSPC changed the live manifest slots: {cold}')
        else:
            require(cold == current, f'manifest state changed across remount: {current} -> {cold}')
            check_cut(last, cold, cut)

        dump = fixture(executable, witness, store, 'dump')
        expect_exit(dump, 0)
        oracle = history.verify(dump[1])
        expected = 4 if case == 'mirrored' else 2
        require(oracle['acked'] == oracle['recovered'] == expected, f'incomplete recovery: {oracle}')
        return dict(case=case, initial=initial, cold=cold, native=traces,
                    journal_syncs=journal_syncs, **oracle)


def run(executable, output, mode, shard):
    minutes = MINUTES[mode][shard]
    output.mkdir()
    with tempfile.TemporaryDirectory(prefix='hirsel-apfs-') as scratch:
        scratch = Path(scratch).resolve()
        witness = scratch / 'apfs_witness.dylib'
        command('xcrun', 'clang', '-arch', 'arm64', '-Wall', '-Wextra', '-Werror', '-dynamiclib',
                Path(__file__).with_name('apfs_witness.c'), '-o', witness)
        command('codesign', '--force', '--sign', '-', executable)
        command('codesign', '--verify', '--strict', executable)
        started = time.monotonic()
        cycles = 0
        with (output / 'cases.ndjson').open('x') as receipts:
            while True:
                for case in CASES:
                    for image in range(1, PRESSURE_IMAGES + 1):
                        # Preserve a failed cell so recursive cleanup cannot cross a live mount.
                        root = Path(tempfile.mkdtemp(prefix='hirsel-apfs-case-')).resolve()
                        try:
                            row = recovery_case(executable, witness, root, case,
                                                1 + (shard * 73 + cycles * 11) % 234)
                        except PressureNotEstablished as missed:
                            print(f'APFS cycle {cycles} {case}: pressure not established in image '
                                  f'{image}: {missed}', flush=True)
                            row = None
                        shutil.rmtree(root)
                        if row is not None:
                            break
                    require(row is not None, f'APFS pressure not established in {PRESSURE_IMAGES} images')
                    print(json.dumps(dict(cycle=cycles, images=image, **row)), file=receipts, flush=True)
                cycles += 1
                elapsed = time.monotonic() - started
                print(f'APFS cycle {cycles}: {len(CASES)} cases passed, {elapsed:.1f} seconds elapsed',
                      flush=True)
                if elapsed >= minutes * 60:
                    break
        (output / 'completed.json').write_text(json.dumps(dict(mode=mode, shard=shard, cycles=cycles,
                                                                elapsed=elapsed)) + '\n')


def aggregate(root, mode, attempt):
    prefix = f'store-apfs-evidence-{attempt}'
    expected = {f'{prefix}-{shard}' for shard in range(len(MINUTES[mode]))}
    require({p.name for p in root.iterdir()} == expected, f'expected APFS evidence directories: {expected}')
    summary = []
    for shard, minutes in enumerate(MINUTES[mode]):
        folder = root / f'{prefix}-{shard}'
        completed = json.loads((folder / 'completed.json').read_text())
        cycles = completed['cycles']
        require(completed['mode'] == mode and completed['shard'] == shard and cycles > 0
                and completed['elapsed'] >= minutes * 60, f'incomplete APFS shard: {completed}')
        rows = [json.loads(line) for line in (folder / 'cases.ndjson').read_text().splitlines()]
        require([(row['cycle'], row['case']) for row in rows] ==
                [(i, name) for i in range(cycles) for name in CASES], f'incomplete APFS case rows: {folder}')
        require(all(row['native'] and len(row['journal_syncs']) == row['acked'] == row['recovered'] ==
                    (4 if row['case'] == 'mirrored' else 2) and row['acked_loss'] == 0 for row in rows),
                f'APFS rows lack native witnesses or complete recovery: {folder}')
        summary.append(f'- Shard {shard}: {cycles} cycles, {len(rows)} passed cases, '
                       f'{sum(row["acked"] for row in rows)} durable acknowledgements recovered.')
    return '\n'.join(['## Store APFS process-crash qualification', *summary])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    qualify = commands.add_parser('run')
    qualify.add_argument('fixture', type=Path)
    qualify.add_argument('output', type=Path)
    qualify.add_argument('mode', choices=MINUTES)
    qualify.add_argument('shard', type=int)
    gate = commands.add_parser('aggregate')
    gate.add_argument('root', type=Path)
    gate.add_argument('mode', choices=MINUTES)
    gate.add_argument('attempt', type=int)
    args = parser.parse_args()
    if args.command == 'run':
        require(0 <= args.shard < len(MINUTES[args.mode]), f'invalid shard: {args.shard}')
        run(args.fixture.resolve(), args.output, args.mode, args.shard)
    else:
        print(aggregate(args.root, args.mode, args.attempt))


if __name__ == '__main__':
    main()
