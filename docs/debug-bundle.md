# Debug bundle

A debug bundle is one file that holds what a debugger needs to read a build of one entry:
the CoreIR the entry's code revision hashes, a debug map from that CoreIR to source, and the
source text. `hirsel build` writes it beside the executable, and `hirsel debug bundle`
writes it alone.

Version note (2026-12-01, tape-debugger-c1-6281): first text. Format word 1.

## Nothing reaches serving

The bundle is a file beside the executable. It is not part of it.

- **Code revision.** The debug rows of a body are not in its normal encoding
  ([PROG-10](spec/programs.md)), so they are no input of a code address or of a code
  revision ([PROG-9](spec/programs.md)). Two programs that differ only in the name of a
  local have different debug maps and one revision.
- **Image.** The debug rows are removed from a module before it is assembled, with its
  other source anchors. They are not in the source annex, and no object, executable, Place
  module or recipe holds them. A module's
  serialization, equality and hashing leave them out, so no object key, cache key or symbol
  name made from a module's hash reads them. Two programs that differ only in the name of a local
  assemble the same module into their objects, under the same module hash.
- **Source identity.** The executables of those two programs are not byte-equal, and
  never were: every executable names its source text. The digest of each source file is
  in `.rodata.hirsel_sites` and the digest of the build's source positions is in
  `.note.hirsel.source`, and an object's key takes the bytes of its item's source, which
  names the object's `__hirsel_debug_` symbol in a development build. These are the only
  bytes that differ.
- **Build.** No build step reads a bundle. A build that cannot write its bundle stops as it
  does when it cannot write its executable.
- **Runtime.** No runtime reads a bundle, and the runtime archive has no code for one.

The revision law harness holds the first two as a law
(`debug_map_reaches_no_revision_or_object`).

## Where it is written

`hirsel build` of a package given as source, with an executable as its output, writes the
bundle to the output path with `.hirsel-debug` added: `hirsel build -o out/app` writes
`out/app` and `out/app.hirsel-debug` by default. The bundle write is atomic. Pass
`--no-debug-bundle` to request the executable alone. Any existing sibling bundle
keeps its prior contents. In a workspace build the flag applies to each selected
source executable.

These write no bundle: `hirsel build --emit recipe`, `hirsel build --recipe HASH`, a build
whose output kind is a module or a static library, `hirsel run`, `hirsel test`, and the
builds of `hirsel dev`.

`hirsel debug bundle [package-dir] --out FILE [--entry DEFINITION] [--target TRIPLE]`
checks the package as `hirsel check` does and writes the bundle of its entry to `FILE`. It
builds nothing. On success it prints one line, the code revision as 64 hex digits, a space
and `FILE`, and exits 0. A refused package is reported as `hirsel check` reports it and no
file is written.

Both commands write the same CoreIR, debug map and source for the same input. A release
executable's bundle also carries its detached native DWARF: only the link knows which
machine addresses implement those source positions. `hirsel debug bundle` does not link.

## File layout

Integers are little-endian.

| Bytes | Field |
| --- | --- |
| 8 | The ASCII text `HIRSELDB`. |
| 4 | The format word, 1. It names this header and section table. |
| 4 | The number of sections, `n`. |
| `n` rows | The section table. A row is one byte of name length, the name in ASCII, and the section's length in bytes as a 64-bit integer. |
| rest | The sections' bytes in table order, with nothing between them or after the last. |

A section is found by its name. A reader skips a section whose name it does not know, so a
later compiler can add sections under the same format word. A reader refuses a file with
another format word, a name that appears twice, a section that runs past the end of the
file, or bytes after the last section.

| Section | Holds |
| --- | --- |
| `compiler` | The 32-byte identity of the compiler that wrote the bundle. |
| `revision` | The 32-byte code revision of the entry: what `code.revision` and the build report for it. |
| `target` | The target triple the CoreIR and its layouts were produced for, in UTF-8. |
| `entry` | The entry's instance identity. |
| `coreir` | The CoreIR module of everything the entry reaches, and the entry's function in it. |
| `debug-map` | The debug map of that module. |
| `source` | The source files of the module's items, each whole, with its path and digest, and where each item starts in its file. |

The optional `native-dwarf` section holds the release link's detached debug file,
including its image identity. A native profiler reads it without decoding CoreIR.

`compiler`, `revision` and `target` are raw bytes, so any reader can match a bundle to an
executable without reading the rest. The other sections are in the writing compiler's own
encoding. A compiler reads them only from a bundle that names its own identity, and refuses
any other.

### The CoreIR is a complete compile input

The `coreir` section is the module a build of the entry compiles: every body the entry
reaches, including those of `std` and `core`, with their signatures, type layouts, static
data, instances and items, joined into one module as the native link joins them. It is the
CoreIR the code revision hashes, before any rewrite a native engine makes for its own use.
A compiler can build the entry from the bundle without the source packages.

Positions in the bundle are `(FuncId, InstIndex)`: a function of this module and an index
into that function's instruction table. A block's terminator is named by its block.

The bundle holds nothing about a running program: no checkpoint, no image and no recorded
state.

## The debug map

The debug map has one entry per function of the module, in function order. A function
without a body, or one the compiler generated, has no rows.

**Statements.** A statement row is a position and a source range: the position is the
first one, in its block, whose innermost enclosing statement is that range. A position
with no row of its own belongs to the statement of the row before it in its block. The
range is an item and a byte range from the start of that item, which the `source` section
turns into a file, line and column. A closure's body is a function of its own, and its
statements are named in the item that holds the closure.

**Bindings.** A binding row is a parameter or a local of the function:

| Field | Meaning |
| --- | --- |
| `name` | The name as written. |
| `ty` | Its type as source text. |
| `location` | The CoreIR value or address that holds it, in the function's own numbering, or none when no single value or address does. |
| `declared` | The source range that declares it: the name of a local, or the whole parameter. |
| `scope` | The source range in which the name is bound. It starts after the `let` statement that declares it, or after the declaration itself for a parameter or a pattern, and ends with the innermost block, match arm, closure, loop or conditional that holds the declaration. |
| `live` | The instructions at which the name is bound, as half-open `InstIndex` ranges in increasing order. |

Rows are identified by function and declaration anchor, not by spelling. To look up a name
at a stopped source site, select the innermost declaration in scope before inspecting its
location or availability. An inner initializer sees the old binding; after a nested block,
its outer binding is visible again. A moved or optimized-out inner value is unavailable,
not a request for an outer value. A hidden owner's storage can still be live and its row
remains inspectable by declaration.

A `let mut` local that the compiler keeps in values across blocks has no single location,
and its row says none.

## Where the rows come from

The compiler records a body's statement ranges and binding rows when it lowers the body,
and stores them in the checked definition's record after its module. The two passes that
renumber a body's values and addresses renumber the binding locations with them, and the
join that makes one module of the reached units renames the rows' items. The debug map is
derived from those rows and the instruction anchors when a bundle is made.
