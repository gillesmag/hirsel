# Coverage

`hirsel test --coverage` reports which function entries and source control-flow arms the
selected tests reached. `hirsel coverage` merges, reports and diffs saved profiles without
running anything.

Version note (2026-11-25, coverage-c0-contract-2547): first text. This document is the tool
contract for coverage slice C0. It specifies Sam's rulings of 2026-11-25 and the lead's
reversible defaults of the same day:

- **D1.** Coverage is its own observation switch beside recording, off by default
  ([CAP-9](spec/capabilities.md#cap-9-recording-is-outside-the-program),
  [SEM-8](spec/semantics.md#sem-8-determinism)).
- **D2.** Coverage runs under `hirsel test --coverage`, alone or with `--laws`. Saved
  profiles are merged and diffed by `hirsel coverage`. `hirsel laws` stays static and about
  the lock.
- **D3.** A site is a one-byte reached flag, not a hit counter.
- **D4.** Sites are function entries and source control-flow arms. Failure edges are not
  sites.
- **D5.** Only packages given as source have sites.
- **D6.** The raw profile is a file mapped over the flags at process entry.

D3 to D6 are reversible until slice C4 publishes the profile format.

Slices C1 to C5 build this in order, C7 extends it, and each section below says which slice owns it.

Version note (2026-11-25, coverage-c1-cranelift-2551): slice C1 built the sites, the switch,
the Cranelift flag stores, the raw file and the map fragments. It amended "Sites" with what
the store sample showed (the site rule is not yet accepted), the header's section offset,
the id framing, the outcome, the entry's padding record, fragment naming, and "Caching".

Version note (2026-11-25, coverage-gen-anchors-2579): the front marks source decisions, and
only they are sites. The terminators it generates inside an expression keep their anchors
but no longer count. "Sites" states the final rule. Site keys keep their format.

Version note (2026-11-25, coverage-c2-runner-2577): slice C2 built the runner side:
`hirsel test --coverage`, `--coverage-out`, the text report and `--json`, the joined site
map, cached passes with their profile, and `--replay --coverage`. It amended the empty-arm
rule ("The site map"), the outcome on the runtime's own exit paths ("The raw file"), which
runs count as unobserved, the seed framing of `selection.digest`, and where `only` is
printed ("Text"). The map fragment's meaning is now named `coverage.v2` in the environment
tuple, so no fragment built under C1's target rule is joined into a C2 map.

Version note (2026-11-25, coverage-c4-tool-2604): slice C4 published the formats and built
the offline tool. The profile is format 2. It is one document, written by `--coverage-out`
and `hirsel coverage merge -o`, the top-level `coverage` of `--json`, and what
`hirsel coverage merge --json` prints, and it is read back by every one of them. C2's
`schema: 1` key is gone, and a format 1 file is refused. Format 2 gives each test row a
`build`, writes a mixed seed set (`null` and ranges) without loss, and gives an arm row its
`function`. The site map is format 1, written beside every coverage test executable. The
offline tool is two subcommands, `hirsel coverage merge` and `hirsel coverage diff`, in
place of one `hirsel coverage` form. The diff text counts sites. Merge also refuses one site
placed two ways, and "same run" means the same test, seed and build. D3 to D6 are now
published: changing any of them changes a format version.

Version note (2026-11-25, coverage-c7-grain-2765): slice C7 adds four things and no IR,
annex or site change. Per-seed grain: a profile's run rows name each site's runs, as
`reached_by`, and `hirsel coverage merge` keeps one run row per raw file. Fixed denominator:
an unreferenced function counts in the function total. Per-test query: `hirsel coverage
diff PROFILE --test DEFINITION` lists the sites only the other tests reached. Shapes: an arm
that is a `?`'s error arm, runs straight into a failure, or tests a `match` guard is tagged
`error`, `fail` or `guard`, and the report counts them apart ("Shapes"). The profile is format 3 and the site map format 2,
because a site row gains `shape`; earlier formats are refused. Branch values (the operands
a decision saw) are not captured: a site stays one flag (D3), and the seeds in `reached_by`
replay to the run that saw them.

These are out of scope:

- hit counts, and any reading of coverage by the program it observes;
- failure edges of instructions and calls as sites;
- a minimum-coverage option or any other gate;
- profile-guided optimisation from these files;
- separate profiles for the cases of one property run;
- `hirsel build --coverage` and `hirsel run --coverage`;
- coverage from the evaluator.

This document, like [recording](recording.md) and the [law table](laws.md), is a tool
contract and not part of the language. Under R28 ([reserved](spec/reserved.md)), no profile,
flag or report is an input to acceptance, lowering, code identity, replay or any observable
of [SEM-8](spec/semantics.md#sem-8-determinism), and no program reads one. No exit code
depends on coverage, and no profile is ever fed back into a build. Under R29 nothing here
adds a cause kind.

**Not a gate.** Coverage shows where to look. It is never a merge condition, and never a
reason to keep or drop a checked-in test.

## The switch

Coverage is a build switch, off by default and independent of every other build choice:
engine, target, optimisation level, recording, and `--debug-lines`. A **coverage build** is
the build without it plus a table of reached flags and one byte store at each site. It is
the same build in SEM-8's sense: a run of it makes the same observations as a run of the
build without the switch, with the program given the same values at the replay point. That
includes its steps, slice ends, charges and `Capacity` refusals.

**What stays the same.**

- **The checked IR.** The switch is a field of the CoreIR module that is never serialized,
  like law observation. It adds no instruction, block or edge.
- **Identity.** Every body hash, annex, group hash, address, test address and
  `hirsel_code_revision` stays the same bytes
  ([PROG-5](spec/programs.md#prog-5-code-identity), PROG-9, PROG-10).
- **Steps.** The step plans read CoreIR, so a coverage build debits the same steps at the
  same points.
- **Charges.** The flag table is static storage outside every limit. No allocation is added
  or removed.

**The store.** A flag store writes the constant 1 into a table that no CoreIR instruction
can address. It obeys CAP-9's rules for a recording:

- it charges no limit, takes no step, and adds no event, poll or provider operation;
- it changes no delivery;
- nothing it writes is built in program space;
- when the profile file cannot be written, the run goes on unchanged and its coverage is
  `unobserved`.

An optimiser may move a flag store, or inline differently because of it. It may not set a
flag on a path whose edge did not run. That changes speed and code size, never an
observable. If a metering pass changes a result because of an unrelated store, the
"Same observations" law goes red, and the fix belongs in that pass.

**Zero cost when off.** A build without the switch computes no site table, emits no store,
has no `hirsel_cov` section and calls no coverage runtime function. Its objects are the
bytes, and its object, release-part and executable keys the keys, it has without the switch.
The coverage runtime functions are called only from a coverage executable's entry. A link
that collects unused sections drops them, and a dev link keeps them uncalled, as it keeps
every unused runtime function. The existing runtime archives serve both builds and no
archive is added.

**Program-invisible.** No language or std operation reads a flag, and the program cannot
ask whether coverage is on. The runtime removes `HIRSEL_COVERAGE` from the environment
before user code runs, as it does `HIRSEL_LAWS`. A child process the test starts does not
inherit it.

Coverage is separate from the recording build. A `--laws` run has no flags unless
`--coverage` is also given, and a `--coverage` run is not a recording build unless `--laws`
or `--replay` also asks for one. Both switches may be on together.

## Sites

A **site** is one place whose flag a run can set. A body has two kinds of site.

- **Entry.** One site per in-scope function body, set when the body starts.
- **Arm.** One site per outgoing edge of a source decision. A two-way branch has the arms
  `yes` and `no`. A switch has one arm per case, numbered from 0 in terminator order, and
  `otherwise`.

**Source decisions.** The front marks a block's terminator as a source decision
(`Block::decision` in CoreIR) only when the source wrote it:

- the test of an `if`, `else if` or `while` condition, at the condition;
- a `for` loop's head test, at the whole loop, and for an inclusive range `a..=b` also its
  end test, which is the only way out of a loop that ran; it is the loop's decision `.1`;
- a `?`, at the `?` expression;
- each test of a refutable pattern in a `match`, `if let`, `while let` or `let ... else`,
  at the pattern, and a `match` guard, at the guard;
- the left side of `&&` and `||`, whose arms are short-circuit and evaluate the right side.
  The construct that reads the result decides again at the whole expression.

A decision is always an anchored branch or switch. No source construct lowers to a switch
today, so every arm is `yes` or `no`.

**Not sites:**

- terminators the compiler generated: glue with no anchor, and the branches the front
  generates inside a source expression, for example in built-in calls (`list.push`,
  `list.try_reserve`, `int.checked_add`, `int.narrow`), indexing and field reads, `==` on
  non-scalar values, and capacity and limit admissions. These keep their expression's
  anchor for debug lines and law rows, but are not decisions;
- failure edges of steps, address checks, drops, SIMD, arithmetic and calls;
- an `if` or `match` on a target constant (`target.os`, `target.arch`). It is lowered to a
  switch on the target, and the arms other targets take are never reachable on this one.

A failure the source handles appears as an arm of the `match` or `?` that handles it. A
failure the source does not handle has no arm to cover.

Whether a suite evaluates its `assert` calls, its unwraps and its `fail` decisions is
[tripwire reach](laws.md#tripwire-reach), a law observation. It needs no coverage build,
sets no coverage flag and is counted in no profile. A `fail` decision there is a decision
here with an arm of shape `fail` that begins inside a `fail` call.

**Arms are edges.** An arm's flag is set when its edge is taken, not when its target block
starts. For an `if` with no `else`, the `no` edge goes to the join block that both paths
reach, so only an edge flag can tell whether `no` was ever taken.

**One definition of order.** One function, `coverage::sites` in `hirsel-core-ir`, returns a
body's sites in a fixed order. Both engines and the driver call it, so the order is the same
on every engine and every optimisation level.

**Site keys.** A key is stable text:

| kind | key |
|---|---|
| entry | `PATH#e` |
| arm | `PATH@START-END.N:ARM` |

- `PATH` is the full definition path of the source item that holds the site. For an entry,
  it is the function's definition. For an arm, it is the anchor's item, which is how the
  law observer names a site.
- `START` and `END` are the anchor's byte offsets, relative to the start of the item.
- `N` numbers the decisions that share one anchor, from 0, in `coverage::sites` order.
- `ARM` is `yes`, `no`, a decimal case number, or `otherwise`.

Example: `store@1/tiered/compact@1180-1213.0:no`.

A key belongs to the source item, not to an instance. Every instance of a generic function
and every code variant of a body (the step-free and returnable copies) writes the same
sites. Offsets are relative to the item, so an edit elsewhere in the file leaves the keys
unchanged.

**The rule holds on `store`.** The site table of the `store` package, over the bodies its
`tiered` tests reach, had 13,215 decisions in 1,571 bodies while the front gave each generated terminator its
expression's anchor and every anchored branch was a decision. With the decision mark it has
7,222 decisions in the same 1,571 bodies, and every one of them is also a decision of the
earlier table, at the same anchor, arm and target. The 5,993 dropped decisions are generated:
scope cleanup on whole blocks, `list.try_reserve`, `list.push` and other builtin calls,
indexing, host calls, the error path of `?` and the inner tests of `for` and of `==` on
lists. In a random sample of the decisions that remain, each is an `if` or `while`
condition, a `for` head, a `?` or `?=>`, a `match` or `if let` pattern, or `&&`/`||`. In
322 keys the ordinal now names the source decision rather than a generated test that
shared its anchor (for example `if key_schema != c.key` and its list compare).

One key can name decisions in more than one code variant of a body (the step-free and
returnable copies). Their sites are equal, and only the first anchored place of an arm's
target can differ.

**Scope.** Only items of packages given as source in the request have sites: the workspace
members, plus `core` and `std` when they are given as source (`--source-core`,
`--source-std`, `--libraries`). Published dependencies and the installed std product have
no sites. To cover `std.sim`, run std's own tests with std given as source.

**The denominator.** The total is the sites of every in-scope body that the selected tests
reach in the build. A function no selected test references is never lowered and has no
sites. It is listed by name as **unreferenced**, from the checked product's item list, so it
stays visible, and it counts in the function total, so that total is fixed by the selected
sources and not by which tests ran. Sites are retained against section garbage collection and the LLVM global
optimiser, so a function inlined everywhere, or deleted as dead, still counts in the total.

**Foreign code is unobserved.** A foreign function has no CoreIR body and no sites. A test
that reaches foreign code still gets a profile of its Hirsel code. Unlike recording, coverage
does not refuse a program that reaches foreign code
([FFI-8](spec/foreign.md#ffi-8-a-program-that-reaches-foreign-code-is-never-recorded-replayed-or-reused)).

**Child processes are unobserved.** Code a test runs in another process has no profile, and
its sites read as not reached. A tool that wants their coverage builds the launched
executable with `--coverage` and sets `HIRSEL_COVERAGE` itself.

## Reached

A site is **reached** in a run when its flag was set at any point in the run. The flag is
set when the edge runs or the body starts, and is never cleared. It is not a count, so a
site reached once and a site reached a million times read the same.

- **Concurrency.** A flag is idempotent, so workers in one process cannot lose an update.
- **Determinism.** A run's flags are a function of the run. A determined run on one build
  gives the same profile every time.
- **Engines.** Flags are a function of the program and its inputs, not of the engine. The
  Cranelift and LLVM profiles of one determined run are equal; the "Engines agree" law
  checks this.
- **Dead arms.** An arm the optimiser proves dead keeps its flag at zero, which is the truth.

Frequency comes from merging. Each test process is one **run**: one test at one seed, on one
build. A profile counts how many runs reached each site.

## Commands

| form | does | slice |
|---|---|---|
| `hirsel test PKG --coverage [--json]` | builds the coverage build, runs the selected tests, reports | C2 |
| `--coverage-out FILE` | also writes the merged profile to FILE | C2 |
| `--coverage-base FILE` | adds a diff against an earlier profile | C4 |
| `--coverage-targets FILE` | restricts the uncovered list to source ranges | C4 |
| `--coverage-runs` | keeps one row per run in the profile | C4 |
| `--seed-base K` | with `--seeds N`, runs seeds K to K+N-1 | C4 |
| `hirsel coverage merge FILE|DIR|@LIST... [--map FILE]... [--base FILE] [--targets FILE] [--json] [-o FILE]` | merges profiles and raw files, and reports | C4, C5 |
| `hirsel coverage diff BASE NEW [--json]` | lists the sites reached in one profile and not the other | C4 |
| `hirsel coverage diff PROFILE --test DEFINITION [--json]` | lists the sites only the other tests reached, and only DEFINITION reached | C7 |

**`--coverage`** composes with `--release`, `--backend`, `--target`, `--sim`, `--seed`,
`--seeds`, `--filter`, `--exact`, `--laws`, `--laws-baseline`, `--replay`,
`--property-corpus`, `--rerun`, `--test-timeout` and `-j`. A narrowed run is allowed, unlike
under `--laws-baseline`, because coverage is not a verdict. The profile records what was
selected. `--coverage-out`, `--coverage-base`, `--coverage-targets` and `--coverage-runs`
each imply `--coverage`.

**`--laws --coverage`** builds the recording build with coverage. Each test prints its law
rows and its coverage row, and `--json` carries both. The two observations are separate.
Coverage never enters a law row, `law_strength`, `hirsel.laws` or a baseline, and never
creates a `sometimes`.

**`--replay --coverage`.** The profile is taken from the recorded run. The replay writes
none.

**`--coverage-targets FILE`** reads one JSON object on each line:
`{"file": "tiered.hirsel", "begin_line": 200, "end_line": 260}`. Lines are 1-based and both
ends are inclusive. `file` is matched against the site's file path relative to its package
root, or by its final path component when the target names no directory. A site is
**targeted** when its decision's source range overlaps a target. Extra fields are ignored,
so a target list written for another coverage-guided tool in this format is read as it is.
Targets narrow the uncovered list and mark the targeted rows. Totals are unchanged.

**`--seed-base K`** requires `--seeds` and conflicts with `--seed`. It exists so that a
fresh seed range can be checked against a fixed one (see the recipe).

**`hirsel coverage merge`** reads each `FILE` as a profile, or as a raw file when it starts
with the raw magic. It merges them in order ("Merge") and prints the report, as text or with
`--json` as the profile document. `-o FILE` also writes that document. `--base` adds a diff,
and `--targets` narrows the uncovered list, as their `hirsel test` forms do. A raw file is
read against a site map given by `--map`. With one map, every raw file pairs with it.
With several, a raw file pairs with the one map whose file name, less `.covmap`, begins the
raw file's name, so `HEX.covmap` pairs with `HEX.0.raw`, `HEX-seed-7.raw` and so on. A raw
file that pairs with no map or with two is refused. It needs no compiler, store or source.
An input that is a directory stands for every file in it, in name order, and `@LIST` for
the paths the file LIST holds, one per line (relative paths from the working directory), so a
campaign's thousands of raw files need not each be an argument. Name a file that begins with
`@` as `./@NAME`.

**`hirsel coverage diff BASE NEW`** prints the diff of `NEW` against `BASE` ("Diff"): its
text line, then one line per key, `  + KEY` for gained and `  - KEY` for lost, then
`  changed FUNCTION` for each changed function. With `--json` it prints the `diff` object.

**`hirsel coverage diff PROFILE --test DEFINITION`** compares one test with every other test
of one profile ("Others"), over every build: its text line, `others against DEFINITION  +O
sites, -T`, then `  + KEY` for each site only the other tests reached and `  - KEY` for each
site only DEFINITION reached, each followed by its shape when it has one. With `--json` it
prints `{"test", "others_only", "test_only"}`. Write DEFINITION as
`<package>@<major>/<module>/<definition>`. If the profile has no run of DEFINITION,
Hirsel refuses and suggests the closest test in the profile.

**`hirsel laws`** keeps only `check` and `write`. It runs no test and has no coverage
option.

**Exit codes.** `hirsel test` exits as it does without coverage. A coverage failure never
changes the status: an unwritable profile file makes the run `unobserved` and is reported.
`hirsel coverage` exits 0 when it reports, 1 when an input is refused, and 2 on usage errors.
An input is refused, with a message naming the file and the conflict, when it is unreadable,
of another format version, not a profile or site map, a raw file with no `end` mark or with
no single map, holds an id no map holds or a record whose flag count is not its map's, or
conflicts with another input under "Merge". Under `hirsel test`, a `--coverage-base` or
`--coverage-targets` file that cannot be read is reported and changes nothing else.

## Files

### The site map (`.covmap`)

`hirsel test` writes each test's executable to `DIR/HEX`, where `DIR` is the build output
directory (`-o DIR`, or the default) and `HEX` is the hex SHA-256 of the test's definition
path. With `--coverage`, each build writes `DIR/HEX.covmap` beside it, the site map of that
executable. A raw file is read against the map of the executable that wrote it. A pass
served from the cache builds nothing and writes no map. The map holds placed rows, so the
offline tool never reads source. A map that cannot be placed or written is reported, and
the test goes on.

A map is one JSON document:

```json
{"hirsel_covmap": 2,
 "test": "store@1/tiered_random_laws/law_tiers",
 "build": {"engine": "llvm", "optimize": true, "target": "x86_64-unknown-linux-gnu"},
 "scope": ["store@1"],
 "functions": [{"definition": "store@1/tiered/compact", "src": "1f0c3a9e5b7d2c41",
                "file": "tiered.hirsel", "line": 210, "col": 1}],
 "records": [{"id": "<64 hex>", "sites": [
   {"site": "store@1/tiered/compact#e", "kind": "entry", "definition": "store@1/tiered/compact",
    "file": "tiered.hirsel", "line": 210, "col": 1},
   {"site": "store@1/tiered/compact@1180-1213.0:no", "kind": "arm", "arm": "no",
    "definition": "store@1/tiered/compact", "function": "store@1/tiered/compact", "file": "tiered.hirsel",
    "line": 244, "col": 9, "end_line": 244, "end_col": 42, "arm_line": 251, "arm_col": 13}]}],
 "unreferenced": [{"definition": "store@1/tiered/debug_dump", "file": "tiered.hirsel", "line": 12}]}
```

- `hirsel_covmap` is the format version, 2. A reader refuses a version it does not read.
- `shape` is `error`, `fail` or `guard` on an arm of that shape ("Shapes"), and absent otherwise.
- An arm row's `definition` is the item that holds its decision, and `function` is the
  function whose body holds it. They differ for an arm inlined from another item. An entry
  row has no `function`: its function is its `definition`.
- `records` lists each id once, with its sites in `coverage::sites` order. Flag `i` of a raw
  record is site `i` of its id.
- `file` is relative to its package root. Lines and columns are 1-based. Columns count
  Unicode scalar values.
- `line`/`col` to `end_line`/`end_col` is the decision's source range, from its anchor.
- `arm_line`/`arm_col` is the first anchored position in the arm's target block. It is
  absent when the arm is empty, as for the `no` arm of an `if` with no `else`. An arm is
  **empty** when its target block holds no anchored instruction and ends in a plain jump.
- `end_line`/`end_col` is the position of the decision's end offset, so a one-line
  decision `n == 9u64` at column 8 ends at column 17.
- `src` is the first 8 bytes, in hex, of SHA-256 over the function's source bytes without
  doc comments, framed by its length in eight little-endian bytes, as in `hirsel.laws`.

The driver builds the map at link by joining the map fragment stored with each linked
object. A fragment is named by the object's identity, under the domain
`hirsel.core-object-coverage.v1`, and is written before the object's root record. Positions
come from the native source table, as law rows do.

### The raw file

The runtime writes one raw file for each process whose environment names one. The format is
the interface between a coverage executable and every reader, including
`core/tools/sim_campaign.py`, which runs executables directly.

**Startup.** A coverage executable's entry calls `hirsel_core_coverage_open(start, length)`
before user code and before any thread starts. The function reads `HIRSEL_COVERAGE` and
removes it from the environment. If the variable named a path, the function:

1. creates the file, `create_new`, with mode 0600;
2. writes the header page;
3. copies the pages that hold the `hirsel_cov` section after it;
4. maps the file over those pages, shared and fixed.

From then on every flag store lands in the file. There is no exit hook and no flush. A
passing run, a failing run, a run stopped by a bound, an abort, and a run the runner kills
at its timeout all leave every flag they set. If any step fails, the section stays ordinary
memory, the run goes on unchanged, and the file is absent or has no `end` mark (below), so
the run reads as `unobserved`.

**Header.** The first page, at the target's page size. All integers are little-endian.

| offset | size | field |
|---|---|---|
| 0 | 8 | magic, the bytes `HIRSELCV` |
| 8 | 4 | format version, 1 |
| 12 | 4 | page size |
| 16 | 8 | offset of the section in the file: one page plus the section's offset in its first page |
| 24 | 8 | length of the section |
| 32 | 4 | seed present: 1 when `HIRSEL_TEST_SIM_SEED` parsed as a u64 at startup, else 0 |
| 36 | 4 | outcome: 0 not recorded, 1 passed, 2 failed |
| 40 | 8 | the seed, or 0 |
| 48 | 4 | end mark, `0x45444F4E`, written last at startup |

Reading the seed is not an effect of the program: the runtime reads the variable as given and
leaves it in place. The outcome is written once, by the entry code, from the exit status the
entry returns: 1 when it is 0, else 2. The runtime's own paths that end the process
themselves (the model checker's verdict, and a replay that sealed a recorded deadlock) write
it first from the status they exit with. A run killed or aborted before that, or one that
ends by calling `exit` some other way, leaves outcome 0. A reader counts outcome 0 as failed, because
PROG-4 fails a test that a stop ends.

**Records.** The section copy is a sequence of records, each starting at an 8-byte-aligned
offset:

| field | size |
|---|---|
| magic `0x56434948` | 4 |
| `n`, the number of sites | 4 |
| `id` | 32 |
| flags, one byte per site, 0 or 1 | `n` |
| zero padding to the next 8-byte boundary | 0 to 7 |

Any zero bytes between records are padding, and a reader skips them in 8-byte steps. The
entry adds one 8-byte zero record, so the section exists in every coverage executable. `id`
is SHA-256 over the domain tag `hirsel.coverage.sites.v1` and then each site key in order,
each of them, the tag included, framed by its length in eight little-endian bytes. Two bodies with the same sites share
an id. Their flags are OR-ed when the file is read. A raw record whose id no given map holds
is an error naming the file, never a silent drop.

**Raw file to run.** A raw file is one run. Its test comes from the map it was read against,
its seed and outcome from the header, and its build from the map. Under `hirsel test` the
runner knows all four and records them itself. `hirsel coverage merge --map` reads a raw file
offline the same way, and counts outcome 0 as failed.

### The profile

`--coverage-out` and `hirsel coverage merge -o` write a profile, one JSON document:

```json
{"hirsel_coverage": 3,
 "builds": [{"engine": "llvm", "optimize": true, "target": "x86_64-unknown-linux-gnu"}],
 "scope": ["store@1"],
 "selection": {"tests": 147, "runs": 4704, "digest": "<16 hex>"},
 "runs": 4704, "failed_runs": 3, "unobserved_runs": 0,
 "functions": [{"definition": "store@1/tiered/compact", "src": "1f0c3a9e5b7d2c41",
                "file": "tiered.hirsel", "line": 210, "col": 1}],
 "sites": [{"site": "store@1/tiered/compact#e", "kind": "entry",
            "definition": "store@1/tiered/compact", "file": "tiered.hirsel", "line": 210,
            "col": 1, "passed_runs": 96, "failed_runs": 1}],
 "unreferenced": [{"definition": "store@1/tiered/debug_dump", "file": "tiered.hirsel", "line": 12}],
 "tests": [{"definition": "store@1/tiered_random_laws/law_tiers", "build": 0, "seeds": [[0, 31]],
            "runs": 32, "failed_runs": 0, "reached": "<base64>"}],
 "run_rows": [{"definition": "store@1/tiered_random_laws/law_tiers", "seed": 3, "build": 0,
               "passed": true, "reached": "<base64>"}]}
```

- **`hirsel_coverage`** is the format version, 3. A reader refuses a version it does not
  read, and a document without it.
- **`tests`** has one row for each test and build, sorted by definition and then build.
  `build` is the row's index in `builds`, which is sorted. `run_rows` index it the same way.
- **`sites`** is sorted bytewise by key. A site row carries the map's fields for its key,
  plus `passed_runs` and `failed_runs`, the number of observed runs that reached it. Those
  two counts are enough for a quality score or an Ochiai ranking without per-run rows.
- **`reached`** is a bitset over `sites`. Bit `i` is site `i` of the `sites` array. It is
  stored in byte `i / 8`, at bit `i % 8`, counting from the least significant bit. The bytes
  number `ceil(sites / 8)`, with unused high bits zero, and are written in standard base64
  with padding.
- **`seeds`** lists the seeds of a test's runs as sorted, merged, inclusive ranges, after a
  `null` that stands for the run of a test without `--sim`.
- **`run_rows`** is present with `--coverage-runs`, and from `hirsel coverage merge` of raw
  files, which are one run each; it holds only observed runs. Without it, runs are folded
  by test. A merge keeps run rows only when every input has them.
- **`unreferenced`** rows carry `file` and `line`, so they count in that file's total.
- **`selection.digest`** is the first 8 bytes, in hex, of SHA-256 over the sorted
  `definition`/seed pairs of every run, each framed by its length. A seed is its eight
  little-endian bytes, and the absent seed of a run without `--sim` is empty.
- **`unobserved_runs`** counts runs whose raw file was missing or unfinished, and runs the
  runner stopped before they reported (a build or launch failure). They are in no other
  count, except that a test's `seeds` and `selection` list every selected run.
- **Passed or failed** is the runner's verdict on the run (PROG-4), not the header's outcome
  field. A reader without a runner, such as `sim_campaign.py`, uses the field.

**Merge.** Sites match by key. Counts add, bitsets are OR-ed, and seed ranges join. Inputs
are refused, naming the conflict, when:

- **Same run twice.** Two inputs hold the same run (test, seed, and build: engine,
  optimisation level and target). A run cannot be taken back out of a count.
- **Different sources.** Two inputs give different `src` for one function, or place one site
  key differently (its arm, definition or place other than `arm_line`/`arm_col`). This is checked first, so two builds of
  different sources are named as such even when they also share a run. They are builds of different sources, and their counts would not mean
  the same lines.

An arm's `arm_line`/`arm_col` is the first anchored position of its target block in the
instance or code variant the link kept (the first record of an id in link order), so two
links of one source can place it differently: produce_items's `yes` sat at 232:15 in some
contracts laws and 233:26 in others on 2026-11-26. Merge keeps the earliest position any
input gives and the shape at that position. If the positions match, it keeps a `fail`
shape reported by either input. The decision's `error` and `guard` shapes must agree.

Profiles from different engines merge, because keys do not depend on the engine. `builds`
then lists each build. A merge of two inputs that share a function with the same `src`, such
as two profiles of one build, is not refused.

**One document.** A report adds fields derived from the profile: `totals`, `files`,
`uncovered`, `diff`, `entered_runs` and `arms` on each function row, and `reached_by` on
each site row when the profile has run rows. A reader ignores
them, so a report written by `--coverage-out`, the `coverage` object of `--json`, and the
output of `hirsel coverage merge --json` each read back as the profile they report.

## Report

### Fields

Every report field derives from the folded profile, except `reached_by`, which needs
`run_rows`.

- **Reached / total.** For functions, a function is reached when its entry site is, and the
  total is every in-scope source function with a body, reached or not: the entry sites plus
  the unreferenced list. For arms, the count is of arm sites, so it covers only the bodies
  the build lowered; an unreferenced function's arms are unknown until it is lowered, and
  an uninstantiated generic is never lowered. `unreferenced` is the length of that list.
- **`shapes`** in `totals` counts the arm sites of each shape, `error`, `fail` and `guard`, as
  `{"reached", "total"}`. They are also in `arms`.
- **`reached_by`** on a site row lists the runs that reached it, one entry per test and
  build: `{"definition", "build", "seeds"}`, `seeds` as in `tests`. A seed in it replays to a
  run that took the site (`--replay`).
- **`entered_runs`** of a function is its entry site's `passed_runs + failed_runs`.
- **Uncovered states.** Each site that no run reached is in exactly one state:

  | state | when | listed as |
  |---|---|---|
  | `never entered` | the function's entry site was not reached | the function, once, with its count of arms |
  | `other arm taken` | the function was entered and a sibling arm of the same decision was reached | the arm, with `entered_runs` |
  | `decision not reached` | the function was entered and no arm of the decision was reached | the arm, with `entered_runs` |

  The arms of a function that was never entered are not listed one by one.
- **`only`**, per test, is the number of sites this test reached and no other test in the
  profile reached. It is computed from the per-test bitsets. It reads "a test is worth the
  bug it alone catches" as coverage.
- **`target`** is true on a site that `--coverage-targets` selected, and absent otherwise.

### Shapes

An arm's shape separates the arms that handle a failure, and guard tests, from ordinary
arms, so a report can say whether a suite reaches its error paths. It is read from the source at placing, and
never changes a key or the site set.

- **`error`**: the `yes` arm of a `?`'s own decision, the error case. The `?` is the first
  decision at its range (`.0`); a construct that reads its value, such as `if f(x)? {`, tests
  again at the same range (`.1`), and that test is an ordinary decision.
- **`fail`**: an arm whose first anchored position is inside a call of `fail` or a `return`
  of an `Error(...)` call, which does not also hold the decision.
- **`guard`**: an arm of a `match` guard's test, the decision at the guard (`p if g =>`).
  The `&&` and `||` decisions inside a guard are ordinary.

When more than one applies, `error` wins, then `guard`, then `fail`. Any other arm has no
shape.

### Text

```text
coverage  store@1  llvm release  147 tests, 4704 runs
  functions 801/933   arms 5120/7410   12 unreferenced
  of the arms: error 40/77   fail 12/31   guard 9/14
  tiered.hirsel            functions 41/44   arms 310/402
  bucket.hirsel            functions 63/63   arms 502/611
never entered (3 of 132; --json lists all)
  store@1/tiered/rewrite_tail          tiered.hirsel:412
entered, arm not reached (most-entered first)
  store@1/tiered/compact   tiered.hirsel:244:9   no    other arm taken        entered by 96 runs
  store@1/tiered/plan      tiered.hirsel:301:5   2     decision not reached   entered by 40 runs
  store@1/tiered/load      tiered.hirsel:330:21   yes   error   other arm taken   entered by 31 runs
since base  +119 sites, -0   2 functions changed
```

The text report lists at most 20 rows in each section, then the count left. Rows sort by
`entered_runs`, largest first, then by key. An arm row with a shape shows it after the
arm. A test row of `hirsel test --coverage` gains its
counts after the outcome: `coverage 212 fn, 1490 arms`, the sites that run reached. `only`
needs every run, so the report ends with one line per test: `TEST  coverage 212 fn,
1490 arms, 7 only`, its counts over all its runs.

### `--json`

Each row of `tests` gains a `coverage` object, and the document gains a top-level
`coverage` object:

```json
{
  "tests": [
    {"definition": "store@1/tiered_random_laws/law_tiers", "passed": true, "source": "executed",
     "coverage": {"functions": 212, "arms": 1490, "only": 7}}
  ],
  "coverage": {
    "hirsel_coverage": 3,
    "builds": [{"engine": "llvm", "optimize": true, "target": "x86_64-unknown-linux-gnu"}],
    "scope": ["store@1"],
    "selection": {"tests": 147, "runs": 4704, "digest": "<16 hex>"},
    "runs": 4704, "failed_runs": 3, "unobserved_runs": 0,
    "totals": {"functions": {"reached": 801, "total": 933},
               "arms": {"reached": 5120, "total": 7410},
               "shapes": {"error": {"reached": 40, "total": 77}, "fail": {"reached": 12, "total": 31},
                          "guard": {"reached": 9, "total": 14}},
               "unreferenced": 12},
    "files": [
      {"file": "tiered.hirsel",
       "functions": {"reached": 41, "total": 44}, "arms": {"reached": 310, "total": 402}}
    ],
    "functions": [
      {"definition": "store@1/tiered/compact", "file": "tiered.hirsel", "line": 210,
       "src": "1f0c3a9e5b7d2c41", "entered_runs": 96, "arms": {"reached": 14, "total": 22}}
    ],
    "uncovered": [
      {"site": "store@1/tiered/rewrite_tail#e", "kind": "entry", "state": "never entered",
       "file": "tiered.hirsel", "line": 412, "col": 1, "arms": 9},
      {"site": "store@1/tiered/compact@1180-1213.0:no", "kind": "arm",
       "state": "other arm taken", "arm": "no", "definition": "store@1/tiered/compact",
       "function": "store@1/tiered/compact", "entered_runs": 96,
       "file": "tiered.hirsel", "line": 244, "col": 9, "end_line": 244, "end_col": 42,
       "arm_line": 251, "arm_col": 13, "target": true}
    ],
    "unreferenced": [{"definition": "store@1/tiered/debug_dump", "file": "tiered.hirsel", "line": 12}],
    "diff": {"base": "<16 hex>", "selection_changed": false,
             "reached": {"before": 5001, "after": 5120},
             "gained": ["<key>"], "lost": [], "changed_functions": ["store@1/tiered/plan"]}
  }
}
```

A row's `functions` and `arms` are the sites its run reached; `only` is its test's, over all
the test's runs. A row whose run was unobserved has `"coverage": null`.

`uncovered` lists every uncovered row with no limit. With `--laws`, each test row also
carries `laws` and `law_strength` as the [law table](laws.md#output) says. `hirsel coverage
merge --json` prints the `coverage` object alone. The `tests` rows, `sites` rows and the
rest of "The profile" are in it too; the example leaves them out.

### Diff

`--coverage-base FILE`, `hirsel coverage merge --base FILE` and `hirsel coverage diff`
compare by site key.

- **`gained`** and **`lost`** list the keys reached in one profile and not the other.
- **`changed_functions`** lists each function whose `src` differs between the two. Its sites
  are left out of `gained`, `lost` and both `reached` counts, so an edit to the code under
  test is not reported as a change in coverage.
- **`base`** is the base's `selection.digest`, and **`selection_changed`** is true when the
  digests differ. The diff still prints, and the text report says `selection differs`.

## Recipe: checking a generator edit

A generator edit is worth keeping when it raises the reached count on a fixed seed set and
on a fresh one. Coverage is a guide here, never a keep criterion for a checked-in test.

**Sim seeds.** `--seeds N` runs seeds 0 to N-1. `--seed-base K` moves the range to K to
K+N-1, so the fresh set does not overlap the fixed one.

**Data seeds.** A `std.prop` property draws case `i` from `std.rand.new(c.seed, i)`. Its
data depends on `Config.seed` alone. `Config.sim_seed` moves only the worlds of task
properties ([prop](../core/std/api/prop.md#sim-seeds)). The runner grants the sim seed
through `Env` as `HIRSEL_TEST_SIM_SEED`. It cannot reach a `seed` written as a literal in the
test. So a property whose data the seed range should move reads the granted seed into
`seed`:

```hirsel unbuilt
@test
fn law_tiers_swept(e: Env, tasks: Tasks) -> Result[(), ()] waits {
    let mut c = std.prop.config()
    let s = std.sim.world.test_seed(e)
    c.seed = match s { Some(n) => n, None => 0 }
    c.sim_seed = s
    std.prop.check_tasks(tasks, c, tier_ops(), law_tiers)
}
```

- The test's grants must include `Env=HIRSEL_TEST_SIM_SEED`, in `hirsel.hcfg` or by
  `--grant`.
- A property without tasks sets `c.seed` only.
- Each test and seed has its own result and profile under [PROG-4](spec/programs.md#prog-4-tests).
- Without `--sim`, `test_seed` returns `None`, and the property keeps `seed = 0` as before.

Then:

```sh
hirsel test PKG --sim --seeds 32 --coverage-out before-fixed.json
hirsel test PKG --sim --seeds 32 --seed-base 1000000 --coverage-out before-fresh.json
# edit the generator
hirsel test PKG --sim --seeds 32 --coverage-base before-fixed.json
hirsel test PKG --sim --seeds 32 --seed-base 1000000 --coverage-base before-fresh.json
```

Keep the edit when both diffs show `reached` rising and no function in `changed_functions`
other than the generator's own. One process is one run, so all of a property's cases count
together.

## Seed campaigns

`core/tools/sim_campaign.py` builds each law's normal executable with `--coverage`, and the
manifest gives each law its group, its `.covmap` and the `hirsel` that built it. Coverage is
on for every campaign: it is a build option, and it costs about 1.015× run time. Each seed's
normal run, and no other run of it (the diagnostic rerun, the recording leg, the tape replay,
seed 0 and an earlier night's red), sets `HIRSEL_COVERAGE` to `<HEX>.<SEED>.raw`, with `HEX`
the map's stem, so every run has its own file and its map's stem begins its name. On Boat the
files land in the job's `coverage/`, which `run-batch` creates before any seed and the
dispatcher fetches back. After the batch, `tools/sim-campaign batch` merges one profile for
each law group with `hirsel coverage merge @LIST --map ...` into `RESULTS.coverage/GROUP.json`,
beside the `--results` file. A raw file with no `end` mark, or none at all, is left out of the
merge and counted on stderr as an unobserved run, since the merge cannot tell which seed it
was. A run killed after its header reads as failed. Coverage never changes the campaign's
exit status. The recording builds have no coverage, so tapes record and replay as before.
`tools/nightly-vopr.sh` merges each group's batch profiles into the night's `coverage/`.
Every law prepares with coverage. The nightly records preparation failures in `prepare.jsonl`
and sweeps the laws that produced both executables and a coverage map. The dated run keeps the
compiler reports under `prepared/`.
For a focused service check, pass `--law DEFINITION` to the nightly script for each law to
sweep. A focused sweep includes the seed canary and writes its own completion marker.
Seed 0 runs at preparation under `hirsel test` and is not in the campaign's profiles.

## Caching

- **Options.** `NativeOptions` gains `coverage`, the scope or none. The places that set the
  module's law-observation field set the coverage field from it.
- **Keys.** The native environment tuple gains the coverage scope, appended only when
  coverage is on. Object, release-part and executable keys already hash that tuple, so
  coverage objects and plain objects never collide, and they share one store. The request
  record's native tuple appends it the same way. The incremental link frame does not take
  it, so a coverage build links from scratch.
- **The edit loop is untouched.** A plain build's tuple has the bytes it has without the
  switch. Nothing it looks up or writes changes, and a `--coverage` run evicts nothing.
- **Installed std.** Std is out of scope unless given as source, so the release std's key
  does not take the field. A coverage run over an installed std compiles only the program.
- **Map fragments** are stored with each object, in the store that holds it, named by its
  identity. The link reads each object's fragment from that store: the program's store for a
  development object, the shared parts store for a release part. A fragment is written once.
  A release part's key takes its unit's fragment when coverage is on, since the part's bitcode
  names only the record ids and not the places the fragment gives its sites, so a reused part's
  fragment is always the current build's.
- **Release units.** A release unit's body is rebound to unit-relative anchors
  (`source@1/unit/<symbol>/<n>`) before the joined module is built, so the joined module
  cannot derive item-relative keys from it. The release path computes each unit's decisions
  from its materialized bodies (its root and its closures, whose anchors are rebound to the
  unit too), before binding, and carries them beside the unit by symbol and definition.
  Binding keeps the canonical block order but drops the anchor of a decision whose place has
  no source position, so a rebound body takes its decisions by block, not from its anchors.
  A body finds its unit from the first anchor that names one. A `core` body has no anchors
  after binding, because its failure sites are its caller's and its items have no native
  source positions. It takes the decisions of the unit its own instance roots, since a unit is
  carried by the symbol of its root's identity and every code variant of that root keeps the
  instance (`engines_agree_on_core_leaves`, run in the prog4 LLVM test).
  The returnable rewrite (`returnable::apply`) runs after binding and rebuilds each variant
  and root it makes with blocks of its own: a new block 0 for the dispatch, the source entry
  moved, and the block that holds a wait split into call, resume, check, park and continuation
  blocks. It declares, for each body it builds, the block that ends each source block, with that
  block's terminator and anchor (`coverage::Moved`, `Module::coverage_moved`, by function,
  kept only in a coverage build and never serialized), and a rebound body found there takes its
  source's decisions through that map. If any other pass changes a rebound body so that its
  block count or a decision's arms differ from the source's, the build stops with a coverage
  error naming the unit and the definition (`coverage::Mismatch`, `NativeStop::Coverage`),
  since a mismatch would misattribute flags. A reorder that keeps every decision's arm count at
  its index is not detected. The carried decisions join the unit's object key only when
  coverage is on. Unit memos are off under coverage.
- **Library coverage on release.** When the scope names `core` or `std`, the release std side
  is empty and the program's own release build lowers every unit, so each unit gets records.
- **Test passes.** [PROG-4](spec/programs.md#prog-4-tests) requires a recorded profile
  for a coverage pass. The reporting session places its item-relative observations in
  the current sources.

## Laws

Each law names the bug it catches, the harness it joins and its oracle. Cases go in the
named existing harnesses. None adds a new harness.

| law | bug it catches | harness | oracle |
|---|---|---|---|
| **Same observations** | a flag store moves a step-bound stop, a slice end, a `Capacity` value or output | the recording same-observation harness in `crates/hirsel-core-driver/src/recording_build_native.rs`, as one more build per engine and optimisation level. Its body prints what depends on the stop point: the iterations completed by a loop with a call in it before `bound steps n` stopped it, `Capacity.available` at a refusal after several admissions, and the output order of two tasks that each cross a slice end | the build without coverage |
| **Tape crosses** | the coverage build schedules differently | record the two-task body above on the plain recording build, and replay it on the coverage recording build; it must end `Sealed`, not `Diverged` | the recorded tape |
| **Identity** | the switch leaks into serialized IR or a revision | `crates/hirsel-core-driver/src/revision_native.rs` | `hirsel_code_revision` and test addresses of the plain build |
| **Engines agree** | a missed block copy on LLVM, or the engines ordering sites differently | the Known arms package in `crates/hirsel-test-runner/src/tests/native.rs`, and `core/tools/std_native.py --engines-agree` over the contract corpus: for each determined case, the sites reached on LLVM debug and LLVM release equal those reached on Cranelift | the other engine |
| **Known arms** | an arm index off by one, or an `if` without `else` reported from its join block | one package in `crates/hirsel-test-runner/src/tests/native.rs` with an `if` and no `else`, a three-arm `match` with one arm unreachable, and `&&` | keys derived by hand |
| **Killed run** | a profile lost when the runner kills a test | the timeout case in `crates/hirsel-test-runner/src/tests/native.rs` | the site before the hang is reached, and the run counts as failed |
| **Round trip** | a profile field lost or misread between writer and reader | `coverage_profiles_merge_read_back_and_refuse_conflicts` in `crates/hirsel-test-runner/src/tests/coverage_tool.rs`: two profiles merged, and the report read back; `coverage_tool_diffs_merges_and_reads_raw_files`: one profile through `hirsel coverage merge` | counts and bitsets worked by hand |
| **Refusal** | profiles of different sources or of another format merged | the same two laws: a run twice, a function's `src` changed, a site placed differently, an earlier profile and site map format, and two sources through the tool | the conflict, by hand |
| **Diff** | gained and lost swapped, or a changed function's sites counted | `coverage_tool_diffs_merges_and_reads_raw_files`: two sources whose covered arms differ by one arm each way | the arms, by hand |
| **Raw file offline** | a raw file read against the wrong map, or its header misread | the same law: a raw file written by hand, read against the build's `.covmap` | the run it records |
| **Reached by** | a run row lost from a raw-file merge, or a site credited to the wrong seed | `coverage_tool_diffs_merges_and_reads_raw_files` in `crates/hirsel-test-runner/src/tests/coverage_tool.rs`: two raw runs, seed 7 flagging `yes` and seed 8 `no` | the seeds, by hand |
| **Denominator** | an unreferenced function left out of the function total | the same law: six functions, of which one test reaches two and both reach five | the source's functions, by hand |
| **Others** | `+` and `-` swapped, or one test's own sites counted as the others' | `coverage_profiles_merge_read_back_and_refuse_conflicts`: t1 against t2 | the keys, by hand |
| **Shapes** | a `?`'s `if` test tagged as its error arm, or a `fail` arm missed | `coverage_tool_diffs_merges_and_reads_raw_files`: `return Error`, `small(s)?` read by an `if` with a `fail` arm, a `?` under `==`, and a `match` guard | the shapes, by hand |
| **Off is off** | a coverage object reused by a plain build | `crates/hirsel-test-runner/src/tests/native.rs`: after a `--coverage` run, the plain executable has no `hirsel_cov` section, and a plain pass is not served as a coverage pass | the section's absence |

Slice C3 runs "Same observations" and "Tape crosses" on Cranelift, LLVM debug and LLVM
release. "Engines agree" runs in the Known arms package, through the runner: each site of
its run on LLVM debug and on LLVM release is reached exactly when it is on Cranelift, and
Known arms' keys and places hold on all three. `core/tools/std_native.py --engines-agree`
runs the same comparison over every determined corpus case (no tasks, clock, network, exec,
Unix or granted calls, no argv or schedule); it reads the profile's `sites` rows, so it
follows the C4 profile format. It leaves out the sites whose reach depends on the map hash
seed, which the runtime draws per process: the arms of `core.map`'s bucket walks (`probe`,
`vacancy`, `reprobe_crowded`), which decide on group bits and 7-bit tags placed by the
seeded hash, and every site of `more_groups`, which a walk calls only past a group with no
empty lane. The walks' entries are compared. The sites of the `Crowded` path (`probe_staged`
and `put_absent` arms, `commit_crowded` and `promote`) also depend on the seed, but only
when eight groups are full; they stay compared, and a red there names this rule.
A red in any of them blocks a landing, since it means the coverage build is a different
build.
