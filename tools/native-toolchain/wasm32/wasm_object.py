"""Read the parts of a relocatable Wasm object the runtime audit needs.

A relocatable object names every call target, indirect-call type and data
reference through a relocation, so the audit reads relocations rather than
decoding instructions: an indirect call is the opcode byte just before a
type-index relocation, and a function reaches whatever its body's relocations
name.
"""
from dataclasses import dataclass, field

VALUE_TYPES = {0x7F: "i32", 0x7E: "i64", 0x7D: "f32", 0x7C: "f64", 0x7B: "v128"}
CALL_INDIRECT, RETURN_CALL, RETURN_CALL_INDIRECT = 0x11, 0x12, 0x13
FUNCTION, DATA, GLOBAL = 0, 1, 2
BINDING_LOCAL, VISIBILITY_HIDDEN, UNDEFINED, EXPLICIT_NAME = 0x2, 0x4, 0x10, 0x40
# Relocation types (tools-conventions Linking.md) that carry an addend.
ADDEND = frozenset({3, 4, 5, 8, 9, 11, 14, 15, 16, 17, 21, 22, 23, 25})
FUNCTION_INDEX = frozenset({0, 26})
TABLE_INDEX = frozenset({1, 2, 12, 18, 19, 24})
MEMORY_ADDRESS = frozenset({3, 4, 5, 11, 14, 15, 16, 17, 21, 23, 25})
TYPE_INDEX = 6


class Reader:
    def __init__(self, data, at=0, end=None):
        self.data, self.at, self.end = data, at, len(data) if end is None else end

    def byte(self):
        self.at += 1
        return self.data[self.at - 1]

    def uleb(self):
        result = shift = 0
        while True:
            b = self.byte()
            result |= (b & 0x7F) << shift
            shift += 7
            if b < 0x80:
                return result

    def sleb(self):
        result = shift = 0
        while True:
            b = self.byte()
            result |= (b & 0x7F) << shift
            shift += 7
            if b < 0x80:
                return result - (1 << shift) if b & 0x40 else result

    def name(self):
        n = self.uleb()
        self.at += n
        return self.data[self.at - n:self.at].decode()

    def more(self):
        return self.at < self.end


@dataclass
class Symbol:
    kind: int
    flags: int
    name: str
    index: int = 0
    size: int = 0

    @property
    def defined(self):
        return not self.flags & UNDEFINED

    @property
    def local(self):
        return bool(self.flags & BINDING_LOCAL)

    @property
    def hidden(self):
        return bool(self.flags & VISIBILITY_HIDDEN)


@dataclass
class WasmObject:
    types: list = field(default_factory=list)
    imported_functions: list = field(default_factory=list)  # (name, type)
    function_types: list = field(default_factory=list)  # defined functions
    bodies: list = field(default_factory=list)  # (start, end) in the code payload
    code: bytes = b""
    symbols: list = field(default_factory=list)
    # (type, offset, index): a type index for TYPE_INDEX, otherwise a symbol index.
    code_relocations: list = field(default_factory=list)
    data_relocations: list = field(default_factory=list)
    features: set = field(default_factory=set)

    def signature(self, function_index):
        imported = len(self.imported_functions)
        if function_index < imported:
            return self.types[self.imported_functions[function_index][1]]
        return self.types[self.function_types[function_index - imported]]

    def indirect_calls(self):
        """(opcode, signature) for each indirect call in the code."""
        for kind, offset, index in self.code_relocations:
            if kind == TYPE_INDEX:
                yield self.code[offset - 1], self.types[index]

    def references(self):
        """Defined function index to the indices of the symbols its body names."""
        imported = len(self.imported_functions)
        ends = [end for _, end in self.bodies]
        names = {}
        for kind, offset, index in self.code_relocations:
            if kind == TYPE_INDEX:
                continue
            body = next(i for i, end in enumerate(ends) if offset < end)
            names.setdefault(imported + body, set()).add(index)
        return names


def parse(data):
    if data[:8] != b"\0asm\1\0\0\0":
        raise ValueError("not a Wasm module")
    obj = WasmObject()
    sections = []
    r = Reader(data, 8)
    while r.more():
        kind = r.byte()
        size = r.uleb()
        start = r.at
        sections.append((kind, start, start + size))
        r.at = start + size
    code_section = data_section = None
    for number, (kind, start, end) in enumerate(sections):
        s = Reader(data, start, end)
        if kind == 1:
            for _ in range(s.uleb()):
                if s.byte() != 0x60:
                    raise ValueError("unexpected type form")
                params = [VALUE_TYPES[s.byte()] for _ in range(s.uleb())]
                results = [VALUE_TYPES[s.byte()] for _ in range(s.uleb())]
                obj.types.append((tuple(params), tuple(results)))
        elif kind == 2:
            for _ in range(s.uleb()):
                module, name, what = s.name(), s.name(), s.byte()
                if what == 0:
                    obj.imported_functions.append((name, s.uleb()))
                elif what == 1:
                    s.byte()
                    limits(s)
                elif what == 2:
                    limits(s)
                elif what == 3:
                    s.byte()
                    s.byte()
                else:
                    raise ValueError("unexpected import kind")
        elif kind == 3:
            obj.function_types = [s.uleb() for _ in range(s.uleb())]
        elif kind == 10:
            code_section = number
            obj.code = data[start:end]
            c = Reader(obj.code)
            for _ in range(c.uleb()):
                size = c.uleb()
                obj.bodies.append((c.at, c.at + size))
                c.at += size
        elif kind == 11:
            data_section = number
        elif kind == 0:
            title = s.name()
            if title == "linking":
                read_linking(s, obj)
            elif title.startswith("reloc."):
                target = s.uleb()
                entries = []
                for _ in range(s.uleb()):
                    rtype, offset, index = s.byte(), s.uleb(), s.uleb()
                    if rtype in ADDEND:
                        s.sleb()
                    entries.append((rtype, offset, index))
                if target == code_section:
                    obj.code_relocations = entries
                elif target == data_section:
                    obj.data_relocations = entries
            elif title == "target_features":
                for _ in range(s.uleb()):
                    prefix = chr(s.byte())
                    obj.features.add(prefix + s.name())
    return obj


def limits(s):
    flags = s.byte()
    s.uleb()
    if flags & 1:
        s.uleb()


def read_linking(s, obj):
    if s.uleb() != 2:
        raise ValueError("unexpected linking version")
    while s.more():
        kind, size = s.byte(), s.uleb()
        end = s.at + size
        if kind == 8:
            for _ in range(s.uleb()):
                what, flags = s.byte(), s.uleb()
                if what in (FUNCTION, GLOBAL, 4, 5):
                    index = s.uleb()
                    if flags & UNDEFINED and not flags & EXPLICIT_NAME:
                        name = obj.imported_functions[index][0] if what == FUNCTION else ""
                    else:
                        name = s.name()
                    obj.symbols.append(Symbol(what, flags, name, index))
                elif what == DATA:
                    name = s.name()
                    size = 0
                    if not flags & UNDEFINED:
                        s.uleb()
                        s.uleb()
                        size = s.uleb()
                    obj.symbols.append(Symbol(what, flags, name, 0, size))
                else:
                    obj.symbols.append(Symbol(what, flags, "", s.uleb()))
        s.at = end
