# Core syntax

Create one `Symbols` table for the compilation package and its dependency sources, then
call `parse(text, mode, &mut symbols)` or `parse_bytes(bytes, mode, &mut symbols)`.
`Source` requires function bodies; `Signatures` permits bodiless declarations. Lexing
interns identifiers once into this table. Grammar terminals have prefilled symbol IDs;
parsing dispatches on integers. Symbols from unrelated tables must not be mixed.

A `SyntaxFile` owns one source string and one arena of tokens, nodes and child edges.
`items` contains ranges into those arrays; `item(n)` and `items()` yield Copy borrowed
`Item` views. Token and node IDs address the file. Node byte spans remain relative to
the containing item, while token byte spans and token/child indices address the file.
`Item::token_span` converts a token's span to an item-relative anchor. `SyntaxFile::text`
reconstructs the original bytes from token spans and source gaps, including invalid and recovered source. Whitespace has no token rows; comments stay indexed. Lexical tags are one byte and fixed terminals share their symbol numbers.
A compiler `ResourceRefusal` is separate from language diagnostics; incomplete syntax
must not be published as a successful parse.

`PARSER_NESTING_LIMIT` is 128 simultaneously active recursive productions, shared by
expressions, compound expressions, types, patterns and blocks. It is an implementation
resource ceiling, not a language limit. `ParserStack { at, limit }` identifies the next
token and the exhausted budget; its Display message includes both. Generic arguments
and callable headers recurse through types; attributes, paths and postfix chains are
iterative. The stack measurements and supported thread stacks are documented under
[core parser nesting](../../docs/building.md#core-parser-nesting).

The scanner, trivia/literal decoding, recovery, precedence climbing and relative source
anchors adapt the old front end. Grammar, nodes and token vocabulary belong to the new
language. Goose, Zig and rustc informed the flat arenas and symbols; the lane's
PRIOR-ART.md records choices and tradeoffs. There are no old semantic dependencies.

`format(&ParseOutput)` formats a successful complete parse, retaining every literal,
comment and semicolon. Blocks, fields, match arms and statements use four-space structural
layout; declarations have one blank line between them. Parenthesized and bracketed
lists with a trailing comma put one entry on each line.
Other lines wrap at a target width of 100 columns, using syntax boundaries
such as list entries and operands. Continuation lines add one indentation
level. Long literals, identifiers and comments can exceed the target.
`format_verified` checks changed output by reparsing in the original mode and
comparing the normalized AST, token spellings and comment ownership. Tests also
check item-relative anchors, recovery and idempotence.

`hirsel-core-syntax FILE` writes canonical text to stdout. Invalid source
prints located rule diagnostics and exits unsuccessfully without formatted output.
Pass `--foreign`, `--signatures`, or `--data` to select the parser. Source is the default.

`format_paths(inputs, FormatAction::{Check, Write})` takes `(PathBuf, ParseMode)`
inputs. A file input is a source; a directory input contributes every `.hirsel` file
below it, recursively, skipping `.git` directories and directory symlinks. It returns
`FormatReport { files, differing, refused }`
in sorted path order. A `FormatRefusal` contains its path, syntax diagnostics and
optional resource refusal. Check never writes. Write prepares every input first and
writes nothing when any source refuses, an equivalence check fails or a read fails. A write-time I/O failure is
returned as an error and may leave earlier files formatted.

The internal binary accepts `--check FILE...` or `--write FILE...` with any one
parse mode. Check prints differing paths and fails on differences or refusals.
Write fails on refusals. The public CLI calls the library directly.

`tools/buck2/fmt.py` checks changed cases in the covered source roots and package
Foreign modules, plus HCFG files. Full mode also checks unchanged tracked cases.
Refusal, gap and resource fixtures retain their original bytes for coordinate checks.

Build `//:hirsel-core-syntax-bin-hirsel-core-syntax` with Buck2 and pass its
executable to `python3 tools/fmt_corpus.py REVISION --formatter FILE --output REPORT.json`.
This audit reads regular `.hirsel` and `.hcfg` blobs from the named commit and uses
the prepared config projections for those same manifest bytes. Use `--printer FILE`
to test a separate candidate binary against the same oracle. The audit records
per-file parser mode, refusals, contract failures and canonical drift. Every admitted
file must preserve the syntax, comments and documentation and produce exact bytes
on the second pass. Generator and original-byte contracts stay with their owners.

Package preparation adapts Go's gofmt file-list reporting and Rust's cargo fmt check
mode. Unlike gofmt's independent writes, a parse refusal here prevents all writes in
one operation. Unlike cargo fmt's external process coordination, the driver uses one
library call.
