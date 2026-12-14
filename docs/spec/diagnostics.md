# Diagnostics

## CLI diagnostics

The [v2 CLI envelope](cli.md#machine-output) carries `diagnostics` at the top
level. Each item has a `severity` (`error`, `warning`, or `note`), a `kind`,
a closed `snake_case` `code`, and a `message`. Optional fields identify an
input field, source locations, repair facts, or a runtime cause chain. A clean
success has `diagnostics: []`; a success with warnings or notes keeps them in
this array. Every nonzero exit has at least one error diagnostic.

`error` summarizes the refusal and its retry policy; it does not contain a
second diagnostics list. A live NDJSON `refusal` record is self-contained and
carries `diagnostics` in its `payload`; the terminal `end` record carries the
ordinary envelope. Compiler-site rules below apply to compiler diagnostics,
not to errors such as an invalid command-line option.

### PROG-7: One rule, one site

Each refusal, other than a resource refusal ([PROG-6](programs.md#prog-6-one-meaning)),
names exactly one rule ID of this specification and one **primary site**: the
source span of the construct that the rule's statement is about (the moved use for
[OWN-5](ownership.md#own-5-availability), the conflicting loan for
[OWN-10](ownership.md#own-10-freezes), the missing arm's `match` for
[LANG-17](language.md#lang-17-match)). It may add secondary sites, such as the move or the
freeze that a use conflicts with. An unclosed delimiter refusal points back to its
opening token. The rule named is the one whose statement the program
breaks; when a construct breaks a specific rule and the general rule it restates, the
specific rule is named: a maybe slot's use names OWN-16, not OWN-5; overlapping
arguments of one call name OWN-11, not OWN-9. A refusal never names a rule the program does not break.

Each causal site carries a role that identifies the earlier construct. The
primary site marks the operation that conflicts with it. Ownership refusals name
the full place, including its field or index path.

**Machine format.** A compiler refusal is a diagnostic with `kind: "refusal"`,
its `rule` and `primary` site, and `secondary` sites, `declared` and `required`
facts, or `fixes` where applicable. A catalogued rule can include
`explain.command`, `explain.spec_url` and the inline rule `explain.statement`.
When the diagnostic has a structured shape, `explain.shape` records it and the
command selects it with `--shape`. A shaped explanation shows an example only
when a refusal case asserts that shape. The
`declared` and `required` strings describe the facts compared at the primary
site, such as declared `view` and required `take`. Incomplete diagnostics
carry `kind: "gap"`, and resource diagnostics carry `kind: "resource"`.

A site has `module` and `span: { start, end }`, with `line`, `column`,
`end_line`, `end_column`, and `line_text` where available. The module is the
manifest-relative source path when available and the module path otherwise.
Spans are half-open and count bytes from the start of the source. Invalid
UTF-8 is reported at the span of its first invalid bytes. Lines and columns
use the one-based terminal convention below. The line text excludes its
line ending. Incomplete and resource diagnostics use these same sites.

Each element of `secondary` has a `site`, a `role` and an optional `label`. The role is one of
`declared_here`, `conflicts_here`, `moved_here`, `viewed_here`,
`lent_mut_here`, `reserved_here`, `opened_here` or `derived_here`.

A failed call fit can include a `comparison` with its `kind`, the resolved `call`,
`provided` and `expected` leaves and paths, and an `origin`. Indices in paths and
ordinals are zero-based. Each reference is `{"primary":true}` or `{"secondary":i}`
in this diagnostic. A shared formal is identified by its declaring definition,
call site and formal index. A pair of occurrences records disagreement without
assigning blame. When `partial` is true the explanation reached a limit. The
full `declared` and `required` facts and the primary refusal still apply.

Each element of `fixes` is `{ applicability, edits }`. Each edit has
`module`, `span`, `old`, and `text` fields. Its `line`, `column`, `end_line`
and `end_column` locate the span in the same one-based coordinates as a source
site. It replaces the byte span with `text`, and `old`
is the text the span held in the source the request checked. An insertion has
an empty span and an empty `old`. A deletion has an empty `text`. All edits of
one fix apply to the same checked source. Each fix is a separate suggestion. A
fix whose edit lies in a source the request did not read is not reported.
The terminal shows each edit's starting `file:line:column` and a short preview
of the text it inserts, replaces or deletes.

Only `hirsel fix` and the language server populate a fix's optional
`verified` field. It holds `{ answered, introduced }` after rechecking the
fix on its own. `answered` is true when the target diagnostic is absent at
its site after accounting for the edit. If an edit strictly contains the
target span, the old site has no counterpart. A diagnostic reported in its
place still counts as introduced. Each introduced diagnostic has a `rule`,
`message`, `module` and `span`. An absent verdict means the fix was not
checked. A clean verdict answers the diagnostic and introduces none.

Applicability is `safe`, `maybe` or `placeholder`. A fix is `safe` only when
all three of these hold:

- **It preserves behaviour.** The edit writes only what the diagnosed fact
  already determines, such as the `mut` mark on an argument whose parameter
  declares it. It adds, removes and reorders no effect, and changes no value
  the program computes.
- **It is the single candidate.** It is the only fix of its diagnostic. A fix
  reported beside another one is never `safe`.
- **It makes progress.** After the edit the program is accepted, or the
  diagnostic it answers is gone and no new diagnostic appears.

A fix is `maybe` when it is a candidate the author needs to review: it changes
behaviour, or it is one of several. It is `placeholder` when the edit supplies
code the author needs to complete. The encoding and suggestions are tool output
outside the language. Rule explanations come from this specification.

An exhaustiveness refusal may also carry `missing_patterns`, an array of
uncovered pattern witnesses. It can accompany a placeholder arm.

**Terminal sites.** Without `--json`, the CLI prints each site of a file the request read
as `path:line:column`, adding `-column` or `-line:column` for a span end that differs. The
path is the file as the request named it. Lines and columns start at 1. A line ends at LF,
and a CR immediately before that LF is part of the line end, not a column. Columns count
Unicode scalar values, so a multi-byte character is one column; an invalid UTF-8 byte that
does not continue a sequence also counts as one. A site in a file the request did not read,
such as a library image's source, keeps its module path and byte span (`module start..end`).
The primary site leads the line, followed by the rule ID and message; each causal site
follows on its own line with the role and location.

Set `HIRSEL_DIAGNOSTIC_PATHS=absolute` to print absolute paths for disk-backed
sites, for example when a GitHub Actions problem matcher reads output from a
step that runs in a subdirectory. Relative inputs are resolved from the
request's working directory, not the resident compiler's startup directory.
Leave the variable unset for the default spelling. Other values are refused.
JSON, module-only sites, and other sites without a disk file are unchanged.

For an unresolved qualified name, the compiler can return up to three ranked
`maybe` fixes. It checks case-insensitive matches, nearby spellings including
adjacent transpositions, module-head corrections, members whose name ends in
`_` and the written name (`string.byte_len` for `string.len`), and exact member
names in other visible modules. A method call with no member of its name, such as
`s.len()`, offers each such member of the receiver's module that takes the
receiver and fits the call (`string.byte_len(s)`). A qualifying member of the
module the user named ranks before a module-head correction. A qualifier edit can insert a package prefix such as
`std.`. Each name fix has a `signature` string with the written interface of
the suggested declaration. Without a close candidate, a module with up to five
visible public members in the relevant namespace can return `available_members`.
Each entry has a `name` and `signature`. The terminal output prints the signatures
next to edits and lists available members on their own lines. The library
selection lists extensions with `extends_core: true` in
`hirsel inspect --std --interface --json`.

**Applying fixes.** The toolchain has one applier. `hirsel fix`
([Checking packages](cli.md#checking-packages)) and the language server's code
actions both apply a fix through it.

The applier takes one fix whole or refuses it. It refuses a fix, and writes
nothing of it, for one of these reasons:

| Reason | The fix is refused when |
| --- | --- |
| `applicability` | The run does not admit its applicability. Only `safe` is admitted without a flag. |
| `candidates` | Its diagnostic has several fixes and the run lacks a sole clean candidate. With `--maybe`, all fixes in the row must be `maybe` and all must have verdicts for the applier to pick the only clean one. The applier never guesses. |
| `unavailable` | An edit names a file the applier may not write, such as a dependency's source. |
| `stale` | The text at an edit's span is not the edit's `old`, or the file on disk is no longer the file the check read. |
| `overlap` | An edit overlaps or starts where another edit of the same fix does, or overlaps a fix already taken in this round. |
| `regressed` | The round introduced a diagnostic and its writes were reverted. |
| `rounds` | Five rounds have already applied fixes. |

A run of the applier proceeds in rounds. A round checks the sources, takes the
diagnostics in order of module, span and rule, applies every fix it does not
refuse, and writes each changed file once. With `--maybe`, candidate rows
have priority in the recheck budget. A single `maybe` fix with a rejected
verdict waits while other fixes can apply. Once only deferred fixes can apply,
they go into one round together. Without `--maybe`, the applier skips
candidate verification. The recheck compares diagnostics
at their source sites, accounting for edits that shift those sites. If the
recheck finds a new diagnostic, the run restores every file written by that
round, reports its fixes as `regressed`, and checks the restored sources.
This applies to every admitted applicability. Earlier rounds stay applied.
A fix refused for `overlap` with
another fix of the round is offered again by the next round's check, against
the new text. The run ends at a fixed point, when a round applies nothing. At
most five rounds apply fixes. A sixth check reports what is left, and refuses
with `rounds` any fix it would have applied. The last check of a run is always
made after the last write, so its diagnostics describe the files as the run
left them.

The run's report is JSON: `{ rounds, converged, applied, refused, reverted }`.
`rounds` counts the rounds whose fixes stayed applied. `converged` is true when
the last check found no fix to apply. It is false after a reverted round or
when the round cap left a fix unapplied. Each element of
`applied` is `{ round, rule, module, span, applicability, edits }`, with the
diagnostic's rule and primary site and the edits as they were applied in that
round. Each element of `refused` is `{ rule, module, span, reason }` and
describes a fix the last check left unapplied. Its site is in the files as the
run left them.

`reverted` is null unless a round was reverted. Then it is
`{ round, introduced, fixes, sources }`. `round` is the reverted round's number.
`introduced` is `{ rule, message, module, span }` for the first diagnostic the
recheck introduced, in order of module, span and rule. `fixes` lists every fix
the round tried, in the shape of `applied`. `sources` lists each file the round
wrote as `{ module, sha256 }`, with the SHA-256 of the bytes it wrote. The
spans in `introduced` and in the edits of `fixes` refer to those candidate
bytes, which the run restored. They do not refer to the files on disk. The
introduced diagnostic belongs to the round as a whole. It is not attributed to
any one of its fixes. The run's diagnostics come from the check of the
restored sources and never include it. The text output prints the same record
after the applied fixes.

The language server offers every fix the applier resolves against the text the
editor shows, including `maybe` and `placeholder` fixes, because a person
chooses each one. When the editor is idle, the server rechecks `maybe` fixes
against the current document generation. It sorts clean offers first and
rejected offers last, and shows the verdict on the action. It marks a `safe`
fix or the sole clean candidate of a fully checked `maybe` row as preferred
when every edited document is open in the editor.

### PROG-8: No global order

An implementation reports at least one refusal for every refused program and may report
several, in any order. No first diagnostic is fixed across independent refusals, and a
refusal is never suppressed or reworded by another one, except that checks depending on a
construct that failed to parse, resolve or type are not made.

**Poison.** Suppression is by construct, not by definition. A construct that failed to
parse, resolve or type is **poisoned**: a name that was not found, a call or construction of it,
and a type with a refused part all have the refused type. An expression with a poisoned
operand is poisoned, and so is a place bound from a poisoned value. A poisoned operand
suppresses only the checks that read it:

- A comparison with the refused type succeeds silently
  ([LANG-11](language.md#lang-11-typing-is-local)), and so does a bound required of it.
- A pattern naming a constructor that was not found matches anything, so it is checked for
  neither visibility nor exhaustiveness ([LANG-17](language.md#lang-17-match)).
- The arguments of a call whose callee is poisoned are not checked, so they are neither
  moved nor lent.
- A construct the resolver refused is not refused again by a later check of the same site.
- Checks that read the body's whole inference or flow are not made once the body has
  a poisoned construct or any refusal: a type parameter still open
  ([LANG-12](language.md#lang-12-generics)), an owning closure that mutates a capture
  ([LANG-14](language.md#lang-14-captures)), a loop binding whose captures or anchors
  change on repetition ([OWN-17](ownership.md#own-17-loops)), a stage body whose reach
  cannot be closed ([CONC-14](tasks.md#conc-14-flows)), and whether the body waits.
- A refused definition reports no gaps (constructs the implementation does not build):
  it is never built.

A statement that fails to parse is poisoned too. It may have bound names or been its
block's value, so the block's value has the refused type, and, after the statement in its
block and the blocks inside, a bare value name found nowhere is poisoned rather than refused
([LANG-7](language.md#lang-7-names)), as is an assignment to it.

Every other check of the same body, before or after the poisoned construct, is made, and
its refusals are reported.
