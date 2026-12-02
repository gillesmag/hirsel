#!/usr/bin/env python3
"""Check that the limits and defaults the specs quote are the ones the source defines.

Each row of ROWS pairs a fragment of a spec line with the source that defines the
numbers in it. The fragment is literal text with a `{}` slot for each number, and it
must match exactly one line of its document. Each slot names a source file and one or
more expressions over that file's definitions; every expression must equal the number
the document prints. A slot's name is one of

    NAME           a `const NAME: T = expr`
    NAME.field     a field of the constructor a const or a `fn NAME()` body returns
    NAME[arm]      the `arm => Some(expr)` of a `match` in `fn NAME`

and an expression may combine them with + - * / << and parentheses. Names inside a
definition resolve in its own file, then its package directory, then the other
program directories; test files (`*_laws`, `tests`, fixtures, benches) never define.
On drift the check names the document line and the source line that disagree.

`--self-test` changes one constant in a temporary copy and confirms the check fails
naming that row and line.
"""

from fractions import Fraction
from pathlib import Path
import re
import shutil
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PROGRAMS = ('core/programs/store', 'core/programs/search', 'core/programs/vector',
            'core/programs/doc')
SPEC = 'core/programs/store/STORE-SPEC.md'
FORMAT = 'core/programs/store/STORE-FORMAT.md'
SEARCH = 'core/programs/search/README.md'
VECTOR = 'core/programs/vector/README.md'
DOC = 'core/programs/doc/README.md'
KINDS = 'core/programs/store/store-manifest-support.hirsel'
STREAM = 'core/programs/store/store-stream-frames.hirsel'
LIMITS = 'core/programs/store/store-limits.hirsel'
LAYOUT = 'core/programs/store/page_layout.hirsel'
MANIFEST = 'core/programs/store/store-manifest.hirsel'
PLANNER = 'core/programs/store/store-planner.hirsel'
IVF = 'core/programs/vector/ivf.hirsel'


def kind(arm, *more):
    return (KINDS, f'disk_kind_limit[{arm}]', *more)


# (document, fragment, slots); each slot is (source, expression, ...).
ROWS = (
    (FORMAT, '| 0x0001 | HEADER | First frame of every file | 1 | {} |', [kind('0x0001')]),
    (FORMAT, '| 0x0011 | COMMIT | Journal | 1 | {} (AP1a, AP4a) |',
     [kind('0x0011', 'FRAME_LIMIT - 16')]),
    (FORMAT, '| 0x0012 | END | Journal end file | 1 | {} |', [kind('0x0012')]),
    (FORMAT, '| 0x0013 | FORK | Journal | 1 | {} (AP19) |', [kind('0x0013')]),
    (FORMAT, '| 0x0021 | PAGE | Data, inventory and Tiered data packs | 1 | {} (AP3) |',
     [kind('0x0021', 'PAGE_LIMIT')]),
    (FORMAT, '| 0x0022 | BLOB | Blob and Tiered blob packs | 1 | {} (AP8) |',
     [kind('0x0022', 'BLOB_LIMIT')]),
    (FORMAT, '| 0x0023 | PACK_INDEX | Tiered packs | 1 | {} minus the {}-byte envelope',
     [(KINDS, 'disk_kind_limit[0x0023] + 16', 'PACK_INDEX_LIMIT + 16'),
      (KINDS, '1048576 - PACK_INDEX_LIMIT')]),
    (FORMAT, '| 0x0040 | CLAIM | CLAIM entry after LINK | 1 | {} |',
     [kind('0x0040', 'CLAIM_BYTES')]),
    (FORMAT, '| 0x0070 | FENCE | MANIFEST | 1 | {} |', [kind('0x0070')]),
    (FORMAT, '| 0x0080 | Export stamp | EXPORT | 1 | {} |', [kind('0x0080')]),
    (FORMAT, '| 0x0081 | Preparation metadata | PREPARED | 1 | {} (AP1b) |', [kind('0x0081')]),
    (FORMAT, '| 0x0082 | Catalog delta | PREPARED | 1 | {} |', [kind('0x0082')]),
    (FORMAT, '| 0x0083 | Inventory | PREPARED | 1 | {} |', [kind('0x0083')]),
    (FORMAT, '| Prepared rows, activation rewrites | PREPARED | 1 | {} |',
     [kind('0x0084', 'disk_kind_limit[0x0085]')]),
    (FORMAT, '| Metadata, entry op | ROUND | 1 | {} and {} respectively |',
     [kind('0x0086'), kind('0x0087')]),
    (FORMAT, '| Metadata, step | STEPS | 1 | {} and {} respectively |',
     [kind('0x0088'), kind('0x0089')]),
    (FORMAT, '| 0x008B | Migrate source map | PREPARED | 1 | {} (§13.10a) |', [kind('0x008B')]),
    (FORMAT, '| AUTHORITY | Head after HEAD | 1 | {} |',
     [('core/programs/store/history-head.hirsel', 'AUTHORITY_LIMIT')]),
    (FORMAT, '| ORIGIN | Head at epoch 2 or higher, after AUTHORITY and any ATTACH | 1 | {} |',
     [(KINDS, 'ORIGIN_PAYLOAD_BYTES')]),
    (FORMAT, '| 1 | {}, {}, {}, {}, {} and {} respectively |',
     [(STREAM, f'stream_kind_limit[0x010{n}]') for n in range(6)]),
    (FORMAT, '| Archive roles 16 and 17 | 1 | {} minus the HEADER and frame envelope |',
     [('core/programs/store/archive-format.hirsel', 'ARCHIVE_HEAD_LIMIT', 'ARCHIVE_INDEX_LIMIT',
       'archive_kind_limit[0x0110] + 88', 'archive_kind_limit[0x0111] + 88')]),
    (FORMAT, '| ATTACH | 0x0100 | 1 | {} |', [(STREAM, 'ATTACH_LIMIT')]),
    (FORMAT, '| INDEX | 0x0101 | 1 | **{}** = 4 + 8 + 4 + {} × ',
     [(STREAM, 'STREAM_INDEX_LIMIT'), (STREAM, 'STREAM_INDEX_ROW_BYTES')]),
    (FORMAT, '| TERM | 0x0102 | 1 | {} |', [(STREAM, 'STREAM_TERM_BYTES')]),
    (FORMAT, '| REG | 0x0103 | 1 | **`REG_LIMIT` = {}** |', [(STREAM, 'REG_LIMIT')]),
    (FORMAT, '| XINDEX | 0x0104 | 1 | {} |', [(STREAM, 'STREAM_XINDEX_LIMIT')]),
    (FORMAT, '| FOOTER | 0x0105 | 1 | {} |', [(STREAM, 'STREAM_FOOTER_BYTES')]),
    (FORMAT, "the class's payload limit: {} for class 0, {} for class 1)",
     [(MANIFEST, 'PAGE_LIMIT'), (MANIFEST, 'BLOB_LIMIT')]),
    (FORMAT, 'Genesis writes the AP4a limits and an inline threshold of {}.',
     [(LAYOUT, 'INLINE_MAX')]),
    (SPEC, 'take at most `UNKNOWN_ROOM` = {}, heads included', [(MANIFEST, 'UNKNOWN_ROOM')]),
    (SPEC, "length are at most `FORMAT_VALUE_MAX` = {} bytes; a BLOB payload at most {}; "
           "a prepared-rows payload at most {}; a COMMIT payload at most {}.",
     [(LIMITS, 'FORMAT_VALUE_MAX'), kind('0x0022'), kind('0x0084'), kind('0x0011')]),
    (SPEC, 'M1 sets it to {} = `FORMAT_VALUE_MAX`.', [(LIMITS, 'VALUE_LIMIT')]),
    (SPEC, 'and 0x0081 keeps its {}-byte limit', [kind('0x0081')]),
    (SPEC, 'The key limit is {} bytes on the logical key (AP5). The page target is {} bytes '
           '(AP3). The inline threshold is {} bytes (AP8).',
     [('core/programs/store/txn-accounting.hirsel', 'KEY_LIMIT'), (LAYOUT, 'TARGET'),
      (LAYOUT, 'INLINE_MAX')]),
    (SPEC, 'Floors are value ≥ {}, meta ≥ {}, and frame ≥ value',
     [(LIMITS, 'LIMIT_VALUE_FLOOR'), (LIMITS, 'LIMIT_META_FLOOR')]),
    (SPEC, 'The frame allowance is {} bytes at the current ceilings.',
     [(LIMITS, 'LIMIT_FRAME_ROOM')]),
    (SPEC, 'adds that allowance for the frame limit, and gives MANIFEST metadata {}.',
     [(PLANNER, 'small_place_limits.meta')]),
    (SPEC, 'its image is at most {} bytes, so every slot offset', [(LAYOUT, 'PRIVATE_MAX')]),
    (SPEC, '= **{}** bytes, and that is the PAGE payload limit.', [(LAYOUT, 'PAGE_MAX')]),
    (SPEC, 'a request below `VALUE_LIMIT + {}` returns `Missing("pin_bytes")`',
     [('core/programs/store/store-tiered-cache.hirsel', 'READER_PIN_MIN - VALUE_LIMIT')]),
    (SPEC, '`writer_pin_bytes` (at least 2 × VALUE_LIMIT + {}, else',
     [(PLANNER, 'MIN_WRITER_PINS - 2 * VALUE_LIMIT')]),
    (SPEC, '= 4 × {} × {} + {} + {} = **{}**.',
     [('core/programs/store/store-tiered-fold.hirsel', 'CUT_HEIGHT_MAX'),
      (MANIFEST, 'PAGE_LIMIT + 16'), (MANIFEST, 'PACK_INDEX_LIMIT + 32'),
      (MANIFEST, 'BLOB_LIMIT + 16'),
      ('core/programs/store/store-tiered-fold.hirsel', 'CUT_PIN_BYTES')]),
    (SPEC, 'a pack object smaller than {} and a frame larger than {}. Every bucket GET is at '
           'least {} bytes or the whole object, and at most {} bytes',
     [('core/programs/store/store-tiered-ranges.hirsel', name)
      for name in ('TIERED_GET_MIN', 'TIERED_GET_MAX', 'TIERED_GET_MIN', 'TIERED_GET_MAX')]),
    (VECTOR, '`dims` above {} once padded to a power of two', [(IVF, 'MAX_PADDED')]),
    (VECTOR, "sign bits, packed {} vectors to a block", [(IVF, 'BATCH')]),
    (VECTOR, "each block's sign plane, {} vectors at a time.", [(IVF, 'BATCH')]),
    (VECTOR, 'Centroids are trained once, by {} rounds of k-means', [(IVF, 'TRAIN_ROUNDS')]),
    (VECTOR, '`{} · clusters` rows sampled', [(IVF, 'TRAIN_ROWS')]),
    (VECTOR, "RaBitQ's error bound (ε0 = {})", [(IVF, 'EPSILON0')]),
    (VECTOR, 'whose bound cannot beat the {} · k best', [(IVF, 'RERANK')]),
    (VECTOR, 'Reranks the {} · k best estimates exactly', [(IVF, 'RERANK')]),
    (VECTOR, 'and fetches up to {} · k source rows', [(IVF, 'RERANK')]),
    (SEARCH, 'Defaults are `k1 = {}` and `b = {}`.',
     [('core/programs/search/search.hirsel', 'defaults.k1'),
      ('core/programs/search/search.hirsel', 'defaults.b')]),
    (DOC, 'The maximum depth is {} containers.', [('core/programs/doc/wire.hirsel', 'MAX_DEPTH')]),
    (DOC, 'The default caps are {} postings, {} encoded bytes per term and {} total per row.',
     [('core/programs/doc/terms.hirsel', f'term_limits.{field}')
      for field in ('terms', 'term_bytes', 'total_bytes')]),
)

NUMBER = r'(\d{1,3}(?:,\d{3})+|\d+(?:\.\d+)?)(\s[KMG]iB\b)?'
UNITS = {' KiB': 1 << 10, ' MiB': 1 << 20, ' GiB': 1 << 30}
WIDTHS = {'u8': 1, 'u16': 2, 'u32': 4, 'u64': 8}
TESTS = re.compile(r'(_laws|tests|fixture|bench|_model)[^/]*\.hirsel$')
CONST = re.compile(r'^\s*(?:pub )?const ([A-Z][A-Z0-9_]*)\s*:[^=]*=(.*)$')
FN = re.compile(r'^\s*(?:pub )?fn ([a-z_][a-z0-9_]*)\s*\(')
ARM = re.compile(r'^\s*(0x[0-9A-Fa-f]+|\d+)\s*=>\s*Some\((.*)\),?\s*$')
TOKEN = re.compile(r'\s*(?:(0x[0-9A-Fa-f_]+|\d[\d_]*(?:\.\d+)?)(?:u8|u16|u32|u64|f64)?'
                   r'|([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*(?:\[[^\]]*\])?)'
                   r'|(<<|>>|[-+*/()]))')


class Drift(Exception):
    pass


class Definition:
    def __init__(self, path, line, text):
        self.path, self.line, self.text = path, line, text


def continued(lines, start, text):
    """`text` with the following lines appended while its expression is open."""
    at = start
    while (text.count('(') > text.count(')') or text.count('[') > text.count(']')
           or text.rstrip().endswith(('+', '-', '*', '/', '(', ','))):
        at += 1
        text += ' ' + lines[at].strip()
    return text


def index(root):
    """Definitions by name: consts, fn bodies and fn match arms, in program files."""
    defs = {}
    for directory in PROGRAMS:
        for file in sorted((root / directory).glob('*.hirsel')):
            if TESTS.search(file.name):
                continue
            path = file.relative_to(root).as_posix()
            lines = file.read_text(encoding='utf-8').splitlines()
            fn = None
            for number, line in enumerate(lines):
                if fn is not None and line.startswith('}'):
                    defs.setdefault(fn[0], []).append(
                        Definition(path, fn[1], ' '.join(l.strip() for l in fn[2])))
                    fn = None
                elif fn is not None:
                    fn[2].append(line)
                    if arm := ARM.match(line):
                        key = f'{fn[0]}[{int(arm[1], 0):#06x}]'
                        defs.setdefault(key, []).append(
                            Definition(path, number + 1, continued(lines, number, arm[2])))
                if const := CONST.match(line):
                    defs.setdefault(const[1], []).append(
                        Definition(path, number + 1, continued(lines, number, const[2]).strip()))
                elif (head := FN.match(line)) and line.rstrip().endswith('{'):
                    fn = (head[1], number + 1, [])
    return defs


def field(text, name):
    """The expression given for `name` in the constructor call that ends `text`."""
    call = re.search(r'(?:^|\s)[A-Z][\w.]*\s*\((.*)\)\s*$', text)
    if not call:
        raise Drift(f'not a constructor: {text}')
    depth, part, parts = 0, '', []
    for char in call[1]:
        depth += char in '([' and 1 or char in ')]' and -1 or 0
        if char == ',' and depth == 0:
            parts.append(part)
            part = ''
        else:
            part += char
    parts.append(part)
    for part in parts:
        label, colon, value = part.partition(':')
        if colon and label.strip() == name:
            return value
    raise Drift(f'no field {name} in {text}')


class Evaluator:
    def __init__(self, defs):
        self.defs, self.active = defs, set()

    def lookup(self, name, path, qualified):
        """The definitions of `name` nearest to `path`."""
        found = self.defs.get(name, [])
        if qualified:
            found = [d for d in found if d.path != path]
        directory = path.rsplit('/', 1)[0]
        for tier in (lambda d: d.path == path, lambda d: d.path.startswith(directory + '/'),
                     lambda d: True):
            near = [d for d in found if tier(d) and (d.path, d.line) not in self.active]
            if near:
                return near
        raise Drift(f'{path}: no definition of {name}')

    def name(self, token, path):
        """The value of a slot name, and the definition it came from."""
        base, argument = re.fullmatch(r'([\w.]+)(?:\[(.*)\])?', token).groups()
        parts = base.split('.')
        if argument is None:
            # `a.B` is the const B, or else the field B of the definition a.
            names = [(parts[-1], None)] + ([(parts[-2], parts[-1])] if len(parts) > 1 else [])
        elif parts[-1] == 'bytes' and argument in WIDTHS:
            return WIDTHS[argument], None
        elif re.fullmatch(r'0x[0-9A-Fa-f]+|\d+', argument):
            names = [(f'{parts[-1]}[{int(argument, 0):#06x}]', None)]
        else:
            raise Drift(f'{path}: cannot read {token}')
        last = None
        for name, member in names:
            try:
                candidates = self.lookup(name, path, len(parts) > 1 and member is None)
            except Drift as error:
                last = error
                continue
            values = []
            for d in candidates:
                text = field(d.text, member) if member else d.text
                self.active.add((d.path, d.line))
                try:
                    values.append((self.expression(text, d.path), d))
                finally:
                    self.active.discard((d.path, d.line))
            if len({v for v, _ in values}) > 1:
                raise Drift(f'{path}: {token} is ambiguous: ' + ', '.join(
                    f'{d.path}:{d.line} = {v}' for v, d in values))
            return values[0]
        raise last

    def expression(self, text, path, sites=None):
        tokens, at = [], 0
        while at < len(text.rstrip()):
            match = TOKEN.match(text, at)
            if not match or match.end() == at:
                raise Drift(f'{path}: cannot read {text!r}')
            tokens.append(match.groups())
            at = match.end()
        tokens.append((None, None, None))
        position = 0

        def peek():
            return tokens[position][2]

        def take():
            nonlocal position
            position += 1
            return tokens[position - 1]

        def atom():
            number, name, op = take()
            if op == '(':
                value = binary(0)
                if take()[2] != ')':
                    raise Drift(f'{path}: unbalanced {text!r}')
                return value
            if op == '-':
                return -atom()
            if number:
                number = number.replace('_', '')
                return Fraction(number) if '.' in number else int(number, 0)
            if name:
                value, d = self.name(name, path)
                if sites is not None and d is not None:
                    sites.append(d)
                return value
            raise Drift(f'{path}: cannot read {text!r}')

        levels = (('<<', '>>'), ('+', '-'), ('*', '/'))

        def binary(level):
            if level == len(levels):
                return atom()
            value = binary(level + 1)
            while peek() in levels[level]:
                op, right = take()[2], binary(level + 1)
                value = {'<<': lambda: value << right, '>>': lambda: value >> right,
                         '+': lambda: value + right, '-': lambda: value - right,
                         '*': lambda: value * right,
                         '/': lambda: value // right if isinstance(value, int) else value / right,
                         }[op]()
            return value

        value = binary(0)
        if take()[0:3] != (None, None, None):
            raise Drift(f'{path}: trailing text in {text!r}')
        return value


def printed(text):
    number, unit = re.fullmatch(NUMBER, text).groups()
    value = Fraction(number.replace(',', ''))
    value *= UNITS[unit] if unit else 1
    return int(value) if value.denominator == 1 else value


def check(root):
    evaluator = Evaluator(index(root))
    documents = {}
    for document, fragment, slots in ROWS:
        if document not in documents:
            documents[document] = (root / document).read_text(encoding='utf-8').splitlines()
        pattern = re.compile(NUMBER.join(map(re.escape, fragment.split('{}'))))
        hits = [(n, m) for n, line in enumerate(documents[document], 1)
                for m in [pattern.search(line)] if m]
        if len(hits) != 1:
            yield (f'{document}: {len(hits)} lines match `{fragment}`; '
                   f'the row must match exactly one line of its document')
            continue
        number, match = hits[0]
        quoted = [match[1 + 2 * i] + (match[2 + 2 * i] or '') for i in range(len(slots))]
        for text, (source, *expressions) in zip(quoted, slots):
            for expression in expressions:
                sites = []
                try:
                    value = evaluator.expression(expression, source, sites)
                except Drift as error:
                    yield f'{document}:{number}: `{fragment}`: {error}'
                    continue
                if value != printed(text):
                    site = sites[0] if sites else Definition(source, 0, '')
                    yield (f'{document}:{number}: `{fragment}` says {text}, but '
                           f'{site.path}:{site.line} gives {expression} = {float(value) if isinstance(value, Fraction) else value}')


def self_test():
    with tempfile.TemporaryDirectory(prefix='doc-constants-') as scratch:
        copy = Path(scratch)
        for directory in PROGRAMS:
            source = ROOT / directory
            target = copy / directory
            target.mkdir(parents=True)
            for file in source.iterdir():
                if file.suffix in ('.hirsel', '.md'):
                    shutil.copyfile(file, target / file.name)
        clean = list(check(copy))
        if clean:
            print('doc_constants --self-test: the unchanged copy already fails:', *clean,
                  sep='\n', file=sys.stderr)
            return 1
        for path, old, new, row in (
                ('core/programs/store/store-tiered-ranges.hirsel', 'TIERED_GET_MIN: u64 = 131072',
                 'TIERED_GET_MIN: u64 = 65536', SPEC),
                (IVF, 'RERANK: u64 = 10', 'RERANK: u64 = 12', VECTOR)):
            file = copy / path
            text = file.read_text(encoding='utf-8')
            line = text[:text.index(old)].count('\n') + 1
            file.write_text(text.replace(old, new), encoding='utf-8')
            errors = list(check(copy))
            file.write_text(text, encoding='utf-8')
            if not errors or not all(f'{path}:{line} ' in e and e.startswith(row + ':')
                                     for e in errors):
                print(f'doc_constants --self-test: changing {old} did not fail naming '
                      f'{row} and {path}:{line}:', *errors, sep='\n', file=sys.stderr)
                return 1
    print('doc_constants --self-test: ok')
    return 0


def main(argv):
    if argv == ['--self-test']:
        return self_test()
    errors = list(check(ROOT))
    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
