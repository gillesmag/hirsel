"""Independent AP3/AP14 frame accounting for the fixed R6 workload."""
from collections import Counter
import ctypes
from dataclasses import dataclass
from functools import cache
from struct import pack, unpack_from

PACK_HEADER = 72
FRAME_HEADER = 16
PAGE = 0x0021
TARGET = 4096
COMMITS = 64
DISK_FORMAT = 21
# STORE-FORMAT.md, MANIFEST fields (AP14), as payload offsets: the fixed fields
# from generation through `packs` end at the branch count, and each PagePtr is
# 36 bytes (AP20).
NEXT_STAMP = 24
NEXT_PACK = 40
PACKS_ROOT = 192
BRANCHES = 228
# A branch record: id u32, name str, parent u32, forked_at, version, at u64,
# then its three roots, then the transition byte.
BRANCH_ROOTS = BRANCHES + 4 + 4 + 2 + 4 + 3 * 8
PAGE_PTR = 36


@dataclass
class Page:
    place: tuple
    width: int
    role: str
    level: int
    children: list


def frames(raw):
    offset = PACK_HEADER
    while offset < len(raw):
        kind, version, width = unpack_from('<HHI', raw, offset)
        end = offset + FRAME_HEADER + width
        if kind != PAGE or version != 1 or end > len(raw):
            raise ValueError('R6 uses only PAGE frames with inline values')
        yield offset, raw[offset + FRAME_HEADER:end]
        offset = end


# The two MANIFEST slots (store-manifest.hirsel MANIFEST_A/MANIFEST_B).
SLOTS = ('MANIFEST.a', 'MANIFEST.b')
MANIFEST_FIXED = 244
META_LIMIT = 16777216
MANIFEST_LIMIT = MANIFEST_FIXED + META_LIMIT
ORIGIN_KIND = 0x0071
ORIGIN_PAYLOAD = 150
UNKNOWN_ROOM = 1048576
SLOT_FILE_LIMIT = PACK_HEADER + FRAME_HEADER + MANIFEST_LIMIT + 20 + FRAME_HEADER + ORIGIN_PAYLOAD + UNKNOWN_ROOM
# disk_kind_limit's fixed rows. Kinds outside it (history, archive and stream
# kinds) take the unknown-kind rule; none belongs in a MANIFEST file.
KIND_LIMIT = {
    0x0001: 56, 0x0011: 16777280, 0x0012: 8, 0x0013: 281, 0x0021: 8384, 0x0022: 16711688,
    0x0023: 1048576 - 16, 0x0031: MANIFEST_LIMIT, 0x0040: 24, 0x0070: 4, 0x0071: ORIGIN_PAYLOAD,
    0x0080: 164, 0x0081: 1048832, 0x0082: 2097480, 0x0083: 20, 0x0084: 16715784, 0x0085: 16715784,
    0x0086: 1048832, 0x0087: 16715784, 0x0088: 1048832, 0x0089: 16715784, 0x008B: 1048832,
}
# disk_page_kind's known kinds: any of these except the expected 0x0031 is corrupt.
PAGE_KNOWN = {0x0011, 0x0012, 0x0013, 0x0021, 0x0022, 0x0023, 0x0031, 0x0040, 0x0060, 0x0070,
              *range(0x0080, 0x0086)}


class SlotCorrupt(ValueError):
    """The store's Corrupt failure: the slot is invalid and the other slot decides."""


class SlotRefused(ValueError):
    """The store's NewStore/Unsupported failure: selection stops, as the store's does."""


@cache
def xxh3():
    digest = ctypes.CDLL('libxxhash.so.0').XXH3_64bits
    digest.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
    digest.restype = ctypes.c_uint64
    assert digest(b'', 0) == 0x2D06800538D394C2
    return digest


def frame(name, ctx, raw, at):
    """disk_frame_bytes: the frame head rules, its kind limit and its checksum."""
    if at > len(raw) or len(raw) - at < FRAME_HEADER:
        raise SlotCorrupt(f'{name}@{at}: truncated frame head')
    kind, flags, size, check = unpack_from('<HHIQ', raw, at)
    if kind == 0:
        raise SlotCorrupt(f'{name}@{at}: frame kind 0')
    if flags & 0xFFFE:
        raise SlotCorrupt(f'{name}@{at}: frame flags {flags}')
    limit = KIND_LIMIT.get(kind)
    if (size > limit) if limit is not None else (flags & 1 == 0 and size > 65536):
        raise SlotCorrupt(f'{name}@{at}: frame kind {kind:#06x} is {size} bytes')
    if size > len(raw) - at - FRAME_HEADER:
        raise SlotCorrupt(f'{name}@{at}: truncated frame')
    end = at + FRAME_HEADER + size
    sealed = pack('<QQBQQ', *ctx, at) + raw[at:at + 8] + raw[at + FRAME_HEADER:end]
    if xxh3()(sealed, len(sealed)) != check:
        raise SlotCorrupt(f'{name}@{at}: frame checksum')
    return kind, flags, at + FRAME_HEADER, end


def read_header(name, raw):
    """disk_read_header for role 1 (MANIFEST): the store key and file seq."""
    if len(raw) < PACK_HEADER:
        raise SlotCorrupt(f'{name}: truncated header')
    hi, lo, seq = unpack_from('<QQ', raw, 32) + unpack_from('<Q', raw, 56)
    kind, flags, _, end = frame(name, (hi, lo, 1, seq), raw, 0)
    if KIND_LIMIT.get(kind) is None and flags & 1:
        raise SlotRefused(f'{name}: unsupported header kind {kind:#06x}')
    if kind != 1 or end != PACK_HEADER or raw[16:24] != b'HIRSTORE' or raw[28] != 1 or raw[30:32] != bytes(2):
        raise SlotCorrupt(f'{name}: header')
    disk_format, = unpack_from('<I', raw, 24)
    if disk_format != DISK_FORMAT:
        raise SlotRefused(f'R6 expected a format-{DISK_FORMAT} MANIFEST, found format {disk_format} in {name}')
    if raw[29] or unpack_from('<Q', raw, 48)[0]:
        raise SlotRefused(f'{name}: unsupported header feature or epoch')
    if unpack_from('<Q', raw, 64)[0]:
        raise SlotCorrupt(f'{name}: header previous end')
    return hi, lo, seq


def origin_valid(payload, flags, store):
    """decode_restore_origin and restore_origin_from_payload."""
    if len(payload) != ORIGIN_PAYLOAD or flags != 1 or unpack_from('<QQ', payload) == store:
        return False
    binding, = unpack_from('<Q', payload, 16)
    base, unit = unpack_from('<Q', payload, 45)[0], unpack_from('<Q', payload, 61)[0]
    capture, incarnation = payload[109:125], payload[126:142]
    stamp, = unpack_from('<Q', payload, 142)
    if base == 0 or unit == 0 or payload[44] > 1 or (binding and capture != bytes(16)):
        return False
    blank = incarnation == bytes(16)
    return {0: blank and stamp == 0, 1: not blank and stamp != 0 and binding != 0,
            2: not blank and stamp == 0 and binding != 0}.get(payload[125], False)


def read_slot(directory, name):
    """read_manifest_slot: None when absent, else (generation, store key,
    MANIFEST payload, has origin).

    Raises SlotCorrupt where the store's slot is SlotCorrupt and SlotRefused
    (or OSError) where the store's read fails outright."""
    try:
        raw = (directory / name).read_bytes()
    except FileNotFoundError:
        return None
    if len(raw) > SLOT_FILE_LIMIT:
        raise SlotCorrupt(f'{name}: larger than a MANIFEST file can be')
    # disk_read_page_manifest
    hi, lo, seq = read_header(name, raw)
    ctx = (hi, lo, 1, seq)
    found = origin = None
    fence = room = 0
    at = PACK_HEADER
    while at < len(raw):
        kind, flags, start, end = frame(name, ctx, raw, at)
        payload = raw[start:end]
        if kind == 0x0070:
            if fence or flags != 1 or len(payload) != 4 or not unpack_from('<I', payload)[0]:
                raise SlotCorrupt(f'{name}@{at}: fence')
            fence, = unpack_from('<I', payload)
        elif kind == ORIGIN_KIND:
            if origin is not None or not origin_valid(payload, flags, (hi, lo)):
                raise SlotCorrupt(f'{name}@{at}: restore origin')
            origin = payload
        elif kind == 1:
            raise SlotCorrupt(f'{name}@{at}: second header')
        elif kind == 0x0031:
            if flags != 1 or found is not None:
                raise SlotCorrupt(f'{name}@{at}: MANIFEST frame')
            found = manifest_payload(name, payload, seq)
        elif kind in PAGE_KNOWN:
            raise SlotCorrupt(f'{name}@{at}: kind {kind:#06x} in a MANIFEST')
        elif flags:
            raise SlotRefused(f'{name}@{at}: unsupported kind {kind:#06x}')
        else:
            room += end - at
            if room > UNKNOWN_ROOM:
                raise SlotCorrupt(f'{name}@{at}: unknown frames past their room')
        at = end
    if fence > 2:
        raise SlotRefused(f'{name}: unsupported fence {fence}')
    if found is None:
        raise SlotCorrupt(f'{name}: no MANIFEST frame')
    return seq, (hi, lo), found, origin is not None


def manifest_payload(name, payload, seq):
    """decode_page_manifest's leading checks (generation, limits, account sum)."""
    if len(payload) > MANIFEST_LIMIT or len(payload) < 72:
        raise SlotCorrupt(f'{name}: MANIFEST payload length {len(payload)}')
    generation, _, meta, inline, _ = unpack_from('<QIIII', payload)
    if generation != seq:
        raise SlotCorrupt(f'{name}: generation {generation} in file seq {seq}')
    memory, tiered = unpack_from('<QQ', payload, 56)
    if inline > 1024 or len(payload) > MANIFEST_FIXED + meta or memory + tiered >= 1 << 64:
        raise SlotCorrupt(f'{name}: MANIFEST limits')
    return payload


def select_manifest(directory):
    """select_manifest_slot (store-manifest.hirsel): both valid, B only when
    its generation is strictly higher; one valid, that one; neither, A's
    corruption, else B's, else not found. Returns (header store key, payload,
    has origin) of the selected slot."""
    read = []
    for name in SLOTS:
        try:
            read.append(read_slot(directory, name))
        except SlotCorrupt as corrupt:
            read.append(corrupt)
    a, b = read
    valid_a, valid_b = (isinstance(slot, tuple) for slot in read)
    if valid_a and valid_b:
        return b[1:] if b[0] > a[0] else a[1:]
    if valid_a:
        return a[1:]
    if valid_b:
        return b[1:]
    if a is not None:
        raise a
    if b is not None:
        raise b
    raise FileNotFoundError(f'{directory} has neither MANIFEST slot')


def manifest_exists(directory):
    """manifest_exists: either slot opens for reading."""
    for name in SLOTS:
        try:
            with (directory / name).open('rb'):
                return True
        except FileNotFoundError:
            pass
    return False


class Manifest:
    def __init__(self, directory):
        self.directory = directory
        self.packs = {}
        self.pages = {}
        self.pack_rows = {}
        _, manifest, origin = select_manifest(directory)
        if origin:
            raise ValueError('R6 expected a store with no restore origin')
        self.next_stamp = unpack_from('<Q', manifest, NEXT_STAMP)[0]
        self.next_pack = unpack_from('<Q', manifest, NEXT_PACK)[0]
        branches, branch_id, name_length = unpack_from('<IIH', manifest, BRANCHES)
        roots = BRANCH_ROOTS + name_length
        # After main's roots: its transition byte, a zero pin count, streams_max
        # u64 and no keyed-root records.
        tail = roots + 3 * PAGE_PTR
        if (branches, branch_id) != (1, 0) or manifest[tail:tail + 5] != bytes(5) or len(manifest) != tail + 13:
            raise ValueError('R6 expected only the main branch with no pins or keyed roots')
        self.walk(manifest, PACKS_ROOT, 'pack_list')
        self.walk(manifest, roots, 'map')
        self.walk(manifest, roots + PAGE_PTR, 'streams')
        self.walk(manifest, roots + 2 * PAGE_PTR, 'catalog')

    def pack(self, seq):
        if seq not in self.packs:
            raw = (self.directory / f'p-{seq}').read_bytes()
            self.packs[seq] = dict(frames(raw))
        return self.packs[seq]

    def walk(self, parent, field, role):
        pack, offset, width, _, stamp = unpack_from('<QQIQQ', parent, field)
        if stamp == 0:
            return None
        if stamp in self.pages:
            existing = self.pages[stamp]
            if (existing.place, existing.width, existing.role) != ((pack, offset), width, role):
                raise ValueError(f'R6 conflicting references to stamp {stamp}')
            return stamp
        raw = self.pack(pack)[offset]
        level, _, count, prefix, _, found = unpack_from('<BBHHHQ', raw)
        if (width, stamp) != (len(raw), found):
            raise ValueError(f'R6 location does not resolve stamp {stamp}')
        children = []
        for slot in range(count):
            entry = unpack_from('<H', raw, len(raw) - 2 * (count - slot))[0]
            suffix = unpack_from('<H', raw, entry)[0]
            cell = entry + 2 + suffix
            if level:
                children.append(self.walk(raw, cell, role))
                continue
            tag, size = unpack_from('<BH', raw, cell)
            if tag != 0:
                raise ValueError('R6 expected an inline leaf value')
            value = cell + 3
            if role == 'map':
                child = self.walk(raw, value, 'collection')
                if child is not None:
                    children.append(child)
            elif role == 'pack_list':
                key = raw[24:24 + prefix] + raw[entry + 2:cell]
                self.pack_rows[key] = raw[value:value + size]
        self.pages[stamp] = Page((pack, offset), width, role, level, children)
        return stamp


def height(before, after, role):
    return max((p.level + 1 for image in (before, after)
                for p in image.pages.values() if p.role == role), default=0)


def relocation_closure(before, after):
    # Project the surviving stamps back into the old files and compute
    # AP16's sparse-pack ratio from frame widths, including dead frames.
    live = Counter()
    for stamp, page in before.pages.items():
        if stamp in after.pages:
            live[page.place[0]] += page.width
    sparse = {
        seq for seq, pack in before.packs.items()
        if len(pack) > 1 and 0 < 2 * live[seq] < sum(map(len, pack.values()))
    }
    # MANIFEST traversal records children before parents. Fresh ancestors
    # already count toward their own path's L5 bound.
    closure = set()
    for stamp, page in after.pages.items():
        old = before.pages.get(stamp)
        if old and (old.place[0] in sparse or closure.intersection(page.children)):
            closure.add(stamp)
    return closure


def check_r6(before, after):
    closure = relocation_closure(before, after)
    emitted = Counter()
    written = 0
    for seq in range(before.next_pack, after.next_pack):
        pack = after.pack(seq)
        written += PACK_HEADER
        for offset, raw in pack.items():
            stamp = unpack_from('<Q', raw, 8)[0]
            page = after.pages.get(stamp)
            if page is None or page.place != (seq, offset):
                raise ValueError(f'R6 emitted an unreachable or duplicate PAGE, stamp {stamp}')
            if stamp < before.next_stamp:
                if stamp not in closure:
                    raise ValueError(f'R6 relocated stamp {stamp} outside the AP16 closure')
                emitted['relocation'] += 1
            else:
                emitted[page.role] += 1
            written += FRAME_HEADER + len(raw)

    edits = sum(before.pack_rows.get(key) != after.pack_rows.get(key)
                for key in before.pack_rows.keys() | after.pack_rows.keys())
    # R6 overwrites fixed-size values at existing keys. The optional index
    # uses id % 4, which does not change when the balance changes (i = 0).
    bounds = {
        'collection': COMMITS * (3 * height(before, after, 'collection') + 1),
        'map': COMMITS * (3 * height(before, after, 'map') + 1),
        'pack_list': edits * (3 * height(before, after, 'pack_list') + 1),
        'streams': 0,
        'catalog': 0,
        'relocation': len(closure),
    }
    num_pages = emitted.total()
    byte_bound = num_pages * (TARGET + FRAME_HEADER) + PACK_HEADER * (after.next_pack - before.next_pack)
    violations = [f'{role} pages {emitted[role]} > {bound}'
                  for role, bound in bounds.items() if emitted[role] > bound]
    if written > byte_bound:
        violations.append(f'pack bytes {written} > {byte_bound}')
    return dict(page_counts={role: emitted[role] for role in bounds}, page_bounds=bounds,
                pack_bytes=written, new_pages=num_pages, pack_byte_bound=byte_bound,
                pack_list_row_edits=edits,
                r6_violations=violations)
