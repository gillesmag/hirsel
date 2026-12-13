# Compiler resource limits (internal)

Implementer notes for resource refusals ([PROG-6](../spec/programs.md)) and parser stack budgets.
Release builds' peak memory is bounded as [release compile memory](release-memory.md) states.

## Core parser nesting

`hirsel_core_syntax::PARSER_NESTING_LIMIT` is **128 simultaneously active recursive
productions**. It is an implementation resource ceiling, not a restriction on Hirsel
programs. Exhaustion returns `ResourceRefusal::ParserStack` with that limit and the
file-relative byte span of the token where the next production would start. The CLI
and driver report it as a resource refusal (below), never a source-language refusal or
a successful parse. The formatter does not print an incomplete tree.

## Resource refusals

A resource refusal ([PROG-6](../spec/programs.md)) is the implementation declining a
program that passes one of its limits. It names no rule and is not a meaning of the
program, so the driver keeps it apart from both rule refusals and incomplete (unbuilt)
features: `CheckProduct.resources` and `Reachable.resources`, each a
`ResourceRefusal { primary, message, budget }` with no rule field. Six sources feed it,
each with an exact primary site:

| Source | Limit | Primary site |
| --- | --- | --- |
| parser | `PARSER_NESTING_LIMIT` productions; u32-indexed source bytes | the token where the next production starts; the file start |
| resolver | `RESOLVE_NESTING_LIMIT` (384) expression depth | the expression past the limit |
| checker type size | per declaration's full expansion: `TYPE_NODES` (65,536) nodes, `TYPE_DEPTH` (256) types on its longest path; `LAYOUT_BYTES` (3,932,160, FAIL-17's single-frame ceiling) native bytes of a declared type without parameters | the declaration past the limit; for a type spelled in a body, the body node |
| front layout | the engine's 64-bit native size range | the field whose placement passes it |
| native instance collection | `build.native.instance_limit` / `NativeOptions.instance_limit` (65,536 by default) instances for one entry walk | the definition of the instance past the limit |
| recursive instantiation | `RECURSIVE_INSTANTIATIONS` (12) changes of type arguments along one call path, in any instance walk | the definition whose instance passes it |

`budget` is the measured amount, the limit and its unit, and the setting that chose
the limit when one did. `--json` carries it as the diagnostic's `repair` fact
(`budget_exceeded`, with that setting as `knob`). Only the native instance limit of a
build, run, native test, source tape replay or debug bundle walk is a setting. Every
other limit is fixed, and its `knob` is `null`.

Initializers are the exception to the instance limit. A computed constant's walk
always uses the fixed default (65,536), even when a build reports its failure:
`build.native.instance_limit` does not change it, so that refusal names no setting.
Compute and flow walks are fixed the same way. Reordering or repeating a path's
existing type arguments spends none of its 12 changes, and other call paths have
their own.

An initializer the host stops (memory or evaluator instructions) is refused as a
resource with its location and message, but nothing measured it against a limit: its
refusal has no `budget` and its diagnostic no `repair` fact. Such a reply is never
recorded.

`check --json` and `build --json` carry them in `diagnostics` with kind `resource`.
The command exits **2**, as for an incomplete outcome; a rule refusal exits 1.
"0 gaps" in census reports counts only unbuilt features: the instance limit is not a
gap stop.

Reuse: the parser, resolver, type-size, layout and recursive-instantiation limits are
compiler constants (layout recipes are identical on every supported target), so a
stored product, keyed by compiler identity, is never served across a change to them.
The instance limit belongs to the build: instance collection runs per build from the
stored product and its refusal is never stored with it, so the same stored product is
refused under a small limit and accepted under a large one.

## Parser stack-probe measurements

One shared guard runs before recursive expressions, compound expressions, types,
patterns and blocks. Compound expressions include labels and `else if`; type recursion
includes generic arguments and callable parameter/result types. Several guarded
productions may be active for one pair of source delimiters. Attributes, qualified
paths, lists of declarations/parameters and postfix chains use loops; they have no
recursive nesting charge. The limit applies to mixed constructs through one counter.

On x86-64 with Rust 1.99, stack-address probes across those paths measured at most
9,120 bytes between guarded entries in an unoptimized build, 1,488 in the checked
build and 1,977 in release. The unoptimized main-thread and default Rust-worker
measurements agree. A conservative allowance of 12 KiB per entry gives 1.5 MiB at
128 entries, leaving 512 KiB for caller and leaf frames on the smallest supported
stack, a 2 MiB default Rust worker (also used by unit tests). The measured Linux main
thread has an 8 MiB stack, and the CLI parses on it. No stack size is enlarged
to accommodate parsing. The boundary and 100,000-depth cases cover each recursive
path, and long iterative paths remain accepted. Recheck the stack allowance when
changing parser frames, compiler profiles or supported platforms.
