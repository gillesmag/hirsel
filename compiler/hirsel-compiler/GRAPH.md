# Raw graph text

`graph.parse` reads one function body as canonical raw-graph text, and `graph.print`
writes it. The text holds only raw facts: operations, operands, block parameters, edges
and their arguments, switch defaults, failure continuations and cleanup blocks. It holds
no live sets, frames, checked records, types, anchors or cold marks. Everything else is
computed from it.

## Grammar

The file is UTF-8. Every line ends in LF, the last one included. Spacing is exactly as
shown below: one space between words and around `=` and `->`, one space after each
comma, none inside parentheses or brackets or before `,` and `:`, and none between a
block name and its parameter or argument list. A call's argument list and a switch's arm
list follow one space. Instructions and terminators are indented by exactly
two spaces.

```text
graph v1
values <N>
addr a<i> = <base> <step>*                       one line per address, i = 0, 1, ...
b<i>[(v<p>, ...)]:                               blocks in order, i = 0, 1, ...
  <instruction>*
  <terminator>                                   closes the block

base        = s<k> | v<x> | a<j>                 j < i
step        = field <n> | index v<x> | element v<x> | byte v<x> | deref

instruction = v<r> = const <u64>
            | v<r> = <binop>[ <int>] v<x>, v<y>[ fail b<k>]
            | v<r> = <cmpop>[ <int>] v<x>, v<y>
            | address a<i>[ fail b<k>]
            | v<r> = read a<i>
            | store a<i>, v<x>
            | drop a<i>[ fail b<k>]
            | step[ fail b<k>]
            | [v<r>, ... = ]call <callee> ([<arg>, ...])[ fail b<k>]
binop       = add | sub | mul | div | rem | shl | shr | bitand | bitor | bitxor | min | max
cmpop       = eq | ne | lt | le | gt | ge                result 0 or 1
int         = u64 | u32 | u16 | u8 | i32 | i16 | i8      the operand type; i64 when absent
callee      = f<n> | v<x> | closure.a<i> | rt.<name>     name: [a-z0-9_]+
arg         = v<x> | &a<i>                               by value | by address

terminator  = jump <edge>
            | branch v<c>, <edge>, <edge>                        true edge first
            | switch v<s> [<u64> -> <edge>, ...] else <edge>     default edge last
            | raise <cause>[ cleanup b<k>]
            | return[ v<x>, ...]
            | propagate
            | unreachable
edge        = b<t>[(v<x>, ...)]                                  arguments bind b<t>'s params
cause       = bounds | unwrap[ a<i>] | fail a<i>
            | assert <eq|ne|lt|le|gt|ge> a<t>, a<l>, a<r>
            | capacity v<q>, v<a>
```

Numbers are decimal with no sign and no leading zeros. Ids are at most 4294967294.
`values N` declares the values `v0` to `v(N-1)`, and every value named anywhere must be
below `N`. Addresses are declared before blocks, and each address may be based only on
an earlier address, so every chain ends. Every block named by an edge, a `fail` or a
`cleanup` must exist. The block's first terminator line ends the block. The text must be
exactly what `print` writes for the body it parses. Any other spacing, order or spelling
is refused as `not canonical`, at the first line that differs.

## Meaning

- Instruction `i<k>` is the k-th instruction line in file order, counting across blocks.
  It is the site index used by every output.
- Names are numbered values first, then addresses: `v<x>` is name `x`, and `a<i>` is
  name `N + i`. A live row has `max(1, ceil(names / 64))` u64 words, with name `n` at bit
  `n % 64` of word `n / 64`. Bits past the last name are zero.
- `address a<i>` defines the name `a<i>` and reads the values its base and steps name,
  through any base addresses. `read`, `store`, `drop`, `&a<i>` arguments,
  `closure.a<i>` callees and raise causes read `a<i>`.
- A `fail b<k>` is the failure continuation. What `b<k>` needs on entry is live before
  the instruction and is part of that instruction's own live-after row.
- A `cleanup b<k>` is a successor of the raise. Its live-in flows into the block that
  raises.
- An edge's arguments are read by the terminator. The target's parameters are cut from
  the target's live-in before it joins.
- `rt.isolate_catch` is the runtime call that opens a handler, and it is not a capture
  site.

## Program output

With a mode argument (`hirsel run -- <mode>`), standard input is a Hirsel source module
of plain functions over `i64` and `bool` instead: `check` writes `accepted: <n>
functions`, `lower` writes each function's raw graph after a line `f<i>`, and `native`
writes a static x86-64 Linux executable that exits with the low byte of `main()`, or with
the failure status when `main` fails. A refused module exits 65 with `line:column:
<reason>` on standard error.

Without one, `hirsel run` reads one graph on standard input. It exits 65 when the text is refused,
writing `raw graph refused at line L: <fault>` to standard error, and exits 70 if
liveness does not settle. Otherwise it writes, in order:

```text
after i<k>: v.. a..          for every instruction, the names live just after it
frame size <bytes>
home <name> <offset>         every name saved at some site, 8 bytes each from 16
site i<k>: <names>           calls (except rt.isolate_catch) and steps: live-after minus own defs
resume i<k>: a..             addresses to evaluate again on resume, base first
resume refused i<k> a<i>     instead, at the first live address that reads through a
                             deref or a value not available at entry
```
