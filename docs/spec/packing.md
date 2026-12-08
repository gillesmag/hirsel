# In-process code loading

A **pack host** is an OS process that runs many Places. It installs compiled Hirsel code
while it runs, calls it, replaces it and unloads it. This chapter defines the artifact it
installs (`.hirsel-mod`), the service that produces the artifact (`Compiler`), the memory
the code lives in (the code slab), the handle that keeps code alive (`Code[F]`) and the
tables that let a fault or a profile name loaded code.

Nothing here changes what a program means ([PROG-6](programs.md#prog-6-one-meaning)). A
Place that is loaded and a Place that is linked as a standalone executable
([EXEC-4](exec.md#exec-4-the-image-is-the-pinned-bytes)) are the same program.

**Pool isolation.** Each serving pack host belongs to one named Room from spawn through exit. Only Places assigned to that pool share its process. Each Place
can use only its granted capabilities. Hirsel checks types, bounds and overflow,
enforces the stack watermark ([FAIL-17](failure.md)) and byte and step bounds
([MEM-19](budgets.md#mem-19-limits), [MEM-30](budgets.md#mem-30-step-bounds)), and
restricts calls to the closed import mask (PACK-7).

Places in one pool remain exposed to each other's speculative side channels.
The launcher admits Places to the pool under the verified release's
[serving executor](launch.md#the-launcher) and the pool import mask (PACK-7).
The operator may choose Process for independent hard kill or confidentiality from pool neighbours. A hardware
fault in loaded serving code retires the pack host process and ends every Place
it serves (PACK-9).

## PACK-1: Trust

1. **A digest is identity, never authority.** The digest of a `.hirsel-mod` proves which
   bytes it is. It grants nothing. A pack host installs a module only when it holds an
   **admission** for it: a binding `module key -> module digest` (PACK-2 defines the key)
   that this host produced itself, from a reply of the `Compiler` service it started or was
   configured with. A host never accepts an admission made on another machine. Another host
   or a bucket may supply module bytes by digest; the local admission decides whether those
   bytes are installed.
2. **Module bytes are outside input.** A module arrives from a content store or a socket.
   The reader checks every length, offset, count, kind and identifier before the loader
   uses it, and refuses a module that fails a check (PACK-10). These checks guard against a
   damaged or foreign file. They are not a second check of the compiler.
3. **The compiler is trusted and the source is not.** The front end and checker are the
   security boundary for a program. The `Compiler` caps (PACK-3) bound what a hostile
   source can cost. They do not contain a faulty compiler.
4. **No linker in the serving host.** A pack host contains no `ld.lld`, no `dlopen` of
   Place code, no ELF or Mach-O reader and no compiler. It contains the `.hirsel-mod`
   reader and the loader.

## PACK-2: `.hirsel-mod` v2

A `.hirsel-mod` is one whole release image for one target: every function the release
reaches that the host image does not already hold, laid out and resolved as far as it can
be without knowing a load address. It is a cache artifact. It can always be rebuilt from
the release's CoreIR, and it is never an interchange format. A reader accepts version 2
only.

All integers are little-endian. The file holds no address. Every reference is an offset
into a section, an index into a table, or an identifier from a closed list.

A module is a head, its geometry, a block table and ten sections. The geometry fixes the
capacity of every section, so a section that changes within its capacity moves nothing
after it, and the block table lets a reader or writer tell which 64 KiB blocks of the file
two modules share.

### Head (136 bytes)

| offset | bytes | field | meaning |
|---:|---:|---|---|
| 0 | 8 | `magic` | `HIRMOD` `00` `03` |
| 8 | 4 | `target` | index of the target in the toolchain's target list |
| 12 | 1 | `backend` | `0` Cranelift, `1` LLVM |
| 13 | 1 | `density` | `0` edit, `1` packed: how the linker sized cell tables and section capacities |
| 14 | 2 | zero | |
| 16 | 8 | `policy` | policy bits, below |
| 24 | 32 | `abi` | runtime ABI digest: `SHA-256("hirsel.mod-abi.v1", revision, row table)`, where the revision is a number that changes with any runtime layout or calling rule loaded code depends on |
| 56 | 32 | `compiler` | compiler identity |
| 88 | 32 | `coreir` | digest of the release's CoreIR closure |
| 120 | 4 | `text_align` | power of two, at least 64 |
| 124 | 4 | `data_align` | power of two, at least 64 |
| 128 | 4 | `geometry` | byte length of the geometry |
| 132 | 4 | `blocks` | number of block table entries |

Unknown policy bits, an unknown density, a nonzero reserved byte, a geometry or block count
other than the one the geometry gives, or a file length other than the one it gives refuse
the module.

**Policy bits.** Bit 0: the code carries tape recording instrumentation. Every other bit is zero. A pool
installs a module only when its policy bits equal the pool's.

**Density.** The Cranelift backend links at edit density and the LLVM backend at packed
density. At edit density every cell table and section capacity is the power of two at
least twice its count, so an edit moves little; packed, each is exactly its count.

**Module key.** `key = SHA-256("hirsel.mod-key.v2", target, [backend, density], policy,
abi, compiler, coreir)`. Two modules with one key are the same code. The backend and the
density are part of the key, so a Cranelift image and an LLVM image of one release are
different generations, and moving a Place between them is an explicit `activate` (PACK-6).

**Module digest.** `SHA-256("hirsel.mod.v2", head and geometry, merkle_root(block table))`,
where `merkle_root` hashes the block table's 32-byte digests in a binary Merkle tree: an
empty table gives `SHA-256("hirsel.mod.v2.empty")`, a single digest is its own root, each
pair of siblings hashes to `SHA-256("hirsel.mod.v2.node", left, right)`, and an unpaired
trailing node at any level is promoted unchanged. A reader that computes the module digest
hashes every block again and checks it against the table. Bytes that are no module, or whose
blocks disagree with their table, get `SHA-256("hirsel.mod.v2.malformed", bytes)`, which
names no module.

Both digests use the repository's framed hash: the domain string, then each part, every one
preceded by its length. Integers in the key are little-endian (`target` as `u32`,
`backend` and `density` as one byte each, `policy` as `u64`).

### Geometry

The geometry follows the head as `u32` words, zero padded to 8 bytes:

1. the text length and the data length in bytes;
2. `(capacity, count)` of `imports`, `entries`, `cfi` and `sites`;
3. for each 64 KiB block of text, `(capacity, count)` of its `text_fixups`, `spans` and
   `names` partitions;
4. for each 64 KiB block of data, `(capacity, count)` of its `data_fixups` partition.

Counts and capacities are in records, and in bytes for `names`, `cfi` and `sites`. Every
capacity must be the one its count and the density give: packed, the count; at edit
density, the power of two at least twice the count and at least the section's floor (8 for
`imports`, `entries` and `spans`; 16 for fixups; 256 bytes for `names`, `cfi` and
`sites`). So a module has one encoding. The records of a section or partition come first
and the rest of its capacity is zero.

A fixup, span or name lives in the partition of the 64 KiB band block its offset (`site`
or `start`) falls in. A record in another partition, or past its partition's capacity,
refuses the module.

### Block table

Each section, padded to 8 bytes, is cut into 64 KiB blocks, the last one shorter. The
table holds one 32-byte digest per block, in section order:
`SHA-256("hirsel.mod.v2.block", section: u32, index: u32, offset: u64, length: u32,
bytes)`, where `offset` is the block's place in the file. A block's digest changes when its
bytes or its place change, so a writer stores only the blocks whose digests changed and a
host compares tables to find the bytes two modules share.

### Sections

Packed, sections follow the block table immediately with no gaps other than zero padding to 8
bytes, and partitions of `text_fixups`, `data_fixups`, `spans` and `names` follow one another
in partition order. At edit density, the gap between the block table and `text` is zero padded
so `text` starts at the power of two at least twice the end of the block table, and every
side-table section (`imports` through `sites`) is zero padded to the power of two at least its
used length up to 2 MiB, and to a multiple of 2 MiB above 2 MiB. Inside each edit-density
partitioned section, every partition whose capacity is at most the section's primary capacity
(128 records for `text_fixups`, 64 for `data_fixups`, 256 for `spans`, 4096 bytes for `names`)
occupies a fixed power-of-two primary slot `p * primary_slot` (2048, 1024, 4096 and 4096 bytes
respectively). Any partition whose capacity exceeds the primary capacity leaves its primary
slot zero and enters a per-capacity overflow Robin Hood linear-probing table (slot size
`(c * record).next_power_of_two()`, aligned to `slot.min(64 KiB)`, table slots
`(2 * count).max(2).next_power_of_two()`, keyed by `(section, partition)`) placed after the
primary array. Growing one partition across a power of two therefore touches only its own
primary slot (or its vacated primary slot and overflow class) and shifts no later section.
Every gap, empty slot and tail byte must be zero, and the last section ends the file.

| # | section | loaded | contents |
|---:|---|---|---|
| 0 | `text` | text band | machine code; frame pointers always kept |
| 1 | `data` | data band | import slots, literals, function and task descriptors, drop recipes, replay indexes, site pool words |
| 2 | `imports` | bound | import records |
| 3 | `text_fixups` | applied | fixup records whose site is in `text`, partitioned by text block |
| 4 | `data_fixups` | applied | fixup records whose site is in `data`, partitioned by data block |
| 5 | `entries` | resident | entry records |
| 6 | `spans` | no | function spans: `(start: u32, length: u32, name: u32)`, sorted, disjoint, partitioned by text block; `name` is the end of the span's name in its partition's `names` |
| 7 | `names` | no | each text block's span names, UTF-8 end to end in span order |
| 8 | `cfi` | no | call frame information for final text offsets (PACK-9) |
| 9 | `sites` | no | the release's source position table |

Loaded data is read-only once published. Version 2 has no writable data: a build that
needs it (coverage counters) is not loadable and the `Compiler` refuses it as `Unsupported`.

**Layout.** The linker places every code section and data object as a cell keyed by its
unit identity (deduplicated constants by their digest, pointer slots by their target), in
size classes that step by a quarter, with linear probing in Robin Hood order from a home
slot the key gives. Where a cell lies is a function of the set of cells, never of member
order or of an edit's history. Calls inside the text are direct.

**Site words** are the release-local ordinals a static link of the same closure gives
([PROG-10](programs.md#prog-10-code-addresses)). The `Compiler` writes them as plain
integers. The loader never changes one, so `core.site_word` returns the same value loaded
or linked.

### Imports

An import record is a `row: u32` that indexes the closed row table of the module's `abi`.
Rows are strictly ascending.

Row *r* owns the 8-byte **slot** at `data[8 * r]`: the first `8 * rows` bytes of `data`,
for every row of the table, are zero in the file, and the loader writes each imported row's
bound address there. Code reaches an import only by loading its slot. Text never holds a
direct branch out of its own module, so a module's text bytes do not depend on where the
host image or the slab is mapped, and no target needs a reach zone or a veneer.

The row table is closed. Each row has an identifier, a symbol, and one **class**:

| class | rows |
|---|---|
| `pure` | compute on their arguments only: byte copy and compare, hashing, checksums, signature verification |
| `metered` | change the calling task's own memory, steps, failure or cleanup state |
| `task` | tasks, units, channels, cancellation |
| `provider` | take a capability and reach the outside through a provider: files, network, clocks, randomness, process state, `provide.*` |
| `foreign` | foreign calls |
| `exec` | process creation |
| `launch` | launch, tape and test rows a standalone executable uses |

In ABI revision 6, `hirsel_core_arc_decrement_for_replay` is a `metered` row.
Compiled Arc cleanup transfers one live holder to the row, which decrements the
count in replay order and returns whether the caller owns the final release.

ABI revision 14 extends the metered byte-grant query to read the calling Unit's live meter.
ABI revision 15 adds the registration ownership fact used for dormancy. Public
`runtime.root_limit()` returns the Unit's original byte limit. The private Runner
query returns the current grant kind (executable root, task or enclosing byte
bound) and its configured limit, including inside a spawned Unit or byte bound. ABI revision 8 carries PROG-9
version 2 descriptor identities. ABI revision 9 requires the PACK-15 output custody
check. ABI revision 10 assigns a role to each native entry. ABI revision 11 binds the checked
Store schema in a packed serving image. ABI revision 12 carries the plain bit of the
native capture recipe on each binding candidate. ABI revision 13 makes the
code and revision words of a PROG-9 descriptor distances from the descriptor, and a
revision carrier a length word followed by its bytes. ABI revision 15 preserves Registry
owners when the checked adapter captures alone would permit freezing. ABI revision 16
records the operation and closed capture type of each binding candidate. ABI revision 17 binds the serving handoff
to its closed result type and same-image descriptor. ABI revision 18 freezes the task and
funding offsets used by native reusable-slot byte bounds (PACK-11). ABI revision 19 binds
role 5 to the checked Serve member and its startup declaration. ABI revision 20 adds root
Prepare. ABI revision 21 uses PROG-9 version `0x03` for identities embedded in native code
and descriptors. Installation requires the matching ABI digest; older identities are not rewritten.

### Fixups

A fixup record is 16 bytes: `site: u32`, `kind: u8`, `bias: u8`, zero `u16`,
`addend: i64`. `site` is an offset into the section the record's table names. Records are
sorted by `site`, and patched fields do not overlap. `bias` is the distance from the field
to the end of its instruction, 4 to 8, for `Rel32Data`, and zero for every other kind; it
keeps `addend` a plain offset into the target section. `T` is the address the loader gave `text[0]`, `D` the address of `data[0]`
and `P` the address of the site.

| kind | where | target | patched field |
|---:|---|---|---|
| 1 `Abs64Text` | data | any | 64-bit `T + addend` |
| 2 `Abs64Data` | data | any | 64-bit `D + addend` |
| 3 `Rel32Data` | text | x86-64 | 32-bit `D + addend - (P + bias)` |
| 4 `PageData` | text | aarch64 | `adrp` immediate: page of `D + addend` minus page of `P` |
| 5 `Low12AddData` | text | aarch64 | `add` immediate: low 12 bits of `D + addend` |
| 6 `Low12LoadData` | text | aarch64 | scaled load or store immediate: low 12 bits of `D + addend`, divided by the access size the instruction encodes |
| 7 `Rel64Text` | data | any | 64-bit `T + addend - P` |

That is the whole set. Calls and branches inside the module are resolved by the `Compiler`
and need no fixup. When AArch64 code addresses local text with page and low-12
instructions, the compiler aligns the module text to 4 KiB and resolves those fields
before installation. A reference the code makes through a global-offset entry reads a
**pointer slot**: 8 bytes of `data` after the import slots that an `Abs64Text` or
`Abs64Data` fixup fills. On x86-64 a `mov` from such an entry becomes a `lea` of the target
instead and needs no slot. The loader refuses any other kind, a kind on the wrong target or in the
wrong table, a site whose field or `bias` leaves its section, a `T + addend` or `D + addend` that
leaves its section (one past the end is allowed), a value that does not fit its field, a
`Low12LoadData` value that is not a multiple of its access size, and a site whose
instruction is not the form its kind names.

### Entries

An entry record is 80 bytes: `identity: [u8; 32]`, `signature: [u8; 32]`, `text: u32`,
`descriptor: u32`, `flags: u32`, `role: u32`. `identity` is the function's instance digest
([PROG-5](programs.md#prog-5-code-identity)), `signature` the digest of its lowered
signature, `text` its code offset, `descriptor` the `data` offset of its PROG-9 descriptor
(past the import slots) or `0xFFFFFFFF`, and `flags` bit 0 is set when the entry waits. The requested roots come first, sorted by unique identity. Their roles are callable (0),
activation (1), program entry (3), serving factory (4), class Install (5), and root Prepare (6).
A callable names its PACK-15 adapter.
An activation records the registration descriptor and its code offset. The loader locates
the private activator by its separate span.
A program entry uses the program-root ABI. A serving factory belongs to the packed
Place identified by the activation in the same module. Only the launcher's cold
class Install can enter role 5 (PACK-17). The launcher's one-shot root Prepare helper
enters role 6 through a distinct process-entry wrapper with the checked Serve parameters
in declaration order. The installer verifies the role, member, signature, waits,
revision-bearing descriptor, factory, recipe root and assembly digest before it
returns the pinned entry. See [the Prepare process contract](launch.md#preparing-the-pending-trigger-report).

Local callable records (role 2) follow the roots, sorted by unique adapter identity.
Each records the descriptor and text offset for a reachable, checked `code.bind` adapter.
Its signature and flags words are zero. The loader uses these rows only for descriptor
binding inside the loaded image. Every text offset names a function start.

## PACK-3: The `Compiler` service

Compilation always runs outside the pack host, in a **worker process** the service starts
for that compile. The host started by `hirsel up` supervises a local service; a
fleet worker may be configured with a shared builder on the same machine instead. A
program sees one `Compiler` capability either way.

A request carries one package's source files (path and bytes), a target, a backend and
policy bits. Each selected export names one closed instance by its definition path,
closed type arguments and bound dictionaries in PROG-9 descriptor order. A
monomorphic selection has two empty lists. The worker checks the instance against
the declaration. An open generic selection is refused. The encoded selections count
toward the input cap. The worker checks the source and links the union
of the selected functions' reachable units. A callable export has a PACK-15 adapter.
A selected Place registration has the activation role and a private activator. Reordering
the selection preserves the module bytes and key. An empty selection builds the
program entry. Policy bit 0 selects the same recording instrumentation as
`hirsel build --emit module --set build.recording=true`. It participates in the module key for both
program roots and typed exports. A reply is a module (its bytes, digest and key) or one refusal.
A reply that is a function of the request is cached by request digest. A reply that
reports a cap, the queue or the host is never cached:

| refusal | when | cached |
|---|---|---|
| `Rejected(diagnostics)` | the typed module build result reports checker rejection | by request digest |
| `Unsupported(reason)` | the typed module build result gives the reason the release cannot be a module: it reaches a `foreign` or `exec` row, needs writable or thread-local data, needs an import outside the row table, or asks for policy bits or a target the `Compiler` does not build | by request digest |
| `Limit(Input)` | the request exceeds `input_bytes` | no |
| `Limit(Cpu)` | the worker used more than `cpu_seconds` of processor time | no |
| `Limit(Memory)` | the worker needed more than `memory_bytes` | no |
| `Limit(Wall)` | the worker ran longer than `wall_ms` | no |
| `Limit(Output)` | the module exceeds `output_bytes` | no |
| `Busy` | the service's bounded queue is full | no |
| `ToolRefusal` | the typed module build result reports an explicit tool refusal | no |
| `Unavailable` | the host cannot prepare or start the worker, or cannot collect its reply due to a host I/O failure | no |
| `Internal` | a started worker crashes or returns a missing, malformed or mismatched reply | no |

### Guest source

A program runs guest source through one of two operations. Each has one engine and
one contract, and the caller names no engine. `std.guest.evaluate` returns the value of
one call of a guest export. The worker interprets the call. It needs no `Loader` and
stores nothing. `compiler.compile_module` returns a reference to native code that the
program admits, loads and calls as `Code[F]` (PACK-6). No evaluation is promoted to
native code, and no compiled call falls back to interpretation.

```hirsel core
pub opaque resource type Closure

pub type Source { path: String, text: String }
pub type Guest { sources: List[Source], module: String, export: String, source_limit: u64 }

pub type Span { file: String, line: u64, column: u64, end_line: u64, end_column: u64 }
pub type Related { at: Span, role: String }
pub type Edit { at: Span, text: String }
pub type Applicability = Safe | Maybe | Placeholder
pub type Fix { applicability: Applicability, edits: List[Edit] }
pub type Diagnostic { rule: String, at: Span, message: String, declared: Option[String], required: Option[String], related: List[Related], fixes: List[Fix] }
pub type Report { rows: List[Diagnostic], dropped: u64 }

pub type CompileError = Diagnostics(Report) | Refused(compiler.Refusal)
pub type EvaluateError = Diagnostics(Report) | Compute(OutOfTime) | Memory(u64) | Failed(List[String]) | Refused(compiler.Refusal)

pub fn closure(c: Compiler, archive: Bytes) -> Result[Closure, CompileError] waits
pub fn evaluate[F](k: Closure, guest: Guest, abi: compiler.ExportAbi[F], input: Bytes, step_limit: u64, byte_limit: u64) -> Result[Bytes, EvaluateError] waits
pub fn compile_module[F](k: Closure, guest: Guest, abi: compiler.ExportAbi[F]) -> Result[compiler.ExportRef[F], CompileError] waits
```

These declarations belong to the `compiler` module beside `ExportAbi`, `ExportRef`,
`Refusal`, `limits` and `admit_module`. Core's `evaluate` is bytes in and bytes out:
`input` is the canonical encoding of the argument and the reply that of the result.
The typed form is declared in the `std.guest` module, because a type's canonical
encoding is the std codec's:

```hirsel signatures std/guest
pub fn evaluate[I: codec, O: codec](k: compiler.Closure, guest: compiler.Guest, abi: compiler.ExportAbi[fn(I) -> O], input: I, step_limit: u64, byte_limit: u64) -> Result[O, compiler.EvaluateError] waits
pub fn adapt[I: codec, O: codec](export: fn(I) -> O, input: Bytes) -> Bytes
```

It encodes `input` with `codec.of[I]()` and decodes the reply with `codec.of[O]()`.
An input that does not encode returns `Refused(Limit(Input))`. `adapt` is the entry
the worker runs.

**Closure.** `compiler.closure(c, archive)` takes a Compiler grant and the bytes of a
[declared guest archive or a verified archive file](packages.md#preparing-an-archive-for-guest-compilation).
The archive carries every member of the verified closure, so all published
dependency bytes come from it, and the handoff gives the guest compiler no
filesystem or registry authority. The designation verifies the archive, checks its
packages once and holds the result under the returned `Closure`. A `Closure`
belongs to the designation that made it and carries that designation, so the two
operations take no separate Compiler grant. Its **closure digest** is the archive's
content root. The held bytes count against the designation's
[`host.compiler.output_bytes`](../launch-settings.md#host-compiler-output-bytes);
a closure that does not fit returns `Refused(Limit(Output))`. Dropping the `Closure`
releases the hold. References issued under it stay valid.

The grant's `compiler.limits(c)` gives the process and byte limits. Its `raw_bytes`
bounds each framed request, the archive included, and the worker bounds the
expanded archive by the same allowance. An oversized request returns
`Refused(Limit(Input))`. A missing, corrupt, extra or oversized expanded member
returns `Diagnostics` with one row whose `rule` is `PACK-3` and whose message
names the archive refusal, with every position zero.

The held closure contains the checked form of each package in the archive. A
request therefore checks only the head package with the guest's sources. The held
form is a function of the toolchain and the archive and of no guest, so requests
that share it learn nothing about each other from it. Workers read it and cannot
write it.

**Guest.** `sources` gives Hirsel source members of the archive's head package by
relative path. A path that names an existing Hirsel member takes that member's
place, and a new path adds a member. A path that names a member of another
package, or a member that is not Hirsel source, is refused with a diagnostic at
that path. A repeated path is refused. `module` is the module path that declares
the export and `export` is its name there. `source_limit` bounds the summed UTF-8
length of the texts. A request over it returns `Refused(Limit(Input))` before any
worker starts. The guest declares no dependency: its imports resolve only to
packages in the closure.

**Shared types.** The `abi` argument is the checker-produced
`compiler.ExportAbi[F]` from `compiler.export_abi()`. It pins the closed PACK-14
signature of `F`, with the types reached through its parameters and result and with
its effects (`waits`, `noalloc`). The worker requires the export to be public and
to have exactly that signature. A type that both sides name comes from one package
that the host program depends on and the closure pins, so nominal identity
([PROG-9](programs.md#prog-9-code-descriptors)) decides whether the two signatures
are equal. A mismatch is a `PACK-14` diagnostic at the export's declaration, or at the
beginning of the first submitted source when the declaration is absent, with
`required` holding the pinned signature and `declared` the export's when it exists.

**Diagnostics.** A checker rejection returns `Diagnostics(report)`. Each row is
the checker's diagnostic: its rule ID ([diagnostics](diagnostics.md)), primary
span, message, the related sites with their roles, and the fixes with their
applicability and edits. A resource refusal or an unbuilt construct is a `PROG-6`
row, and a refused source path or a repeated one is a `PACK-3` row at that path.
`declared` and `required` hold the two types or
signatures of a mismatch and are `None` otherwise. Lines are one-based and columns
count Unicode scalars from one. A span covers `line:column` up to and excluding
`end_line:end_column`. `file` is the submitted path for a submitted source and the
package member path for any other member. The row carries no source text, which
the caller cuts from the sources it submitted. Rows are in checker order. When the
encoded rows exceed
[`host.compiler.diagnostics_bytes`](../launch-settings.md#host-compiler-diagnostics-bytes),
the report keeps the longest prefix of rows that fits and `dropped` counts the
rest. A report with rejections always has at least one row or a positive
`dropped`. Neither guest operation returns `Rejected`.

**`evaluate`.** The request is the pinned signature, the guest, the canonical
encoding of `input` and the two limits. `I` and `O` are `codec` data and the
export is `fn(I) -> O` with no `waits`. The worker adds a source member
`hirsel_evaluate.hirsel` to the head package whose `run(input: Bytes) -> Bytes`
calls `std.guest.adapt` with the export; a guest that submits that path is refused
with a `PACK-3` diagnostic. The worker checks the guest and admits the
adapter's whole call graph, the export, its codecs and everything they reach, under the
[closed call graph rule](hcfg.md#hcfg-validate-1-witnessed-document-validation)
of validation hooks: an entry that reaches a closed-list function other than
`code.revision`, a function with no body, a host operation, a granted authority, a wait or task channel, `isolate`,
a `bound` scope, or a call through a function value whose target is not named in
the calling function is refused with a `PACK-3` diagnostic at the export that
names the offending function and the calls that reach it. Nothing of a refused
guest runs.

The adapter decodes the input and runs the export on the executor that runs
validation hooks, under `step_limit`, `byte_limit` and that executor's activation
allowance. Steps are the entry's core instructions, terminators and byte work
under the executor's cost schedule. They do not depend on the host, the target or
the build, so one request has one value, one step count and one stop on every
host. Decoding the input and encoding the result are guest code, so they count in
those steps and bytes. The input's bytes are charged to `byte_limit` first. The reply
is the canonical encoding of the result or one **canonical stop**:
`Compute(OutOfTime)` carrying `step_limit` at the step limit, `Memory` carrying
`byte_limit` at the byte limit, or `Failed` with the text of each cause, primary
first, when the guest fails, its input does not decode, or it exceeds the activation
allowance. A cause chain is text because its sites are the worker's, not the caller's. The
steps the evaluation spent are charged to the caller's own step bound when the
reply is delivered. A cached reply charges the same steps.

`step_limit` and `byte_limit` may not exceed the designation's
[`host.compiler.evaluate_steps` and `host.compiler.evaluate_bytes`](hcfg.md#pack-host-compiler-settings).
A larger request returns `Refused(Limit(Input))`. A worker that a process cap stops
during an evaluation returns that cap's refusal, never a canonical stop.

**`compile_module`.** The worker checks the guest as above, links the export's
reachable units with its PACK-15 adapter and builds a module for the host target.
A successful `compiler.ExportRef[F]` carries the module `key`, module `digest` and
callable `entry` identity, each 32 bytes. The issuing designation holds the local
PACK-1 binding and the exact module bytes in private storage. The caller holding
the Compiler and Loader grants calls `compiler.admit_module(c, pool, reference)`,
then `code.load(pool, reference.key, reference.entry)` with the expected `Code[F]`.
The host resolves the key and digest through the issuing designation, admits those
bytes to the designated pool, and loads the entry under PACK-14 with the caller's
`F`. An unknown key or digest on the issuing Compiler returns `NotAdmitted` before
the pool receives any bytes. Guest allocations and traversal in a compiled call
take their ordinary byte and step charges, and the caller bounds them with
`bound bytes`, `isolate` and `bound steps` (`code.run_step`).

**Request cache.** A designation keeps one cache of guest replies. The key is the
digest of the whole request under the designation's toolchain identity, target and
policy bits: the operation, the closure digest, each source path and text in path
order, `module`, `export`, the pinned signature, and for `evaluate` the encoded
input and both limits. Identical requests under one key yield the same reference,
value, report or stop.

| reply | cached |
|---|---|
| a reference, a value, a report, a canonical stop, `Unsupported(reason)` | yes |
| `Limit(_)`, `Busy`, `Unavailable`, `Internal` | never |

Requests for one key are single-flight: concurrent requests share one worker and
receive its reply. A reply that is never cached is delivered to the requests that
shared the worker, and the next request starts a new one.

The cache belongs to its designation and lives in that designation's scratch
storage. No other designation reads it. It ends with the designation, and nothing
of it persists: a program that must keep a result across designations stores the
source and closure digest, or the evaluated value, and never module bytes. Callers
that share a designation can learn from timing that an identical request was made
before. A program that must hide that holds one designation for each class of
caller it keeps apart.

**Stored modules.** Cached replies and stored module bytes count against the
designation's `output_bytes`. Storing the same binding again consumes nothing. When
a new reply needs room, the designation drops cached replies in least recently
used order, where issuing a reply from the cache or admitting its module is a use.
It never drops a module that a pool holds (PACK-6). A dropped module's reference
answers `NotAdmitted` at `admit_module`, and compiling the same request again
yields the same reference, which admits and loads. `Refused(Limit(Output))` is
returned only when a single reply, or a closure, exceeds the room that dropping
every droppable reply leaves.

**Library checks.** A `check_library` request
([registry, compiler admission](registry.md#2-compiler-admission)) has three inputs: the
request's own bytes, the package images the installed toolchain shipped, and the
designation's image cache, which holds the images this designation's workers checked on
this host. The worker checks the head from its bytes over those images and checks from
source only a package that has no valid image. The image cache is separate from the reply
cache above: its directory and byte limit are operator settings
([`host.registry.check.images`](../operator-settings.md#host-registry-check-images),
[`host.registry.check.image_bytes`](../operator-settings.md#host-registry-check-image-bytes)), it may
outlive the designation, and it holds no reply. No image arrives from a remote.

**Authority and bounds.**

| concern | rule | enforced by |
|---|---|---|
| authority while compiling | source names no file, socket or registry; imports resolve inside the verified archive; foreign members are refused; computed constants run on the hook executor | the checker (PACK-1 item 3) |
| cost of compiling | processor seconds, memory, wall time, output bytes, input bytes, seats and queue of the designation | the caps below and the refusal table |
| authority of an evaluated call | none: the entry reaches no wait, host operation or grant, and `I` and `O` are `codec` data | the closed call graph rule, as a diagnostic |
| authority of a compiled call | exactly the parameters of `F`; the pool's import mask (PACK-7) refuses a module with an import outside its classes | the pinned signature and the loader |
| effects (`waits`, `noalloc`) | part of `F` and of its signature digest; an export with another effect does not match | the export check |
| steps, bytes and depth of a guest call | the caller's: `step_limit` and `byte_limit` on `evaluate`; `bound bytes`, `isolate` and `bound steps` around a compiled call | the executor; the runtime |
| stops a guest can cause | evaluated: a typed error, or a refusal when a cap stops the worker; compiled: the table of PACK-13 | PACK-13 |

**Hosts.**

| host | `evaluate` | `compile_module` and `Code[F]` |
|---|---|---|
| Linux x86-64 and aarch64 | yes | yes |
| macOS | yes | `Refused(Unsupported(reason))` |
| iOS, and any host with no compiler worker | `Refused(Unavailable(reason))` | prelinked code only (PACK-5) |
| freestanding `wasm32` | no grants | no grants |
| a program run by the evaluator engine | yes, when its world designates a compiler | `compile_module` compiles; `admit_module` and `code.load` answer `Unsupported` |

The worker is a separate process on every host that has one. Only an admitted
module enters a pool. No host builds a `Code[F]` from source without loading a
native module.

### Worker seats and caps

At open a pack host binds [`host.compiler.workers`](../operator-settings.md#host-compiler-workers) worker seats and
[`host.compiler.queue`](../operator-settings.md#host-compiler-queue) waiting seats. It funds worker memory, replies, diagnostics,
retired code and admitted input against the host allowance. The service charges each running
or queued request before creating its job directory. A full queue returns `Busy`.
The local pack host reads `host_v1.PackSession` and accepts scoped `--set KEY=VALUE` assignments. Its programmatic opener binds the same fields.

- **Processor.** [`host.compiler.cpu_seconds`](../launch-settings.md#host-compiler-cpu-seconds) sets the kernel's per-process CPU limit (`RLIMIT_CPU`). The worker ends at the
  cap.
- **Memory.** The worker's startup memory guard holds [`host.compiler.memory_bytes`](../launch-settings.md#host-compiler-memory-bytes)
  (`HIRSEL_MEMORY_LIMIT`): on Linux the soft `RLIMIT_DATA`, on macOS the allocator's capped
  arena. If the allocator cannot represent the limit in whole arena blocks, the worker
  refuses to start and reports the block size. A refused allocation ends the worker with
  exit status 71.
- **Threads.** The worker compiles on one thread (`HIRSEL_JOBS=1`) whatever the host's CPU
  count, so a memory cap that holds a request on one host holds it on every host. The host's
  parallelism is its worker seats.
- **Output.** The kernel's file size limit (`RLIMIT_FSIZE`) is `output_bytes + 1`, and the
  supervisor refuses a module longer than [`host.compiler.output_bytes`](../launch-settings.md#host-compiler-output-bytes).
- **Wall.** The supervisor kills the worker's process group at [`host.compiler.wall_ms`](../launch-settings.md#host-compiler-wall-ms).
- Source paths, contents and encoded export selections count toward [`host.compiler.input_bytes`](../launch-settings.md#host-compiler-input-bytes). The supervisor checks the complete input before allocating a job. [`host.compiler.diagnostics_bytes`](../launch-settings.md#host-compiler-diagnostics-bytes) bounds the diagnostic rows a reply retains. Rows past it are counted in the reply and are never a refusal.
- **Core dumps** are off in the worker (`RLIMIT_CORE = 0`).

A refusal never ends, stalls or grows the pack host: the host waits on the worker's pipe until
the wall deadline and holds no worker memory. Requests for one key are single-flight: later
requests wait for the first reply. A worker's reply is accepted only if it is a well-formed
module whose target, backend, policy bits and `abi` are the request's and this host's.

The service writes an admission (PACK-1) for each module it returns, into the host's own
admission table.

## PACK-4: The code slab on Linux

Linux x86-64 and aarch64 keep the whole text band executable and write it through a
second view of the same memory that only the loader holds. No mapping is writable and
executable at once, the writer view's address never leaves the loader, and no file
descriptor can write live code.

1. **Bands.** A slab reserves one range of address space for two adjacent bands, a
   **text band** then a **data band**, each at most 1 GiB, so every text-to-data distance
   fits every fixup field. The text band is one shared mapping of a fixed-length `memfd`,
   `PROT_READ | PROT_EXEC` over its whole length. The loader maps the same file once more
   at an unrelated address, `PROT_READ | PROT_WRITE`: the **writer view**. The file is
   then sealed against resizing, against `write` and against any further writable
   mapping, and its descriptor is closed. Both views are kept out of fork children and
   core dumps. The data band is anonymous `PROT_NONE` memory. A reservation costs address
   space only. A slab is not created (`Unsupported`) unless its two code views are exactly
   two mappings of that file, the text view `r-xs` and the writer view `rw-s`.

   A text page the loader has never written reads as zero. That is a trap on aarch64 and
   an instruction on x86-64, so on x86-64 the loader fills each range it takes from the
   text band with the trap pattern before it installs into it. Text the loader has never
   taken is zero, and no address in it was ever anyone's.
2. **Cohorts.** A **cohort** is a run in the text band and a page-aligned run in the data
   band. An open cohort's data run is mapped `PROT_READ | PROT_WRITE`, and its text is
   written through the writer view. Its text is executable while it is written, and no
   address in it has left the loader. Installs are bump-packed into it, each image at the
   module's alignment (64 bytes or more, so no two images share a cache line). An install
   that is refused after it took its room gives the room back, and a cohort it opened is
   gone.
3. **Batch.** A batch is the installs that land in one open cohort. It closes 250 µs after
   its first install, at once when an install asks for an immediate flush, or when the
   cohort is full.
4. **Publish.** In order:
   1. copy `data` into the data run and `text` through the writer view, with import slots
      written and fixups applied and range-checked;
   2. fill every text byte of the run outside an image with the trap pattern (x86-64
      `0xCC`; aarch64 the zero word, `udf #0`);
   3. one `mprotect` of the data run to `PROT_READ`;
   4. aarch64: cache maintenance over the text run, `dc cvau` through the writer view and
      `ic ivau` through the text view, then `isb`;
   5. one `membarrier(MEMBARRIER_CMD_PRIVATE_EXPEDITED_SYNC_CORE)`;
   6. add the batch's images to the PC table (PACK-9);
   7. release the images to their callers.

   No address in the cohort leaves the loader before step 7. A slab whose process cannot
   register for that `membarrier` command is not created (`Unsupported`), and its host runs
   Places in separate processes. When the host refuses step 3 or step 5, every install of
   the batch is refused `Unsynchronized`, no address of the batch leaves the loader, and
   its images are retired as dead ones.
5. **Retire and recycle.** An image is dead when its count is zero (PACK-6). The thread
   that drops the last count only hands the image to the loader: it takes no lock,
   allocates nothing and makes no system call, so a dispatching worker can be that
   thread. The loader **reclaims** the dead images it was handed at the start of each
   load and whenever the pack host calls `reclaim`. For each one it:
   1. removes the image from the interning table, unless a newer install of the same
      digest is there;
   2. removes the image's row from the PC table in every chunk the image spans and waits
      until no hazard slot names an old array (PACK-9);
   3. overwrites the image's text with the trap pattern through the writer view and
      repeats steps 4.4 and 4.5 over it. A stale jump into it traps, whether or not a
      live image shares its page. An image that dies before its cohort is published is
      filled the same way.

   Dead text the host refuses to synchronize is counted (`unrevoked`). Its cohort stays
   out of use, `reclaim` answers `Unsynchronized`, and every later reclaim asks the host
   again before it does anything else. The pool's other cohorts are unaffected and it
   goes on loading. A dead image's bytes count as installed until its cohort is recycled.

   A cohort is dead when every image in it is dead and none of its text is unrevoked. The
   loader then returns its text run to the slab with the trap bytes in place, maps its
   data run `PROT_NONE`, returns the data pages (`MADV_DONTNEED`), and returns both
   ranges. The range may later open as a new cohort.
6. **`mseal`** is never applied to a slab.

## PACK-5: The code slab on Apple targets

- **macOS arm64.** Both bands are one anonymous `MAP_JIT` reservation, because a `MAP_JIT`
  mapping cannot be placed beside another; the data band is never mapped executable. Only the pack host
  binary carries the hardened-runtime JIT entitlement; standalone executables are
  unchanged. One dedicated OS **loader thread**, which never runs a task or a fiber, does
  every write to the text band: it opens its per-thread write window, writes, and closes
  the window; the installing thread waits for it. The publisher then calls
  `sys_icache_invalidate` over the run, executes `isb`, and has the kernel stop every
  other thread of the process off its core once (`task_threads`, then `thread_get_state`
  of each): a stopped thread returns to user code through an exception return, so no
  thread goes on running instructions it fetched before the invalidation. A thread that
  exits meanwhile needs no stop. This takes the place of PACK-4 step 4.5, and a refusal
  of it is `Unsynchronized` in the same way. The publisher then performs steps 4.6 and
  4.7. No thread enters or leaves anything around a call of loaded code, so a thread
  may load or reclaim while it is inside one. The window is per
  thread, so no worker ever sees the band writable; a text run that is being filled is
  executable to them, and no address in it has left the loader. The data band is
  published with one `mprotect`. Recycling follows PACK-4, except that returned pages may keep their bytes
  (`MADV_FREE`), so a range is filled with the trap pattern when it is next mapped.
  Reclaiming a dead image follows PACK-4 step 5, and the loader thread also fills the
  part of the dead image on a page a live image shares with the trap pattern, then
  invalidates the instruction cache over it; a stale jump into it traps. A
  process that has no per-thread write window (a virtual machine guest, for one) or whose
  `MAP_JIT` reservation is denied has no slab (`Unsupported`).
- **iOS, and any host that denies dynamic code.** There is no slab. Every image is
  **prelinked**: compiled ahead of time, signed with the application, and registered in the
  host image's table by module key. `load` of a key in that table returns its `Code[F]`;
  any other key is refused `NotPrelinked`. No evaluator and no bytecode exist on these
  hosts. A table row holds the module key, the module digest, the text address and each
  entry's role, identity, signature, waits flag and code and descriptor addresses.
  The signed text and data ranges delimit the image for native descriptor binding. A prelinked image is interned, counted and
  quarantined like an installed one, uses no budget and has no PC table row. A loader
  whose band length is zero has no slab on any host and gives prelinked images only.

Callers cannot tell the three apart: all of them give the `Code[F]` of PACK-6.

## PACK-6: `Code[F]`

An **image** is one installed module. `Code[F]` is a counted handle to one entry of one
image, where `F` is the entry's callable type. The loader gives a `Code[F]` only for an
entry whose `signature` digest equals the digest of `F`.

1. **Interning.** A loader holds one image per module digest. Loading a digest that is
   already installed returns a handle to the same image and installs nothing, so a thousand
   Places from one release share one copy of its code, and returning to an earlier release
   that is still installed compiles and installs nothing.
2. **Counts.** An image is alive while any `Code` names it. A slot's current code holds one
   count. A unit holds one from its spawn until its end is published. A worker's table
   holds one per row. A call takes no count: it borrows a handle its caller already owns.
3. **Slots and `activate`.** A **slot** holds `(version, Code)`. `activate(expected, code)`
   takes the slot's lock; if the slot's version is not `expected` it fails with
   `Stale(current)`; otherwise it stores `code`, adds one to the version and returns the
   new version. That store is the linearisation point. `activate` never waits for a call, a
   worker or a unit that still uses the old code.
4. **Worker tables.** Each worker owns a private table of 64 rows `(slot, version, Code)`,
   evicting the least recently used. To dispatch, a worker reads the slot's version (a
   plain load); when its row has that version it borrows the row's `Code` with no atomic
   operation and no write to shared memory. Otherwise it takes the slot's lock, clones the
   current `Code` into the row and drops the old one. An active worker drops unborrowed rows whose slot has moved on
   when it sees the pool's update counter change. Before parking it drops every unborrowed
   row, so retirement can reclaim the image while the worker sleeps.
5. **Retired code.** An image that no slot names is **retired**. The pool limits retired code with
   [`host.compiler.retired_code_bytes`](../launch-settings.md#host-compiler-retired-code-bytes).
   Set it at launcher startup with `--set host.compiler.retired_code_bytes=BYTES`.
   Bytes count against it from the moment
   an image is retired until its cohort is recycled. An `activate` that would retire an
   image past the budget fails with `Capacity` and changes nothing. The bytes of a
   dead cohort return at the loader's next reclaim (PACK-4 step 5), so a host that
   activates without loading calls `reclaim` before it treats `Capacity` as final.
   A serving pack host reserves the outgoing image's bytes at Stage before Runner can commit
   the replacement in Store. A Stage that would exceed the budget fails and leaves the head
   serving. Pending stages share the pool budget. Abandoning a Stage releases its reservation.
   Publish consumes the reservation and the loader charges any newly retired image until its
   cohort is recycled. Starting with an empty slot and reusing the same image require no
   retirement bytes. There is no limit on how many generations are alive or for how long.
6. **Installed code.** A pool has an **installed-code byte budget**. A load that would
   exceed it fails with `Capacity`.
7. **Unload.** When an image's count reaches zero it is handed to the loader, which
   retires it at its next reclaim and recycles its cohort when the cohort is dead
   (PACK-4 step 5). Until that reclaim, a load of the same digest installs a new image.
8. **Guest modules.** `compiler.admit_module` binds a module that a designation stores
   (PACK-3) into the pool's admission table. The pool **holds** that module from a
   successful `admit_module` until the pool has recycled its last image of the digest,
   or until the pool closes when it never loaded one. A held module is never dropped
   from the designation's storage, so a `code.load` of its key and entry finds its
   bytes for as long as the pool holds it. When no pool holds a module, the
   designation may drop it for room, least recently used first. `admit_module` with
   a dropped module's reference answers `NotAdmitted` and gives the pool no bytes.
   Dropping changes no installed image, slot, count or handle. Compiling the same
   request again yields a reference equal in `key`, `digest` and `entry`, which
   admits and loads.

## PACK-7: The import mask

A loader is created with a **mask**: the set of import classes (PACK-2) its pool admits. A
module with an import whose class is outside the mask is refused at load with
`Import(row)`, before any byte is copied. The mask of a pure-Hirsel pool is
`pure | metered | task`. The classes `foreign`, `exec` and `launch` are in no pack host's
mask: a release that reaches them runs in its own process.

The serving pool admits Runner-private startup getters in the Provider class. The toolchain
Runner may take the Front stream, the lifecycle control stream, the scoped scratch
directory, the typed serving launch fields and the opaque handle to this Place’s
installed bindings from this Execution. A Hub's Runner also takes the local and upstream
`places` relay streams from its own serving startup record. Each getter takes its field
once. The Runner reads the launch's Places flag through the same private provider interface
when serving, preparing or installing a Place. The bindings getter checks the same-image
transfer descriptor and its closed result type. Runner supplies that witness. A staged candidate is another
image, so its take checks the closed result type alone; staging matched it to the current one. A Place supplies no
path, descriptor or group selector to any startup getter. Release admission refuses these
operations outside the toolchain Runner module.

Runner reads launch words only at launch. A serving factory reaches no `launch` row: what
serving needs of its launch (image digest, target, revision, allowance, Store identity,
completion witness, generation, seat presence) comes from the typed serving fields, and a resident
generation switch takes the same witness. A serving image therefore loads under the
Provider mask, and a factory that reached a launch word would be refused `Import(row)`.

The ingress import reads supervised ingress and process secret rights. It is in the
`launch` class, so every loadable Place mask refuses it, and release admission refuses it
outside the toolchain Runner module. Runner's ingress entry takes the control session once.
For each transfer number the launcher names, it takes the listener and then the Place
stream that arrived with it (launch.md "Ingress rights").

Runner reads a Fleet seat through a separate Runner-only Provider import. It reads
only this Execution's seat designations and text fields (fleet.md "The seat").

The mask is checked on the import table, and PACK-2 leaves code no other way to reach the
host, so a module cannot call a row its mask excludes. Admitting a root on the
running Unit pool and receiving its retirement are host operations excluded from
every Place import mask.

Ordinary Loader grants exclude Runner-only rows, including `front_session`, even
when their pool admits Provider. The same exclusion applies to new loads,
prelinked code and lookups of an image already installed. The signed prelinked
directory names each image's runtime imports. Only the launcher holds the
serving installation authority for its pool. It installs the image assembled
from the admitted recipe, by digest. Release admission checks each private call
in its defining toolchain Runner module before assembly. Native installation
needs no module provenance. A Loader grant cannot issue this authority.

A module build reports its root roles and PACK-7 import admission for the pure,
provider, and launcher serving pools. The provider pool adds `provider` to the
pure mask. The serving installer uses that same mask with access to Runner-only
rows. For a refusal the report lists all blocking runtime imports and their
classes. The concrete host binds row addresses when it loads the module.

## PACK-8: Fetching and sharing

- A module is stored and fetched by its digest. A host that lacks one asks its content
  store for exactly that digest.
- Images are interned per whole release (PACK-6), always.
- A module imports only runtime rows. The `core` and `std` code a release reaches is in
  its own module.
- Sharing below a whole release (a package or partition group across different releases)
  is not in version 2. Two modules share the 64 KiB blocks whose table digests are equal,
  and a writer stores only the blocks that changed.
- A package image ([packages §10](packages.md#package-images)) is the checker's
  result for one package, shared between a user's builds. It holds no native
  code, a pack host never opens one, and it changes nothing above: the
  `Compiler` service lowers a release's CoreIR into one module however that
  CoreIR was checked.

## PACK-9: Frame information and the PC table

1. **Frame pointers** are kept in all loaded code.
2. **CFI is not resident.** A module's `cfi` section holds DWARF call frame information
   whose code addresses are offsets into `text`, with one CIE per module and one FDE per
   span. It stays in the content store. The loader does not read it and registers nothing
   with a system unwinder (`__register_frame` is never called).
3. **The PC table** maps a code address to the image that owns it. It is the only resident
   record per image outside the image itself: one 24-byte row `(start: u32, length: u32,
   digest: [u8; 16])`, where `start` is an offset in the text band and `digest` is the
   first 16 bytes of the module digest. The text band is divided into 2 MiB chunks; each
   chunk has one immutable sorted array of the rows that overlap it, reached through a
   directory indexed by chunk. A publish, a reclaim of a dead image or a recycle builds
   new arrays for the chunks it touches and swaps their directory entries.
4. **Readers** are signal handlers: the profile sampler and the fault reporter. A reader
   claims a free **hazard slot** of the table's 64 by storing the array pointer in it,
   re-reads the directory entry to confirm it, searches, and clears the slot. It allocates
   nothing, takes no lock and reads no thread-local state, so a handler that interrupts
   another reader on its own thread claims a second slot. A replaced array is freed when
   no hazard slot holds it. An image has one row from its publish until the loader
   reclaims it after its death (PACK-4 step 5).
5. **Samples.** The sampler records, for the interrupted PC, each frame-pointer return
   address and the return-address candidate (the word at the stack pointer on x86-64, the
   link register on aarch64), the pair `(digest, text offset)` the table gives at capture.
   A consumer thread fetches `spans`, `names` and `cfi` by digest and uses the CFI to
   decide whether the PC was in a prologue or epilogue, where the candidate is the caller.

   The runtime's sampler writes the pairs as one `CodeFrames` record (kind 14) directly
   after the sample's `CpuSample` record, and only when the table gave at least one. Its
   words are the thread id, then four words for each address an image owns: the address's
   index in the sample, its text offset, and the digest prefix as two little-endian words.
6. **Faults.** A hardware fault whose PC is in the text band, taken while a task of an
   execution runs, is a fault in loaded code. In a serving pool the process exits with
   status 102. In an embedded loader pool the execution stops with the run stop `Code`
   ([FAIL-15](failure.md#fail-15-run-stops)): the pool stops and the process goes on. The
   report names the module digest, text offset and span name, and the digest is
   **quarantined**: this host refuses to load it again (`Quarantined`). The handler
   resolves the PC and records the first such fault on the execution; the quarantine and
   the span name, which is read from the module by digest, are the reporter's work outside
   the handler, after the pool has stopped. The reporter goes by the recorded digest and
   never resolves the PC again: by then the image may be dead and its address another
   image's.

   - **Signals.** A process that has a loader takes `SIGSEGV`, `SIGBUS`, `SIGILL`,
     `SIGTRAP` and `SIGFPE` through the runtime's one fault handler, under the rules of
     [EMB-3](embed.md#emb-3-embedded-launch): a signal that is not a fault in loaded code
     goes to the action the handler replaced. The PC of an x86-64 breakpoint trap is the
     address of the trap byte, one less than the address the kernel reports.
   - **A stale address.** A PC in the text band that no row owns is in the text of a dead
     image (PACK-4 step 5). A serving pack host still exits. An embedded execution stops
     with `Code`. Its report names no image and nothing is quarantined.
   - **A stack fault first.** A fault on a task stack's guard or growth pages keeps its
     own meaning (`Stack`, `HostMemory`, growth) wherever its PC is.
   - **The join.** The runtime does not link the loader. A pack host registers each
     pool's bands and its loader's lookups with the runtime when it makes the pool, and
     takes the row addresses its loader binds imports to from its own image. The
     runtime finds the pool of an address by its band, and the pool's `Loader`
     capability handle is the one that registration gave. A row the image lacks
     (the law and measurement rows) has no address, and a module that imports one is
     refused as `Import(row)`.
7. **Causes.** On supported 64-bit targets the prepaid native cell
   starts with the public 32-byte Cause (message/kind carrier at 0, site word at 24),
   the next-cell pointer at 32 and one aligned 64-bit counted data-owner word at 40.
   Funding and reservation state follow at 48. The public value, iterator prefix and
   MEM-24 logical 32-byte charge stay fixed. The native layout is part of the PACK-2 ABI.

   The word is zero on reservation. Zero in a recorded cell means all referenced
   literal/source data has process lifetime or is owned by the moved message itself.
   Otherwise it points to a native owner for the exact R/NX literal storage and source
   directory for this cause. The mutable counts live outside the read-only bytes.
   The directory owns the release-local site map and the source bytes needed to render
   it (or their immutable content-store pin). It has no edge to text, an image handle,
   executable glue, a slab cohort or a PC-table row. Install establishes the data
   owners before publishing an entry. They can survive independent recycling of RX.

   Recording takes the site owner from the code supplying the ordinal (the caller for
   an inherited site), while that generation is pinned. Move a heap message and its
   payer unchanged. For a literal, retain its own backing, including when a caller's
   literal fails in a different release. With a single origin the word holds one count
   on its data owner. With two different unloadable origins it holds one counted
   reference to a pair (site owner first, literal owner second), each owning one count.
   The fixed two-reference record is provided with the cell reservation, so even this
   case admits and allocates nothing on failure. A host site or literal uses its
   immortal backing in the corresponding role. Never infer either origin from the
   currently active slot or from the ordinal alone.

   Splicing, catching, joining or moving a chain transfers its cells intact. Iteration
   borrows the cell. On destruction clean the message, release the owner (both counts
   for a pair), then settle the original cell funding. Recycling clears the word.
   Detached copies of message bytes must own their backing. There is no truncation,
   extra logical charge or lookup of live code on any of these paths
   ([FAIL-10](failure.md#fail-10-cause-chain)). Every RX byte becomes eligible for
   ordinary PACK-6 reclaim as soon as its last executable owner is gone, even while a
   chain survives. Formatting uses the recorded owner and ordinal. `core.site_word`
   and tapes contain the unchanged release-local word, never an address, owner tag or
   load-order prefix.

## PACK-10: Refusals

`load` returns a `Code[F]` or exactly one of these. No refusal installs anything, and none
ends the host.

| refusal | when |
|---|---|
| `NotAdmitted` | the host holds no admission binding this module's key to its digest |
| `Malformed(what)` | the bytes are not a well-formed version 2 module |
| `Mismatch(field)` | `target`, `abi` or `policy` differs from the loader's |
| `Import(row)` | an import's class is outside the mask, or the host image lacks the row |
| `Fixup(index)` | a fixup is refused by PACK-2; the text table's records count first |
| `NoEntry` | the module has no entry with the requested identity and signature |
| `Capacity` | the installed-code budget or the band is exhausted |
| `Quarantined` | the digest faulted on this host |
| `NotPrelinked` | the host has no slab and its image lacks the key |
| `Unsupported` | the host cannot publish code (PACK-4), or a module's alignment is above a page |
| `Unsynchronized` | the host refused to synchronize this publication (PACK-4 step 4); the batch's images are retired as dead ones, and `code.load` reports it as `Unsupported` |

## PACK-11: The context line

Internal native calls carry the task context in `r15` on x86-64 and `x21` on
AArch64. A C entry, including a task resume, installs its context there and
restores the caller's register on return. At a C boundary the context is the
first declared parameter. SysV assigns it to `rdi` for a direct result and
`rsi` when the indirect-result address occupies `rdi`. AArch64 assigns it to
`x0` and uses `x8` for an indirect result on both Linux and Darwin.

The context starts on a 64-byte boundary. Its first 64 bytes form one cache
line. Loaded and linked code read its words at the offsets below.

| offset | bytes | word | meaning |
|---:|---:|---|---|
| 0 | 8 | `payer` | the slot of the byte budget that pays now ([MEM-19](budgets.md#mem-19-limits)) |
| 8 | 8 | `events` | the task's event gate; zero when nothing observes the task |
| 16 | 8 | `steps` | the signed remaining step window ([MEM-30](budgets.md#mem-30-step-bounds)) |
| 24 | 8 | `stack_limit` | the lowest stack address an activation may enter with ([FAIL-17](failure.md)) |
| 32 | 16 | `fast_salt` | the two map salt words |
| 48 | 8 | `heap_heads` | the task heap's size-class free-list heads; null until code pops blocks inline |
| 56 | 8 | `execution` | the record of the execution this task runs for (PACK-13) |

The prepared map hash key follows at 64 and the strong key at 96. Native byte bounds
also use the open byte-bound depth at 144 and the active domain's reusable-slot free-list
pointer at 152. A null pointer selects the runtime row; otherwise native code may take and
return eligible slots using the frozen funding layout. A change to any of these offsets
changes the runtime ABI revision (PACK-2), so a module built for another layout is refused
`Mismatch(abi)`.

A step account's identity is a number that is never zero and never used twice in a
process. A task takes identities from the process in ranges of 64 and takes its first
range when it first opens an account, so opening a `bound steps` writes no memory another
worker reads.

## PACK-12: Fused scope rows

A contained call wraps one call in a byte bound, a step bound and an isolate. Each of the
three has an enter row and a leave row in the runtime, so the plain lowering makes six
runtime calls around the call. An engine may make fewer by running several of these rows
in one runtime call. This changes what the engine emits, never what the program means:
every bound and isolate is entered and left exactly as [MEM-19](budgets.md#mem-19-limits),
[MEM-30](budgets.md#mem-30-step-bounds) and [FAIL-16](failure.md) say, in the same order,
with the same refusals and the same results.

**Fused enter.** When a function enters a byte bound and then a step bound, or a step bound
and then a byte bound, the first enter's row may make both enters. This is allowed only
when:

1. the second enter runs exactly when the first is admitted, and on no other path;
2. every instruction between the two only reads or writes values and frame memory: none
   can fail, charge or refund bytes, take a step, or call; and
3. the second bound's size is a constant or a value computed before the first enter.

The runtime makes the first enter, and the second only when the first is admitted. A
refused second enter leaves the first entered, and the function then leaves the first by
its own path, as in the plain lowering.

**Fused leave.** When a function leaves two or more of these scopes one after another, the
first leave's row may make all of them, innermost first. This is allowed only when every
instruction between the leaves meets condition 2 above and control reaches each later leave
from the one before it without a branch. A later leave row that is also reached another
way (from a refusal or a caught failure, where the earlier leaves did not run) still makes
its own leave on that path.

**What is fused today.** A function that writes `bound bytes { bound steps { isolate(f) } }`
or `bound steps { bound bytes { isolate(f) } }` enters both bounds in one call and, when the
body returns, leaves the isolate and both bounds in one call: three runtime calls around
the body instead of six. The isolate's enter stays a call of its own, because the step that
meters the call to the isolate lies between the bounds' enters and the isolate's. A bound
that encloses an isolate with no second bound keeps its two enters and makes its two leaves
in one call. A step bound written inside the isolate's body lies in another function and
is not fused with the scopes outside it. The paths that leave after a refusal or a failure
make one call per scope.

**Engine limits.** An engine never fuses a row it lowers without a runtime call (a byte
bound with an empty body). The LLVM engine tests once that the current step bound covers
every step of some loops and regions, and then takes those steps without a check; inside
such a loop or region it starts no fused group at a byte bound's row, so each step is taken
from the step bound the test read.

**Runtime rows.** `hirsel_core_contain_enter(context, order, bytes, steps, site)` returns
the number of enters made (0, 1 or 2) and the byte bound's `available` result; `order` 0 is
bytes then steps and 1 is steps then bytes. `hirsel_core_contain_leave(context, layers)`
leaves the scopes that `layers` names, innermost first, four bits each from the low end: 1
a byte bound, 2 a step bound, 3 an isolate. Both rows are in class `Metered` of the import
table (PACK-2).

## PACK-13: Executions and run stops

An **execution** is one run of a program's entry: a process's own run, or one generation
of an embedded runtime ([EMB-3](embed.md#emb-3-embedded-launch)). The runtime keeps one
record for each. The record holds the entry the execution runs, the configuration every
unit of the execution starts from, the worst exit status its units have returned, and its
end: the first run stop recorded on it, or the host's stop request. None of these is a
process-wide value, so two executions in one process do not read each other's entry,
configuration, status or end.

Every task's context names its execution's record at offset 56 (PACK-11). A unit belongs
to the execution that created it, and a helper unit to the execution of the unit that
spawned it. The record outlives every unit and task of its execution.

**A run stop ends its own execution.** A run stop
([FAIL-15](failure.md#fail-15-run-stops)) is written to the record of the execution whose
task raised it, and ends that execution's tasks. A task that reaches a step check after
its execution has ended leaves without running further. An embedded execution's stop is
reported to its embedder and the process goes on. A process's own run exits with status
102, as FAIL-15 says.

A funding domain follows its bound Unit across worker threads. A registration or
retirement running outside a Unit uses its own thread as the funding owner and
parks on that thread. This rule also applies while the host runs an untied pool.

A pack host's workers bind the Unit's execution for each turn. A recycled Unit ID
belongs to the execution that next claims it. A stop wakes that execution's Units
and waiters. The pool continues dispatching Units for other Places after an
execution stop. A hardware fault in loaded serving code retires the entire pack host (PACK-9).
Loaded code called through `Code[F]` (PACK-6) therefore runs in its caller's execution,
and a run stop raised while it runs ends its caller too. `isolate` does not contain a run
stop ([FAIL-16](failure.md)).

**A computing execution does not hold its siblings back.** A Unit that computes without a
step bound and without waiting keeps its worker until it ends or its execution is stopped.
Every Unit that is ready and queued, on that worker or anywhere else in the pool, is taken
by another worker within 61 of that worker's turns for each other worker in the pool, as
long as some other worker goes on taking turns. A worker never starts a Unit's turn while
a ready Unit sits where only that worker can reach it. Two cases wait for the computing
Unit's turn to end: a Unit it woke itself during that turn, and a Unit whose timer or
socket readiness arrives through that worker's own poller. A pool in which every worker
runs such a Unit serves nothing else until one of them ends.

**Which rows can stop.** Loaded code reaches the runtime only through the import rows
(PACK-2). A row of class `pure` or `metered` needs no capability, so a module that holds
no grant can still call it. Of the stops such a row can reach, none may be one its caller
can bring about by its arguments alone. The stops these rows reach, and why each is not
the caller's to cause, are:

| stop | reached from | why code without a grant cannot cause it |
|---|---|---|
| `PageSize` | the first use of the task heap in the process | the host's page size is read once and does not depend on any argument |
| `StepIds` | opening a step account | identities are taken in ranges of 64 from a 64-bit counter; passing it takes 2^58 range refills |
| `CountOverflow` | a share of a counted value | each holder is a live value of at least one word, so 2^64 holders do not fit in memory |
| `Stack` | a heap or region call that finds less than 16 KiB of stack left | [FAIL-17](failure.md#fail-17-stack-exhaustion) defines the user activation allowance and the engine reserve below the largest frame the ceiling admits |
| `HostMemory` | the task heap, a region refill, the glue list, `argon2id`, and mounting another task's stack at a checkpoint | the bytes were admitted by a limit ([MEM-21](budgets.md#mem-21-admission)); the host refuses them only when it was given less memory than the root limit promises |

`HostMemory` is the one entry that depends on the host: on a host whose memory is
provisioned for the root limit it does not occur, and on an overcommitted host a module
that allocates up to the bytes it was admitted can meet it. A pack host that loads code it
does not trust provisions its memory for its root limit.

A row of these two classes also reaches the stops that belong to its caller's own state:
a checkpoint inside a row may run the scheduler, which serves the execution's other tasks
and its units' connections. Those stops need a task, a unit or a socket, which only a row
of class `task` or `provider` creates.

Arc release during replay waits for the caller’s turn to commit the release event.
It uses the replay state of the current execution and needs no launch capability.

A row of any class that can reach a new stop is listed here with its reason, or is changed
to return a failure. `crates/hirsel-core-rt/audit-stops.py` prints, for each row, the
functions that raise a stop and that the row reaches in the built runtime.

## PACK-14: Loading and calling an entry

The Rust loader implements the counted image, versioned slot and worker cache (PACK-6).
Native typed calls and dispatch use the entry adapter defined in PACK-15.

**Binding.** `code.load[F](loader, key, identity)` returns `Result[Code[F], LoadError]`.
`loader` is a host-issued capability for one pool and import policy. Key and entry
identity are the two PACK-2 digests. The checker requires a closed function type at the
use, including modes, effects, result anchors and concrete type arguments. It derives
the signature itself. Source code cannot supply an expected signature digest, mint an
admission, derive a Loader from a digest, or turn a code address into a callable.
The host resolves the key through its local PACK-1 binding, obtains the exact bytes by
digest, checks the PACK-2 header, imports and fixups, and matches the requested entry
before publishing a new image. An intern hit still requires the binding, policy,
quarantine and entry checks. A host without a slab uses the PACK-5 signed table as its
local binding. The result on refusal is the applicable PACK-10 error. An absent identity,
wrong signature (including a `waits` mismatch), or equal machine layout with a different
source type gives `NoEntry`. Refusal publishes no handle, slot change or new image.

The typed export's PACK-2 signature is the framed hash under
`hirsel.pack-export.v1` of the closed PROG-9 callable type text, the PACK-16 hashes of
each closed parameter referent and result (in order), and the canonical CoreIR lowered
adapter signature digest, as separate parts. Anchors and region binders use PROG-9
positional spelling. For a scoped constructor, hash its compiled type row with its
binders so named, even though its value cannot enter a Held. The entry's waits flag
must agree. The ABI revision distinguishes these adapters from the program-root ABI.
An image records the identities of all requested exports as PACK-2 entries. Public
typed lookup of an activation entry returns `NoEntry`. The loader runs registration
through private activation. Native descriptor binding in a loaded image requires the
descriptor address and its code word to match the same callable or local callable row.
A missing match or an activation descriptor yields no handle.

A native entry receives its Loader through the [launch grant binding](launch.md#release-recipe-and-host-assembly).
In a native program or test, startup resolves each declared pool name in Loader parameter
order. Repeated designations of the same pool share its host-issued handle. The caller
holding the Loader grant loads a candidate by key and typed entry identity under that handle.
`code.checked` runs the candidate check in an isolate and returns the checked code for
`code.activate` only on success. A compile error, load refusal or failed check
leaves the current generation serving. For a bounded call that updates guest Memory,
`code.run_step` dispatches a typed step under the caller's byte and step bounds. It
commits the step's returned Memory and releases its output only when the step succeeds.
Exhausting either allowance ends the call and leaves the committed Memory available to
the next call. Modules from different owners can share a pool. The caller keeps a slot
and committed Memory for each live module. Checking, replacing or calling one module
leaves the other modules' generations and Memory intact.

**Using a handle.** `c(args)`, for `c: Code[F]`, invokes exactly that entry, with the
call checks, argument order, loans and authority of a call of type `F`. A handle can
be moved and explicitly shared within its pool. Both handles then keep the same image.
It has no wire codec or address-based key. Possession permits invocation. It supplies
none of the capabilities the entry takes. PACK-7 checks the transitive imports,
including host-instance dependencies, against the pool policy. Supplying a grant to
a call never widens that mask. Loading and changing a slot require explicit authority.
A Call borrows its handle through the last return and failure cleanup. It cannot yield
a free-standing `F` that outlives the handle.

`code.bind(f)` names a closed top-level function in the calling image under the
inference rules of [PROG-9](programs.md#prog-9-code-descriptors) and produces its
`Code[F]` under that image's existing authority. A binding inside a generic body
specializes the adapter and its descriptor when the enclosing type arguments close.
The adapter can take the selected plain function and its typed environment as
ordinary arguments. Statically linked entries have
process-lifetime backing. `code.identity(c)` and `code.revision(c)` expose the same
PROG-9 bytes and optional revision as the named instance, with views anchored in `c`.
A PROG-9 `StaticFn` remains the plain descriptor for statically bound code. Its
identity equality and its role in codec derivation stay as specified. It cannot
denote an entry looked up by key, nor can an unloadable descriptor or bare callable
escape its image's lifetime, including inside another value.

**Selecting a generation.** `code.slot[F](loader)` creates an empty version-0 slot.
`code.activate(slot, expected, c)` requires write authority to that slot and a handle
of its pool and type. Pool identity is checked before mutation. A foreign pool gives
`WrongPool`. Under the slot lock, a stale expected version gives `Stale(current)`.
A version that would wrap or a retirement exceeding the PACK-6 budget gives
`Capacity`. Success installs the handle and publishes the incremented version at one
linearisation point, even on replacement with the same handle. A refusal preserves
the old entry, version and counts. Dispatch permission alone cannot activate.

`code.dispatch(slot, args…)` returns the entry result in `Ok`, or `Error(Empty)`
without calling user code for an empty slot. Dispatch selects the entry by PACK-6.
A cache hit borrows the matching worker-owned generation with a version load and no shared-line write or refcount increment. A miss takes entry and version
together under the lock. A call overlapping activation may finish on its selected
generation. A later dispatch cannot combine old code with new metadata. The borrowed
row cannot be evicted or refreshed out from under a nested call or a suspended frame.
If the activation leaves worker custody, its continuation takes an owning pin before
the worker can release the row. Every return address, pending cleanup and resumed call
is covered until its last use. A Unit owns its generation from spawn through end
publication. Activation waits for none of them.

## PACK-15: The typed export adapter

Call, Dispatch and Unit use one generated adapter per closed entry. Both native engines
lower the same CoreIR contract. A synchronous Call takes its caller's task, fiber and
PACK-11 context. Dispatch binds the selected Place's execution to worker stock. A
`waits` entry runs only where waiting is allowed, with Unit custody for a parked Place.

1. The adapter takes the current context, a caller-owned, aligned uninitialized
   result place, then the lowered arguments of `F` in order. Its status reports normal
   return or Hirsel failure. A zero-sized result needs no writable bytes. No codec,
   heap argument block or second stack is part of this calling convention.
2. A `view` place is the caller's actual address, CoreIR `Param::Address` with
   `Loan::View`. Its owner stays live and its exposed storage frozen through the last
   use, including cleanup. Overlapping views are legal. A `mut` place is exclusive
   under OWN-9. The result destination is disjoint from live input loans. No address
   may escape beyond its declared anchors. A returned view may borrow caller storage
   only under the result type's anchor contract. A parked activation retains every
   required owner or the borrow is refused by the checker.
3. Value parameters observe normal copy and move semantics, including when passed
   indirectly. A callee that modifies a by-value plain argument and then fails leaves
   the caller's original value intact. A transferred owner has exactly one cleanup
   obligation at each point, including before frame admission. A caught failure
   preserves writes already made through legal mutable loans and effects on capabilities.
4. Construct directly in the result place. The caller may read, move or drop it only
   after normal status. Until then the producer owns initialized components, including
   a pending result if exit cleanup fails. It cleans each exactly once under FAIL-8/9.
   On failure the destination holds no live value. For assignment, stage the result
   before replacing a still-live destination. Returning image-backed data, code or
   cleanup obligations transfers their backing owners before the call's pin ends.
   The result and each `mut` parameter must exclude unowned callables. Mutable writes
   can survive failure. Check every stored field of every variant, tuple component,
   array or container element and referenced payload, including private fields.
   A plain function pointer, a closure with an entry pointer and a `StaticFn`
   descriptor each require backing. Return a `Code[F]` to carry the original owner.
   A `Code[F]` or `CodeSlot[F]` owns its backing independently of the types named in
   `F`. A phantom argument supplies no stored value. Ordinary linked calls and
   callback inputs keep their declared calling convention.
   A generic body may call an admitted handle with a rigid result type. To bind a
   new adapter its signature must establish custody for every allowed substitution.
   A `packed` parameter excludes callables under MEM-12.
5. Argument evaluation, frame refusal, byte admission, payer handover, step debits and
   refunds, cause order and isolate results match a linked call under the same build
   and bounds (MEM-19/30, FAIL-16/17). Dispatch bookkeeping contributes no language
   step or byte charge. A run stop follows PACK-13. A hardware code fault follows
   PACK-9.6. Neither returns a language failure status to an isolate.

## PACK-16: Held values across replacement

`code.hold(take value)` moves one closed, owned-lifetime value into an opaque `Held`.
Its logical contents are `(type_closure_hash, payload)`. It is local to its pool and
target ABI. The checker rejects a scoped value, a region-backed value or an embedded
uncounted reference into unloadable code or data. Erasure cannot add `send`, sharing,
copy rights or authority. Unqualified Held is task-local. Its transferable form,
`Held[send]`, requires a statically proved `T: send` when constructed.
The representation preserves the payload's alignment, live fields and original payer.

**The 32 bytes.** Let `cT` be the *full* [PROG-10](programs.md#prog-10-code-addresses) type
closure hash. For a type row this is the repository's framed SHA-256
`H("hirsel.core-closure.v3", c)` with one part, the frozen closure wire encoding.
Start at the closed root (row zero), number rows on first visit through fields, held
parts, hook type arguments and hook signatures, and encode their shapes and hooks with
these local references. Reuse a visited index on recursion. For a scalar or unit
use the PROG-10 scalar/unit constant rule: the same domain and one part, its
canonical name in UTF-8.

The Held hash is `H("hirsel.held-type.v1", S(T), cT, graph)` with three framed parts.
`S` is the UTF-8 PROG-9 type spelling (aliases expanded, nominal package major
included). The last part retains source distinctions erased by lowering, for example
the parameter type of a callback nested in a record. Starting at T, visit its closed
type arguments, callable parameters and result, and declared variant payloads or
record fields (including private ones) in their written order, recursively, expanding
each distinct S only once. Within a callable, binders and anchors have PROG-9's
positional spelling. Emit a SEM-10 `u32` node count, then nodes sorted bytewise by S.
A node starts with its SEM-10 length-prefixed S text. Next comes a byte and, when
present, a digest: `1` and the 32-byte full PROG-10 closure of this node's own
compiled type row (the scalar/unit constant rule above applies), or `0` for a
node without a standalone row, such as a borrow wrapper or bare callable.
This binds the native shape of a callback's parameter even when the enclosing row
stores only a function pointer. Four lists follow in the visit order above (one result or none). Each list is a `u32` count and the children's S texts.
Native row bytes already bind field names, offsets determined by the ABI, tags and
hook identities. Using names for graph edges makes recursive backreferences finite
and independent of discovery order. No image address, load sequence or backend enters the hash.
[SEM-10](semantics.md#sem-10-codecs) supplies the storage fingerprint when a program
chooses to encode its state. Wire compatibility alone cannot authorize a native move:
a `via` type can store the same bytes under different native layouts.

**Ownership.** A plain self-contained payload needs no image pin and can be copied
when its type is known. Erased owners move. A payload with drop glue retains one
strong originating `Code` owner together with the cleanup entry. An embedded owner
retains its own dependencies. A payload with a literal reference retains its R/NX
backing. Plain self-contained data contributes zero executable owners after retirement.
For glue, physical unload waits for the last owner. Destruction invokes the original
glue under the normal cleanup and funding rules, even after replacement. The pin
survives failure, derived-field cleanup and any resumable finalizer through completion.

`code.take_as[T](take h)` checks the requested closed type witness, all 32 hash bytes
and the pool ABI before touching the payload. On success it moves out the value once
and transfers any backing obligations through the typed value's lifetime. Rebinding to
an equal type never silently substitutes the new generation's finalizer. On disagreement
it returns `Error((TypeMismatch, h))`, with the original value, payer and pins intact.
No payload read, transmute, drop, partial consumption, codec invocation or slot update
occurs on that path. Programs that choose a conversion use their own codec while the old
type is still available.

## PACK-17: Runner installed image and Place instance

An `InstalledImage` belongs to one admitted native realization. The installer resolves
the export entry points, identity/revision bytes, typed call and wire adapters, schema
descriptors, route keys, binding and argument-check tables, and registration order once.
Store schema *descriptions* belong here. Opening a particular store, migration, handle
selection and writer fencing belong to its Place. Validate duplicate keys, bounds and
bindings before publishing the complete immutable table. Use image-relative entry
indices inside it and one external image owner, so entries cannot keep their own image
alive in a cycle. The worker borrows the table and entry under the same generation pin.

Each checked Registry slot has a BoundRow for its PACK-15 body. The writer task
owns the Emitting and Participating closures and their recovery state. Those
closures contribute no additional PACK-15 rows to the recipe.

A registration builder may exist during installation. No serving task replays the
registration function or keeps its own map of owning adapter closures. The installer
separates a capture into immutable checked image input or a typed instance argument.
Only release-determined immutable data can enter a shared row. The image owns the
compiled adapter indices, codec recipes, canonical schemas and route keys. A Place
borrows its canonical registration order or records its own order as indices into
that image. When an execution computes a binding value such as a query slot name,
its bound instance owns the typed schema and key data that depend on that value.
Grant mint, store or caller handles, budgets and mutable environments come from the
bound instance or current invocation. An explicit per-launch registration
budget still receives its existing admission/refusal outcome even on an intern hit.
The activation task runs the registration function once under that budget. A capacity refusal returns `Full` with zero rows, including when the hosting task cannot fund registration. An entry
retains the bounds and bindings selected there for every serving task. A read of
`runtime.root_limit()` in the entry body observes the task executing that call.
Compute, granted, transact, query and fenced-attempt entries retain their registration
order, identities, schemas, authority checks, store replay and bounds. Local typed
calls use PACK-15 directly. A wire or journal boundary still runs its declared codec.

For a packed Place, assembly selects the registration, the checked serving factory
and the private class Install and root Prepare entries. The factory runs the package's
Store open and constructs its router and handlers under the Place's own grants.
The pack host admits the factory as a root Unit under the installed Execution.
Its checked image and grants remain pinned through the last helper Unit's retirement.
Only then may the host release the registration and report Ended.
The activation reports whether its Registry owns writers, HTTP bindings, keyed
or retired entries, or lifecycle and scheduling hooks. Those owners stay on the
installed Execution even when every checked adapter capture is plain.
The factory publishes its route table to the Front. The Front owns the group
listener and uses the table to choose a Place. The Place matches routes and runs
handlers. A kernel client publishes its socket peer. An in-process Wire dial
publishes the distinct `Local` peer and its route on the same session stream.
The Front owns the dial and its bounded connections through close. A socket
upgrade hands the Front the original plain client read half and any bytes it read past the HTTP head. Standalone TCP and in-process dial intake use the same host and Place endpoints. Each Open carries the session ID, peer, method, target, matched route key and accept time. HTTP bodies and upgraded data share the session's credit and framing.
The toolchain Runner's private `front_session()` takes the connected
stream to that Place's Front once. Its PACK-7 import class is Provider. It has
no operands and returns an empty option when the stream is absent or already taken. The factory receives
no listener grant. The packed factory takes its bindings from the startup record
once. The handle names the activated checkout and exposes its checked registration,
HTTP bindings, hooks and captures to Runner. The checkout pins those bindings
through the factory's use. Registration runs once at installation. A Place whose
factory takes its registration through `installed_bindings` registers once more when
it wakes from dormancy, in its serving Execution and under the allowance and limit of
its installation. The wake refuses rows that differ from the installed ones. Only the
serving endpoint may enter the factory. A request for
a published function cannot select any of these roots. PACK-7 admits their combined imports
before activation. On entry the packed endpoint pins the installed checkout. The
factory runs on that Place’s Execution and the pin covers its return or contained
stop. The endpoint retires its registration before reporting its end. A
process-hosted Place enters through its named factory: the native entry runs the
activation once under the launch's Place allowance, installs the registration on
the root Execution and enters the factory, and the runtime holds the table until
the factory returns. A refused registration stops the process before the factory.
A launch that no host serves through a Front enters the Serve root.

The installer stages registration under the candidate's allowance before it publishes
a checkout. A replacement stages in the resident head's Execution and retains its
typed captures there. While registration runs, workers can still call the current
checkout. Publication compares the slot version with the staged predecessor. A
stale candidate releases its captures and leaves the current checkout callable.

A registration whose admitted factory closure reaches `installed_bindings` keeps its
own Registry live in its Execution from its wake. Its generation reclaims the Registry
after its last Unit retires. While dormant it holds no Registry and takes the same
frozen form as every other dormant Place, and it counts toward G8c. When a host call first
needs a guest-owned capture or slot declaration, it wakes the table. The serving factory
takes that same table if a host call woke it first. Each serving generation holds one lease
in its Execution. An Execution holds the current lease and at most one
other, either a staged candidate or a draining predecessor, and refuses a second
stage. The resident Runner takes a staged candidate's typed owners once, through
`installed_bindings`, and only when the candidate's handoff type equals the current
one. No call dispatches to the candidate before publication. The host publishes
after the Store acknowledges the durable activation: the checkout and Runner dispatch
switch together, and the predecessor keeps dispatching until Runner retires it. A
candidate that Runner never took cannot publish. Dropping a stage, or a refused
publication, removes the candidate and leaves the current generation unchanged.

The host asks the resident Runner for the switch with two frames. `HostStage` names
the candidate's release image (revision, digest, target), the Store identity, the
activation to install, the predecessor binding and the longest write pause in
milliseconds. Runner takes the staged candidate, checks it against those words and
hands it to the head. The head fences new writes, installs at its own write
boundary and answers once: `PlaceStaged(v, describe)` after the Store acknowledged,
with `describe` the candidate's encoded `Describe`, its tables included, as describe
mode reports it, `PlaceInstallRefused(cause)` for a typed refusal, `PlaceRefused("StageBusy")` while
another candidate is staged, `PlaceRefused("StageExpired")` when the pause ran out
before the write boundary, or `PlaceUncertain` when the commit's outcome is unknown.
A refusal leaves the current generation serving and writing. A host that staged
nothing gets `PlaceInstallRefused(InstallPlace)`.

After `PlaceStaged` the head keeps the fence and keeps dispatching to the
predecessor until the host sends `HostPublished`. The host sends it after it
published the checkout and routes. Only then does the head move its Registry, the
publisher and the session pool to the candidate and resume writes. Runner replies
`PlacePublished` once the session task has taken the new allocator and site lookup.
Dev uses that reply to report activation. A host that is
lost between the answer and `HostPublished` ends the head; the next open reads the
durable activation. `HostPublished` with no installed candidate is ignored.

Dev syncs the candidate artifact and records pending intent before sending
`HostStage`. With a durable `PlaceStaged` reply it records the acknowledged
activation before requesting publication. If the reply is lost or the Store
reports uncertainty, dev retains both artifacts and probes NEW before OLD by
opening the selected Store. Recovery remains pending until an opening reply
proves the Store and its activation.

A hosted head reports its opened release the same way: its `PlaceOpened` carries the
encoded `Describe` of the release it opened, tables included, so a host reads each
generation's description from the Runner's own replies without a describe child. A
Place that no host serves reports an empty `describe`.

Runner retires the predecessor once nothing can call it. The head and the publisher
have moved to the candidate, and every session bound to the predecessor has been
rebound or has ended. A quiet session whose Wants the candidate answers exactly as at
Hello is rebound to the candidate and lets go of the predecessor's allocation; any
other session finishes its granted jobs and sends their replies, then closes with
1012, and its client says Hello again to the candidate (RUNNER-SPEC §6 "Resident
switch"). A granted job that outlives its deadline ends by that deadline. A site mount can take its asset
lookup from the active registration. The serving factory owns the directory grant,
and each admitted static exchange keeps the lookup it started with until its task
ends. The session task then calls
`release_bindings` with the predecessor's handle. The Execution stops listing the
draining generation and marks its lease retired, and the host drops that lease and
frees the predecessor's table and image at its next order. Until then the head holds
two generations, and a further stage is refused `Draining(handle)`. So a resident
Place switches any number of times and holds at most two generations.
The running factory holds its image in its own installed slot until its last Unit
ends. Its registration table can retire during a switch while its code stays
installed.

A Program that starts a Place in its own Execution adopts that Place's registered
table. `adopt_bindings` reads the rows through the table's own fact adapter and
returns a handle. A Runner call that names the handle reaches that table's row by
ordinal, under the same operation and Query declaration checks as a row of an
installed generation. The handle differs from every lease and from every handle the
Execution issued before, so a call that names a released handle refuses `NoEntry`.
A refused registration is not adopted. The Program holds the table until it has
joined every task that can name the handle and has called `release_bindings`. An
Execution forgets the handles still held when it ends. It may hold many adopted
tables at once. Their directory is allocated at the first adoption and adds nothing
to the frozen instance or to a dormant Place. A Runner call finds its lease or its
adopted table without taking a lock.

The launcher keeps a stop handle for each installed Place. For a dormant Place
that handle names the dormant successor.
Taking the handle or checking for a stop leaves the Place dormant. A Kill before
its first call reaches the same execution that a concurrent first call would
enter. A sibling checkout has its own stop domain.

The launcher supplies the admitted release recipe
([launch](launch.md#release-recipe-and-host-assembly)). Publication derives the closed registration, schema and named factory from Serve.
The private activation has the registration’s closed instance identity with
`$pack_place_bind` appended to its definition name. Assembly reads the checked
bodies from the recipe’s Serve closure. The schema takes `mut store.Declare` and returns
`Result[H, store.Error]` for the registration's handle type `H`. Before activation,
the pack host compares the registration descriptor and the schema fingerprint in
the image with the recipe's bindings. A mismatch refuses the installation and
preserves the current checkout.

The private activation span is named `hirsel_pack_place_bind`. Its directory
ends the literal band with consecutive candidate records, then a table record,
then the candidates' little-endian `u32` count. The records have no padding or
data fixups. The directory orders rows by the closed adapter's instance digest.
Each record contains three 32-byte digests in order: the adapter instance, its
PACK-15 signature and the closed type of its capture. Little-endian `u32` words
give the operation tag, adapter text offset, capture size, alignment and flags.
Bit 0 records `waits`. Bit 1 permits a bitwise copy of the closed capture.
All other bits are zero. Text offsets name function starts in this image.

Compute (0), granted (1), query (3) and fenced attempt (4) each own one adapter.
A Transact registration owns the local (2), serve (5), resume (6), trigger (7)
and attempt (8) adapters. At installation each member must resolve to its own
operation and the same closed capture type as the local member. The private
Runner call for that operation fixes both the operand and the result type.
The Transact attempt takes the caller for the registered transaction. A
registered fenced attempt takes its own checked attempt body.

When the admitted factory reaches the installed-bindings getter, its table record
begins with the 32-byte closed result type hash and the little-endian `u32`
descriptor offset of the checked transfer function. The serving table then carries
the 32-byte schema fingerprint. It is the
`hirsel.pack-place-schema.v1` hash of the schema identity and its 32-byte
revision, in that order. Six little-endian `u32` words follow: the text offsets
of `fact`, `key` and `release`, the table size and alignment, and a schema tag.
The tag is 1 for a serving table. A registration-only table omits the
fingerprint and has tag 0. The activation writes one table of that layout into storage its caller
supplies. The host holds that storage and reads it only through those functions,
which are PACK-15 adapters taking the table as their first argument.
`fact(table, row, field)` returns a `u64`: field 0 is the refusal code and field 1
the row count, both for any `row`. For a row, field 2 is its kind, 3 the address of
its adapter's local callable descriptor, 4 the address of its capture, 5 its byte
bound, 6 its step bound and 7 its key's length. Field 8 lends the registered
slot declarations for a query and returns zero for other kinds. For any row,
field 9 returns 1 if the Registry owns writers, HTTP bindings, keyed or retired
entries, or lifecycle or scheduling hooks. Otherwise it returns zero. The
installer keeps the Registry on its Execution while such owners exist.
Fields 10 through
13 of a Transact row supply its serve, resume, trigger and attempt descriptors
in that order. Any other field or row is a
language failure. `key(table, row, at)` returns up to eight key bytes from `at`,
little-endian. `release(table)` takes the table and runs every capture's cleanup.
Refusal codes are none (0), `Full` (1), `AlreadyRegistered` (2), `Bounds` and `EventLimit` (3),
`RoomBounds` (4) and `InvalidBinding` (5). A refused table has no
rows and is released like any other. A refusal, a language failure of the
activation and a stopped execution stay distinct outcomes.

A successful activation produces rows in insertion order. Each row names its
candidate by the address of that adapter's local callable descriptor (PACK-14),
which the reader resolves to the directory row of the same instance digest. A
descriptor the directory does not list, or one of another kind, refuses the table.
The row owns the entry key, byte and step bounds, and an aligned value of the
candidate's closed capture type, whose address stays fixed while the table lives. Compute and granted capture
the selected function and codecs. Transact and fenced attempt capture the actual run
function, its typed environment and codecs. A query captures the selected function,
codecs and handle projection. When registration succeeds, the table takes the
query's slot declarations and typed selectors from the builder. A query call
borrows those declarations under the same generation pin as the capture. Store
handles and grants enter at invocation.

A transaction or fenced body borrows the Store attempt's draft exclusively.
The draft holds its row state and call information. The Store lends index
operations as a separate read-only input to the adapter. The mutable operand
has no reference to the registry, its entries or its operations. The Store
that owns the registry checks declarations and maintains indexes synchronously
under the attempt's bounds. A normal return, including a typed error, gives
the row state back to Store. A language failure unwinds the attempt. The Store
driver retains its read log and attempt cells through that unwind.

The activation transfers ownership of each live capture. Native field placement,
variant tags and element strides follow the closed type's target layout. The
installation holds its image through invocation and capture cleanup. Its own image backs a same-image
callback, including a callback selected at run time inside a Runner environment.
A callback from another unloadable image must arrive with its original owner.
The activator transfers the table and its owners before releasing the registration
pin. A cold handoff installation releases the activation table before publication.
When every capture is plain, no row borrows slot declarations, and field 9 reports zero,
the installer copies each capture in its native layout to aligned Place-owned storage
and releases the table even for a Place without handoff.
The installation pins the image for the descriptor words in those values. The Place
binds its serving execution to the same pool and map key on first use. When a call
needs the guest table, the Place registers again in that execution under the installed
allowance. It checks the rows against the installed routes before lending captures or
declarations. Later calls borrow the same table until retirement. On refusal the
activation destroys the staged values under their original cleanup recipes and then
releases their pins.

The installed image is the serving realization of a release recipe: it is emitted from the
`Serve` export's closure only and holds no `Replay` factory, no object reached only from
one, no per-Place replay state and no replay directory commitment
([launch](launch.md#release-recipe-and-host-assembly), "Serving image"). The planned offline
command `hirsel replay --candidate`<!-- doc-ref: planned --> materializes a package's
`Replay` export separately, on demand.
Publication, transfer and retention carry the objects reached only from `Replay` exports
and the export directory; nothing of replay is paid by a serving image or a dormant Place.

Each dormant synchronous Place holds its checkout/identity, selected image slot and
version, and the references needed to bind its own execution, limits and grants. It
owns no resident registry copy, worker context, fiber stack or private dispatch maps.
Binding checks the checkout and selects the slot once for the invocation. Activation
publishes one coherent installation. If the binding execution ends before publication,
the host reports its end reason and preserves the prior checkout. A fresh call on an
ended Place reports that reason before entering the guest. In-flight calls, Units and Held owners complete
under their original generation. The packed entry selects the installation row by
kind and key and calls its private PACK-15 adapter with the row's capture. Retirement
releases the installation's captures after the last invocation on that checkout. H1–H4 and L1–L7 qualify the loaded runner, including
grant disposal, metered bulk operations, stack refusal, capped compilation, lifetime,
cause stability, stop isolation, accounting and replay.

G8c counts the resident delta for 50,000 dormant sync/dispatch Places above the same
warmed pool with the shared image installed, once for an image without a handoff and
once for an image with one. Count slot arrays, indexes, instance-owned
allocations, execution/grant backing, allocator slack and committed worker growth.
Exclude only the shared image paid once. The target is at most 512 B per Place and
25 MiB total on both 4 KiB Linux and 16 KiB Apple Silicon. The 64-byte hot slot in the
design is part of that total. G8a/b cover parked Units separately.

### Packed root Prepare

The one-shot Prepare runs the candidate's Serve setup with the attempt directory and
the private lifecycle stream. The Execution owns an immutable buffer containing the
explicit `n_place` as a little-endian u64 followed by five u32-length-prefixed fields:
the 32-byte factory revision, 32-byte assembly digest, UTF-8 target, 16-byte attempt,
and fate bytes. The checked Runner startup consumes the entire buffer. The role selects
Prepare mode. Runner uses the existing export migration, bounded TRIGGERS report and
conditional PREPARED write.

### Cold class Install

When a cold class child has a Store and its approved template changes, the
launcher runs a one-shot helper of its own pack-host binary. The helper loads
the selected assembly's `.hirsel-mod` and enters its private class Install
root. The next serving wake enters the factory in those same bytes. Genesis
and a resident head's staged switch have their own launch paths.

The compiler derives the Install root from the recipe's original `Serve`
member with the launch mode fixed to class Install. It preserves the package
code that leads to the Store setup, including early exits, captured values,
the original `configure` callback or hosted setup, registration and schema.
The serving factory cannot run in this mode. A package that requires it to
configure the Store refuses the install. Only the toolchain Runner can read
the typed Install fields and return its bounded Install reply through the
Execution. The combined module must pass the serving installer's PACK-7 mask,
including on an intern hit. The helper supplies no general `launch` import.

Before granting access to the Store, the launcher resolves the approved
assembly and checks its local admission for the recipe, target, toolchain and
policy. The installer verifies the module bytes against the digest in that
record and verifies the private role and its checked Serve member against the
recipe, along with the factory, registration and schema. An Install-only
source edit contributes to the module build key. Install, Describe, Preview
and serving all see the module digest, target, approved `n_place` and the
**serving factory revision**. The private root's revision identifies code for
admission only. Runner derives the ordinary release record and checks its
binding against the approved candidate before committing. An assembly name,
a digest supplied by the child or an early
successful exit cannot attest to an installed activation.

The launcher holds the group's Store slot and binds the approved directory to
that child's existing Store in a fresh Execution. Its Install record carries
the StoreId, group claim, predecessor activation and binding, and approved
candidate binding. `Args` has no serving
arguments. A declared `places.Seed` designates this child's seed and key.
Clock, Random and Tasks are available only as admitted for the class. All
other application grant slots are inert. In particular there is no Front,
listener, network, parent directory, secret or authority over another Place.
The recipe root limit, Place registration allowance, Store reservation and
helper resource limits apply through completion. The launcher releases the
slot after the helper's Units and grants retire and it reaps the helper.

The catalog persists the pending class install and retains OLD and NEW before
launch. Runner opens the Store under its writer lock and checks the StoreId,
claim and selected predecessor. From that predecessor it opens the candidate
schema and commits the bound activation and release record in one Store
transaction. The normal migration and held-run refusals apply. After the
durability barrier and close, Runner returns `PlaceInstalled(v, false)`.
The catalog accepts a typed reply only for the pending child incarnation,
generation and candidate. It publishes the new assembly, binding and actual
activation version in one catalog transaction. Until then the Front route
stays unavailable. The serving wake opens that activation under its usual
Store acceptance and routing checks.

A crash during configure, commit or close, or loss of the reply, leaves the
catalog intent pending. Recovery takes the Store slot and checks the recovered
Store under lock. If OLD is still current, the same approved operation can
run again. If OLD's immediate activation successor is current and matches
NEW's binding and module digest, recovery acknowledges its stored version
without committing another activation. Versions can advance between
activations. A different Store or predecessor, or a different successor,
cannot publish NEW. An inconclusive read leaves the choice pending. A
definite install refusal preserves the old selection and the cold route stays
unavailable. The once-only guarantee covers the activation commit.

Describe and Preview evaluate the admitted Serve entry with inert grants in
their bounded admission child. They use the Packed launch identity above and
return their ordinary typed answers. Neither mode enters the native Install
root, opens the child's Store or acquires its writer lock.

## PACK-18: Parked Unit density

A parked Unit is one whose every task waits on something another Unit or the host
settles. G8a and G8b count the cost of 50,000 of them above a pool that holds none.
The witness is exact: the fixture spawns 50,000 helper Units, and each one hands the
root the client of its own inbox and then receives on that inbox. The root holds
50,000 clients before the sample, so every helper has a wake path. The sample reads
the process's mappings once it is quiet, when each helper waits on an empty inbox. The
root then sends every helper a number of its own, joins it and compares the answer.
A run in which any helper fails to spawn, to register or to answer with its own
payload fails the gate. A smaller count is never reported in place of 50,000.

A parked helper Unit holds no stack. Its run lives in heap records, and a worker
runs one turn of it on a guarded stack from the pool's stock. A turn ends when the
root task ends or when the run has nothing to run and every task has given its stack
back; the Unit then returns the turn's stack to the stock before it is marked parked,
and a wake starts its next turn on whichever stock stack the waking worker takes. A
Unit keeps its turn's stack across a wait only while one of its tasks still holds a
stack of its own, while it waits inside a host call, or when it is a root Unit. The
plan charges a Unit its record and its run's heap state, and no stack. The record is
at most 256 bytes, which the runtime asserts when it is compiled.

A pool wake identifies a directory slot and its generation. A port publication or host
completion can queue only that occupant. The worker claims the wake and checks the
generation in the same atomic transition. Retirement excludes a slot from reuse
when it reaches its last generation.

Within a Unit, the dispatcher identifies each task by its slot and generation.
A queued wake can resolve only the task that registered it. A timer captured
before a rearm or cancellation can claim only its original registration.
A refund sent by a later occupant of a pooled Unit slot still goes to the
original funding domain.

A pooled helper borrows its allocator's size-class lists for one turn. Each Place keeps
up to one unused heap per worker. A parked helper retains its live slots at their
original addresses. Each slot records its payer, and a worker that resumes the
helper with another heap returns the slot to its original heap. A stackful wait
keeps custody until the turn ends.

The parked record retains the Unit's wake destination, represented task frames,
wait links, live values, code pins and cleanup obligations. While a frozen borrow
is live, the frame or homes block containing its inline target stays at the same
address, including across park and mount. A retained owner keeps each counted
node, box or backing allocation on the path to a borrowed target at the same
address through the last use. A borrow into list backing excludes growth or
replacement of that backing for its extent. A borrow into an image constant is
kept by the code pin of the activation that read it, so the constant stays
mapped at that address until that activation ends, whichever generation the
slot serves by then.

The task context owns
the payer, limits and cause state. The Unit owns its handles, port, arrivals and
connection registrations. The Place owns the run configuration and shared grants.
A wake preserves the scheduler's ready order, deadlines and recording position.
Workers reuse empty buffers when they dispatch ready tokens. Pending tokens
and their task registrations belong to the run. The first turn copies the helper's
arguments into root storage and releases the launch record. The Unit allocates
tables for surviving charges and finalizer results when it first needs them.

A spawn reserves the task charge from the spawner's current payer. Each helper
keeps a separate spendable balance for its root limit. Each charge identifies its
original limit record. A refund follows that record through hand-over. A refund
from another Unit becomes spendable when the owning Unit takes it.
The parent receives the unused reservation at join or cleanup and holds the
survivors until their last release (CONC-15, MEM-20). The helper's cancellation,
fault and poison state belong to that helper.

`task.widen` and `task.give_back` (MEM-19) move room inside one Unit's funding
table. A widened child's record takes the new capacity at once and the room as a
refund in its mailbox, spendable at its next event; bytes given back reach the
funder's record the same way. A `spawn_unit` child's root is its own Domain, which
no record of the holder's table funded, so widening it is refused with nothing
available. A Unit's root limit grows only through its host: the pack host calls the
kernel's `widen_unit_root` from inside one of the Unit's operations with the class
line's `memory_bytes` as the ceiling, and the kernel refuses growth past it. The figure
reaches the pack host on the child's start (`Launch.memory`), and the Unit asks through
its seat's `workspace_widen` and `workspace_release` rights. Each answers 0 when no
host funds the Unit's root, 1 when done, and otherwise 2 plus the bytes still
available. That
call is where a Place's live root limit is held to `memory_bytes`, as publish holds
the recipe's root limit ([Published classes](launch.md#published-classes)). `give_back_unit_root`
returns unused root room to the pack host's pool.

The pool is [`host.places.workspace.bytes`](../launch-settings.md#host-places-workspace-bytes),
shared by every Place one pack host serves, and is the only room a widen takes. Its last
[`host.places.workspace.reserve`](../launch-settings.md#host-places-workspace-reserve) bytes
serve only the closes of Places the pack host is stopping; any other widen that would reach
into the reserve is refused with nothing changed, and the Unit sees
`Full(Workspace(c))`. A streamed Place's head is lent its phase need from the pool before
its open starts, so a pool that cannot cover it refuses the open before recovery begins.
Any phase need above `host.places.workspace.bytes - host.places.workspace.reserve` is
refused `Full(Workspace(c))` by the pack host before the open starts and is never
admitted even from the reserve.
A Place may hold lent bytes for at most
[`host.places.workspace.hold_ms`](../launch-settings.md#host-places-workspace-hold-ms). A
Place still holding them after that is stopped, as a drain when it has one; its close may
then draw on the reserve. A Place still holding bytes `hold_ms` after its stop began is
killed. Either way it returns by a claim, and every byte it held goes back to the pool when
its seat ends. A dedicated Place has no pool: its seat answers every widen up to its
class line's `memory_bytes`.

The spawner's payer supplies storage pages for helper funding Domains. Each
helper owns one Domain. Its root balance, pending flag, refund mailbox and root
task inbox keep stable addresses when its worker changes. A nested limit or
another recipient task adds routing storage to that Domain. Charges and zero
pins keep their original slot and its page alive through the owner's last take
or retirement. The pool can reuse a slot after its last refund and can release
a page when every slot on it is vacant.

In a Place, clients of one endpoint share its connection state. Each inbox made by
`conn.new` has a distinct channel identity, room, capacity, waiting sends and
seal state. Delivery looks up the channel in the receiving Unit's registrations
and wakes its original waiter. Only the owning Unit can receive or seal. A
client grants send authority on that channel alone. A channel's storage stays
pinned while a queued arrival refers to it, including during inbox cleanup.

The stock holds one spare stack per worker and the stacks the pool's retention
allowance keeps. A stack's guard page is installed when the stack is mapped and
never again, so a turn that starts on a stock stack makes no mapping call. The plan
also derives a budget of Units that may be off the CPU on a stack at once: at most
4,096, at most a quarter of the host's memory and address envelope, and at least one
per root. A Unit is counted from its first wait or requeue on its turn's stack until
that stack returns to the stock. A Unit whose first such wait would exceed the
budget is refused: its own execution stops with `StackfulUnits`. A direct guest
wait observes the execution end before retrying its condition. No other execution
stops, and Units that wait without a stack are not counted and still wake. A build
without returnable waits (the debug engine) holds a stack for every waiting helper
and so meets this bound at 4,096 waiting helpers.

G8a parks helpers that hold no state of their own. G8b parks helpers that each keep
1 KiB of live bytes across the receive and read them after the wake. Both report the
empty pool's resident bytes and mappings apart from the growth the 50,000 Units add.
The mapping count is the growth alone. Pinned reactor ring pages belong to the pool's
fixed cost and are named with it.

G4 times one wake: from the sender's commit of the item to the first instruction the
woken Unit runs. A wake on a warm pool makes no mapping call.
[measure-wake.py](../../crates/hirsel-core-rt/measure-wake.py) times it with Intel PT.

## Gates

The [slot activation law](../../crates/hirsel-code/src/tests.rs) checks
`activate_swaps_at_the_expected_version_within_the_retired_budget`.

| gate | target |
|---|---|
| G1a | compiled uncontained loaded call versus matched static direct call: at most 5 extra instructions and 2 ns |
| G1c | bound-slot dispatch to first instruction at most 100 ns p50; `activate` at most 10 µs p99 with 16 workers dispatching; no shared-line write per call |
| G3 | load of a cached 8 KiB module with 200 fixups at most 50 µs p50 and 250 µs p99; compile and load of an unseen 300-line release through Cranelift at most 30 ms p50 |
| G4 | wake of a parked Unit to its first instruction at most 1 µs p50 and 3 µs p99, with no mapping call (PACK-18) |
| G8a | 50,000 parked Units holding no state: at most 64 MiB and 256 mappings of growth, code in at most 4 mappings (PACK-18) |
| G8b | 50,000 parked Units each holding 1 KiB live: at most 100 MiB and 256 mappings of growth (PACK-18) |
| G8c | 50,000 dormant sync/dispatch Places, at most 512 B/Place and 25 MiB all-in above the shared image (PACK-17) |
| G10 | hostile compiles: no pack host exit |
| G11 | hostile runtime: no pack host exit other than the PACK-9 fault stop; dead cohorts fault |
| G12 | a million load and unload rounds return resident memory to within 2% |

The freestanding compute product binds its SEM-10 value schemas, storage
fingerprints, code revisions, state type and entry roles in the `hirsel.compute.v2` custom section.
The artifact digest and the descriptor digest bind the generated SDK to its
module ([compute bindings](sdk.md#freestanding-compute-bindings)).
The installed compiler compiles the reached bodies and runtime bitcode with
LLVM's Oz preset, whole-program LTO, internalization and section garbage
collection. The module contains the compute ABI exports and its descriptor.
Debug, name and producers sections are omitted.

The product key covers the canonical roots, reached code and codec revisions,
target layout, feature policy, code generation preset, memory profile, state
type, compute ABI and content identities of the installed kit. A cached module passes the
same import, export and feature checks and carries the checked descriptor.
