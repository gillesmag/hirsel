# Law table and law lock

`hirsel test --laws` reports law strength. `hirsel laws write` and `--write-laws`
generate the lock, and `hirsel laws check` checks its static columns.

Version note (2026-11-24, verify-phase-spec-2034): first text. This document specifies the
2026-11-22 ratified item 3 (`hirsel.laws`, the verdict table that never rounds up) as
amended by the 2026-11-24 shortlist:

- **VP3.** The engine supplies the verdict strength and the runner reports it beside
  pass and fail.
- **VP4.** `sometimes` witnesses are explicit, and the runner flags vacuous runs.
- **Two checks.** Lock currency, which runs no tests, is separate from verdict strength.
- **`--locked`.** Its meaning is unchanged.
- **Locked bounds.** Only count bounds are locked.
- **`/// bug:`** stays prose.

These are out of scope:

- the `grounded` flag;
- any checkable `/// bug:` form or mutation strength column (VM2);
- any `Closed` or `prove` verdict (VM5, Phase 2);
- shared verdict receipts (§4);
- an expected-red registry.

Version note (2026-11-30, tigerstyle-reach-5118): this text reverses one exclusion and
replaces the row-writing rule. Specified here, not yet built:

- **Tripwire reach.** "Automatic reach counters at each assertion" was out of scope. The
  observer now counts every tripwire a test evaluates ("Tripwire reach"), the lock holds
  each production definition's unreached count, and a rise is red.
- **No `pending`.** `hirsel laws write` no longer drops a line's rows when its `src` or
  `sig` changes. A row changes only when a run observed its replacement.
- **The ratchet.** The nightly board writes the rows and counts that are not red and lands
  them on main ("The row commit"). The baseline is the lock in the tree being run, in place
  of the lock at the last complete board's commit.
- **Format 2.** `hirsel.laws 2` and `hirsel-laws-observation 3`. Format 1 is refused.

This document, like [recording](recording.md), is a tool contract and not part of the
language. Under R28 ([reserved](spec/reserved.md)), no row, lock line or baseline is an
input to acceptance, lowering, code identity, replay or any observable of
[SEM-8](spec/semantics.md#sem-8-determinism), and no program reads one. `check`, `build`
and `run` never read `hirsel.laws`. It is not part of any PROG-10 address or package
digest. Under R29 nothing here adds a cause kind: a failing law still raises `Fail(text)`,
and rows and comparisons are runner output, never failures.

## Two checks with two homes

| check | what it runs | cost | where its red goes |
|---|---|---|---|
| **Lock currency** (`hirsel laws check`) | the front end only; no test runs | a table comparison after checking, target under 1 s with a warm check cache | a policy red at land time, like a stale lock |
| **Verdict strength** (`hirsel test --laws`, `--laws-baseline`) | the tests | the tests' own cost | the lane's one test for the laws it touched, and the nightly board for the rest; a red is routed to an owner and is not a pre-push gate |

`hirsel test --locked` keeps its meaning: it requires a current workspace lock
([packages](spec/packages.md)). Nothing in this document adds to it.

Land lint builds the compiler from the tree being checked and calls
`core/tools/law_board.py check`. The board runs `hirsel laws check PKG --libraries core`
on every workspace member and fixture projection, including the composed
`*/vectors` packages, four packages at once. The compiler reuses static results by
content in the shared test pass store. Land lint bounds the board by its `--budget`; a
board stopped at the deadline leaves locks unchecked, which is never a pass. The nightly runs the same static check, runs the full ordinary
member suites against the lock in the tree, and ratchets it ("The row commit"). It then builds the pinned external library
revisions: for each exact Git binding of each cohort under `tools/pins/`, it fetches the
cohort with `--locked`, checks out the pinned commit and runs the member's `laws check`
and suite under `--frozen`, comparing rows with the lock that commit carries. A weaker
row there is a regression the candidate compiler caused. Per-package results under `laws/` retain
the `cached` or `executed` source of each verdict. The nightly rotates forced repeats
and runs fresh-seed exploration separately.

## Pass and fail are unchanged

[PROG-4](spec/programs.md#prog-4-tests) still decides whether a test passed:

- `Ok(())` passes;
- `Error(e)`, a failure or a run stop fails.

The **strength row** is a second column beside that outcome. A row never turns a failure
into a pass or a pass into a failure. It can make a comparison red, under
`--laws-baseline` only. Tripwire reach is a third column on the same terms.

## Observation

The runner learns how strong a law's evidence is by **observing the settled outcomes
of outermost std engine calls** in the test's run. It never asks the law what it found. A law's
match arms can still fail the test, which makes the law stricter, but they cannot raise
its row.

**Observed functions.** The observer identifies these by definition identity
([PROG-5](spec/programs.md#prog-5-code-identity)):

- `std.prop.search`, `check`, `all`, `check_tasks`, `check_corpus` and
  `check_tasks_corpus`;
- `std.prop.sometimes`;
- `std.model.explore`, `check`, `conforms` and `conforms_check`
  ([model](../core/std/api/model.md)).

When one engine call invokes another, for example `check` calling `search`, the observer
records the outermost outcome. Explicit `sometimes` witnesses count even inside an engine call.

**What is observed.** The observer reads the outcome when the engine settles it, on
return or, for a failing check, immediately before the engine raises its own failure:

- the outcome the function computed, with its counts;
- the configuration fields the outcome depends on: `Config.cases`, `max_choices`,
  `max_rejects` and `gen_steps`, or `Bounds.depth` and `states`;
- the `FailureClass` of a `Found` (`Returned`, a cause kind, `OutOfTime` or `Capacity`);
- for `sometimes`, the label and whether `cond` was true;
- for a tripwire, that it was evaluated and whether it held ("Tripwire reach").

Version note (2026-11-24, verify-observer-2037): specifies where a check that
raises a failure yields its typed outcome to the observer. The outcome is attributed
to the outermost check call.

**The observer changes nothing in the program.** The observer obeys CAP-9's rules for a
recording:

- it charges no limit, takes no step, and adds no event, poll or provider operation;
- it changes no delivery;
- nothing it receives is built in program space;
- when it fails, the run goes on unchanged and the row is `unobserved`.

Law observation is part of the recording build ([recording](recording.md)). It runs when
that build starts with `HIRSEL_LAWS=PATH`, with `HIRSEL_RECORD` set or not, and it writes
its rows to PATH. A build without the recording switch contains none of it, so a build
with laws off pays nothing, at compile time or run time. That keeps CAP-9's single build
switch. A test whose program reaches a foreign function has no recording build
([FFI-8](spec/foreign.md#ffi-8-a-program-that-reaches-foreign-code-is-never-recorded-replayed-or-reused)),
so its row is `unobserved (FFI-8)`.

**Provisional mechanism.** This mechanism must be built before the rest of 1.3 starts, as
build item V13-1. The item is accepted when:

- the rows match the returned outcomes on every `std.prop.all` and `search` case in
  `core/std/tests/prop.hirsel`;
- a law run with laws on and with laws off makes the same SEM-8 observations, checked in
  the existing recording same-observation harness.

**Fallback.** If the prototype cannot meet both conditions without changing the
signature or behaviour of `all`, 1.3 falls back as follows:

- laws keep their explicit match arms;
- `hirsel check` lints a wildcard or binding arm that returns `Ok` on an `AllOutcome`,
  `std.model.Outcome` or `Conformance`;
- the lock keeps only its static columns.

That fallback needs its own spec amendment before it is built.

## Tripwire reach

A **tripwire** is a check that production code wrote to stop a run whose state is wrong.
The observer counts each evaluation of one, so that the runner can say which tripwires a
suite reaches and which it never does. An unreached tripwire guards a path no law runs.

**Kinds.** The list is closed:

| kind | the site | evaluated when | held when |
|---|---|---|---|
| `assert` | a call of core's `assert` | the call runs | its condition is true |
| `unwrap` | a call that names `option.unwrap` or `result.unwrap` | the call runs | not recorded |
| `fail` | a source decision ([coverage](coverage.md#sites)) with an arm whose first anchored position is inside a call of `fail` | the decision is tested | the other arm is taken |

- A `fail` decision is one site however many of its arms fail. A `fail` that no decision
  leads straight into is not a tripwire: it is reached exactly when it raises.
- A tripwire called through a function value is not a site, as its failure names the call
  through the value ([FAIL-2](spec/failure.md#fail-2-causes)).
- The checks the language makes itself (`Overflow`, `Bounds`, `Division`, `Capacity`,
  `OutOfTime`, `Stack`) are not tripwires. Whether their code runs is
  [coverage](coverage.md).
- A compile-time assertion (`const _`) has no run to observe.
- A core function added later that raises on its caller's broken invariant joins this
  list in the change that adds it.

**Sites come from checked source.** One enumerator returns a checked item's tripwires in
source order. The front end and the lowering both call it. So a function that no test
references, and that is therefore never lowered, still has its sites, and they read as
unreached.

**Site keys.** `PATH#KINDN`: `PATH` is the full definition path of the source item that
holds the site, and `N` numbers the sites of that kind in that item, from 1, in source
order. Example: `store@1/tiered/compact#assert3`. A key belongs to the item. Every
instance of a generic function and every code variant of a body counts into the same
site. An edit outside the item leaves its keys unchanged. An edit inside it may renumber
them, which is why no key is ever locked ("The lock file").

**Counting.** In a law-observing build, each tripwire calls the observer before its
failure edge, so an evaluation that fails is counted. The observer keeps two saturating
counters for each site, `hits` and `fails`, in a table sized at process entry from the
build's site list. The call takes no lock and allocates nothing. Adding is commutative,
so the counts do not depend on task order or on `-j`.

- A site is **reached** in a run when `hits` is above 0. Only that can make a comparison
  red. The counts are reported and never locked.
- `fails` is above 0 in a passing test only where an
  [`isolate`](spec/failure.md#fail-16-isolation) caught the failure.
- The observation file lists every site of every lowered definition, so a site with no
  hit is a line and not an absence.

The call obeys the observer's rules below. It also changes no checked IR, body hash,
PROG-5 identity or step plan, so it is legal where the program may not allocate.

**Scope.** A package's reach covers the tripwires of its own production definitions:
those in its source that are not test-source definitions, the split `src` and `sig` use.
A tripwire in test source is the law's own check and is not counted. A tripwire in
another package belongs to that package's suite and lock. The run still reports the
outside sites it reached, so the board can say that a tripwire its own suite misses is
reached from another.

**Suite reach.** A site is reached by a full run when any test of the run reached it. A
test that failed still counts for what it evaluated. A test whose row is
`unobserved (FFI-8)` contributes nothing. When any other test of the run is `unobserved`,
the package's reach is `unobserved`: it is reported, never red and never written.

## Rows

A row describes one **call site**: the observed function, the definition whose body holds
the call, and the call's ordinal among that definition's calls to that function, in source
order. The definition may be a test, a test-source helper or a production function. A
helper called from several tests gives one site per test, since rows are kept per test. Calls from one site, from any task, are aggregated by
commutative operations:

- the class is the weakest class observed (below);
- the numbers are those of the weakest observation, ties broken by the smaller numbers;
- `sometimes` counts are summed.

So a row never depends on the order in which tasks complete
([CONC-10](spec/tasks.md#conc-10-event-order)).

Classes, weakest first, for each family:

| family | classes |
|---|---|
| sampled (`search`, `check`, `check_tasks`, corpus variants) | `falsified` < `gave up (cases, rejected)` < `vacuous` (`Passed(0)`) < `sampled (cases)` |
| exhaustive (`all`) | `falsified` < `unbounded (at)` < `vacuous` (`Held(0, d)`) < `truncated (run, discarded; bound)` < `held (run, discarded)` |
| model (`explore`, `check`) | `failed (kind, depth)` < `to depth (k; limit)` < `closed (states, edges, depth)` |
| conformance (`conforms`, `conforms_check`) | `diverged (entry)` < `incomplete (entry; limit)` < `conforms (entries)` |

**Vacuous runs.**

- A run that checked no case is `vacuous`, never `held` or `sampled`. That covers
  `Held(0, d)` with every path discarded, and `Passed(0)`.
- A `std.model` walk cannot be vacuous, because `init` is never empty and every model has
  a `sometimes`.

A swallowed result shows in its row. A law with a catch-all arm, `_ => Ok(())`, that
receives `Truncated` passes, but its row is `truncated`. A law that never reaches its
engine call has no row at that site.

**Bound and source.** Every row except `held`, `closed` and `conforms` prints the bound
that stopped it and the field it came from: `cases=512`, `max_choices`, `gen_steps`,
`depth=6` or `states=10000`.

**Bounds that differ per build (MEM-30 Q1).** A row whose class was caused by a step or
byte bound is a fact about one build. It is printed with `(per build)`, written to the
lock without numbers, and never compared across builds. These rows are per build:

- `truncated` by `gen_steps`;
- `falsified` with class `OutOfTime` or `Capacity`;
- a model `failed` of kind `Handler`.

`truncated` by `max_choices` cannot be told apart from `gen_steps` by the returned
`Truncated(run, discarded)` alone. Both leave `run + discarded < cases`, so both are
per build. Every other row is a count row: the same on every engine, and lockable.

**Witnesses.** `pub fn sometimes(label: String, cond: bool) -> bool` in `std.prop` returns
`cond` unchanged. It is ordinary code: its call is the same in every build and costs one
step in every build. The observer counts, per test and label, the calls where `cond` was
true. A law opts in by calling it, and `sometimes` is never required in `std.prop`. A test
with no `sometimes` shows `no witness declared`, which is not red. A witness records a
situation the law names. Tripwire reach records a place, with no label and no opt-in.
They are separate observations, and neither stands in for the other. A `std.model` model
declares its own `sometimes`, which are required there, and they appear in its row as
`witnessed`.

**Reused passes.** A pass reused under PROG-4 has no run to observe. Under `--laws`, the
runner reuses a pass only when the pass was recorded with its rows and its tripwire
counts, and then it reports both. A row is as deterministic as the pass: same program, same configuration, same
build. Otherwise the test is executed.

## Output

`hirsel test --laws` reports the strength of each test and shows its observed rows.

```text
pass executed local/app@1/tests/law_addition_commutes sampled (2.900 ms)
  search  law_addition_commutes#1  sampled (100 cases; cases=100)
  no witness declared
  reach 14 tripwires
pass executed local/app@1/tests/simulated_network_round_trip none (1.577 ms)
  no witness declared
  reach 3 tripwires
reach  local/app@1  tripwires 212/260   9 definitions with unreached
  local/app@1/ledger/post  2 of 7 unreached (lock 2)
    local/app@1/ledger/post#assert3   ledger.hirsel:88:5
    local/app@1/ledger/post#unwrap1   ledger.hirsel:93:17   reached from store@1
```

The test's strength is its weakest row, with `none` when it has no rows. `--json` adds a
`laws` array per test, where each element has `callee`, `site`, `class`, `numbers`,
`bound`, `per_build` and `witnessed`.

A test's `reach` line counts the tripwires of the package that it reached. The package
section follows the tests of a full run only, since a narrowed run cannot say what the
suite misses. It lists each definition that has unreached tripwires, most unreached
first and then by path, with its lock count and its unreached sites. The text shows 20
definitions and then the count left. `reached from` is added by the board, which has the
other packages' runs.

`--json` gives each test a `reach` count and adds one top-level `reach` object:

- `package`, and `tripwires` as `{reached, total}`;
- `sites`: for each site of the package its `site`, `kind`, `definition`, `file`, `line`,
  `col`, the number of `tests` that reached it, and `hits` and `fails` summed over the
  run;
- `definitions`: for each definition with unreached tripwires its `total`, its
  `unreached` keys and its `locked` count;
- `reached_outside`: the keys of tripwires in other packages given as source that this
  run reached;
- `unobserved`: the reason, when the package's reach is `unobserved`.

Version note (2026-11-24, verify-observer-2037): implements call-site rows, JSON output
and pass reuse with recorded observations.

## The lock file

`hirsel.laws` sits beside each package's `hirsel.hcfg`. Its first line is
`hirsel.laws 2`. After it comes one line per `@test` and one line per production
definition that has unreached tripwires, all sorted bytewise by full definition path.
With one sorted line per definition, two lanes that touch different definitions merge as
text. A reader refuses any other first line; there is no reader for format 1.

```text
hirsel.laws 2
store@1/tests/search_space src=1f0c3a9e5b7d2c41 sig=88a1e0f3c2b4d6a7 run=0b9c8d7e6f5a4b3c bug=5e2d… oracle=- rows=all#1:held:512/0;sometimes:hit_limit
store@1/tiered/compact unreached=2
```

A line has **static** fields, which follow from the source, and one **observed** field,
which only a run can give: `rows` on a test line and `unreached` on a definition line.

Fields of a test line:

- **`src`.** The first 8 bytes, in hex, of SHA-256 over every test-source definition
  reachable from the test without passing through a production definition. Each
  contributes its full path and its source bytes without doc comments, in path order.
- **`sig`.** The same, over the PROG-5 identity and checked signature digest of each
  production definition those definitions name directly, in path order.
  A contextual constructor contributes the type selected by checking its use.
  A constructor that cannot be resolved refuses the lock calculation.
- **`run`.** The same, over the test's effective run configuration from `hirsel.hcfg`:
  root limit, grants, directories and environment values.
- **`bug` and `oracle`.** The same, over the text of the test's `/// bug:` and
  `/// oracle:` doc-comment lines, or `-` when the test has none. They are prose. Nothing
  parses them further.
- **`rows`.** The count rows, as `callee#ordinal:class:numbers`. A per-build row is
  written `callee#ordinal:class:per-build`. `sometimes:LABEL` lists each label with a
  nonzero count, and its count is not locked. `-` means the test ran and has none.
  `unobserved` means no run has written this line yet.

A definition line has no static field. Its `unreached=K` is the number of the
definition's tripwires that the package's suite did not reach, and `K` is at least 1. A
definition with no such line has none unreached. The lock holds the count and no site
key: the count survives an edit that renumbers the definition's sites, and the report
names the sites. The definition lines together are the package's **tripwire debt**, the
list of checks no law of the package reaches.

Each `src` and `sig` input is framed by its length in eight little-endian bytes.
`run` hashes the canonical JSON tuple of the limit, grant mask, network grants,
credentials, environment selection, directories, foreign grants and exec grants.
A call in a helper uses `callee@DEFINITION#ordinal` to keep sites in different
definitions distinct. A falsified row records its failure class as `falsified/KIND`.

**Commands.**

- **`hirsel laws write PKG`** recomputes `src`, `sig`, `run`, `bug` and `oracle` and adds
  or removes lines for added and removed tests. It runs no test and never changes an
  observed field: a test whose `src` or `sig` changed keeps its `rows`, which stay the
  baseline the edited test is compared with. A new test line gets `rows=unobserved`. It
  removes a definition line whose definition is gone or holds no tripwire.
- **`hirsel test PKG --laws --write-laws`** is **acceptance**. It runs the tests and
  rewrites the `rows` of every test it ran, weaker or not. Other test lines are left
  alone, so a filtered run rewrites only its own lines. A full run also rewrites every
  definition line from the suite's reach, unless that reach is `unobserved`. A narrowed
  run leaves the definition lines alone.
- **`hirsel test PKG --laws-baseline FILE --write-laws`** is the **ratchet**. It compares
  as `--laws-baseline` does and then writes only what is not red: the `rows` of each test
  that passed with no red row, and each definition line whose count fell, removing it at
  0. It never writes a weaker row, never raises a count and never adds a definition
  line. It exits as the comparison does.
- **`hirsel laws check PKG`** is lock currency. It exits 1 if `hirsel laws write` would
  change any line. Observed fields are never compared here.
- **`hirsel laws diff OLD NEW`** reads two lock files and prints each line of NEW that
  would be red against OLD under "Baseline comparison", then each definition line NEW
  gained. It exits 1 when it prints any line. It runs nothing and needs no source.

**Who changes an observed field.** Two writers, and no other:

- the board's ratchet, which can only keep or strengthen it;
- a lane's acceptance, in the lane's own commit, where the weaker row or the larger count
  is in the diff under the name of the change that caused it.

A lane that only edits code runs `hirsel laws write`, as before, and its observed fields
stay as they were. A lane that means to weaken a law, rename a witness, move an engine
call or leave a new tripwire unreached accepts that with `--write-laws`. Until it does,
the nightly is red on that line.

## The row commit

The nightly board keeps the observed fields current on main. No lane, land step or hook
runs tests to do it.

1. **Run.** For commit `C`, the board runs each package's full suite as the ratchet,
   with `C`'s own lock as FILE. That yields the night's reds and a ratcheted lock for
   the package.
2. **Apply.** When the night's law jobs have ended, the board takes main's head `H` and
   applies each ratcheted lock to it one line at a time. A line's observed field is
   replaced by the ratcheted one only when `H` still holds the value `C` held for it.
   A definition line the ratchet removed is removed on the same condition. Where `H`
   differs from `C`, a lane accepted something after `C`, and `H` stands. Static fields
   and the set of test lines are always `H`'s.
3. **Land.** The board pushes one commit that changes observed fields in `hirsel.laws`
   files and nothing else, so lock currency at `H` is unaffected. If main moved, it
   applies again at the new head and pushes again.

A package whose run did not finish contributes nothing that night, and its lines keep
their values. A night with reds still lands the lines that are not red. So the lock on
main holds, for every line, the strongest evidence a board has observed since the last
acceptance, and it stays populated as main moves: an edit changes static fields only,
and the row it leaves behind is the baseline for the next night.

**Accepted weakenings.** The board also runs `hirsel laws diff` from the lock at its
previous row commit to the lock at `C`. Each line it prints is a weakening that a lane
accepted in between. The board lists them with the commit that changed each line. That
list is a report for the law's owner and is never red.

**The first run.** A lock written under format 1 is regenerated by `hirsel laws write`,
which gives every test line `rows=unobserved` and no definition line. The first board
run after that is an acceptance of every package, landed as one commit: it records the
rows main has and the tripwire debt main starts with. Every later run is the ratchet.

## Baseline comparison

`hirsel test PKG --laws-baseline FILE` implies `--laws` and compares each observed row with
the line for the same test and site in FILE.

FILE is a `hirsel.laws`. The nightly board gives the lock of the commit it runs, the
tree's own file. A lane checking its change before it pushes gives the same file.

Version note (2026-11-24, verify-observer-2037): Sam confirmed that `hirsel.laws`
is an ordinary generated lock file. The nightly uses the last complete board's
commit on main as its comparison point.

Version note (2026-11-30, tigerstyle-reach-5118): the comparison point is now the lock
in the tree being run. The earlier point could not work once rows were written: a lane
that weakened a law on purpose had no way to move a baseline held at an older commit,
and the board moved it only on a night with no red. The lock stays an ordinary generated
file. What the earlier point was for, seeing what weakened since the last board, is the
board's "Accepted weakenings" list.

A row is **red** when:

- **Weaker class.** Its class is weaker than the baseline's in the family order.
- **Fewer numbers.** It has the same class and a smaller count: `run` for `held`, cases
  for `sampled`, states for `closed`, entries for `conforms`, or `k` for `to depth`.
- **Negative row changed.** The baseline's class is a negative one: `falsified`,
  `failed` or `diverged`, from a law that asserts its own counterexample. Any change of
  class or kind is red.
- **Witness lost.** A `sometimes` label in the baseline is missing or has count 0.
- **Site missing.** A baseline site is missing, or the test is missing.
- **Per-build row.** The baseline holds a count row and the run produced a per-build row
  instead.

A definition is **red** when:

- **Tripwire unreached.** The suite left more of its tripwires unreached than its
  `unreached` in FILE, or left any unreached when FILE has no line for it. The red names
  every unreached site of the definition, since the lock does not say which are new.

A baseline per-build row is satisfied by any row except a negative one. A test line with
`rows=unobserved` has nothing to compare, and its test is not red. A stronger row and a
smaller count pass the comparison. Tripwire reach is a fact of the build that ran, so
the board compares it on its one law build.

**Narrowed runs are refused.** `--laws-baseline` refuses `--filter`, `--exact`, `--seed`, `--sim`,
`--seeds`, `--property-corpus` and `--replay` with
`test: --laws-baseline compares a full run; drop OPTION`, and exits 2 as any refused
argument does. A focused run uses `--laws` and
reports its subset. It cannot certify the full inventory.

The comparison prints each red row with the baseline beside it and exits 1 when any row is
red. A failing test still fails as PROG-4 says.

## Laws for this phase

Each law's expected value is derived by hand from the `std.prop` text and this document.
Cases go in `crates/hirsel-core-driver/src/test_run_native.rs`, the package-law harness
that already runs `hirsel test` on small packages.

| # | Package test | Expected row | Bug it catches |
|---|---|---|---|
| L1 | `all(c, u64_in(0, 9), ok)` with `cases = 5`, arm `_ => Ok(())` | test `ok`, row `truncated (run 5, discarded 0; cases=5)` | a catch-all arm passing as `held` |
| L2 | `all(c, filter(u64_in(0, 3), never), ok)`, arm `Held(_, _) => Ok(())` | `vacuous (Held(0, 4))` | an all-discarded run reported as `held` |
| L3 | `all(c, u64_in(0, 9), ok)` with `cases = 100`, and again with `cases = 10` | `held (run 10, discarded 0)` both times (prop: reaching the case limit on the final leaf still returns `Held`) | a wrong count, or the final leaf at the limit reported as `truncated` |
| L4 | L3, baseline `held 10/0`, then the generator narrowed to `u64_in(0, 4)` | `--laws-baseline` red: `held 5/0` below `held 10/0` | a narrowed law staying green |
| L5 | a test calling `sometimes("big", x > 100)` over `u64_in(0, 9)` | `sometimes big 0`; red against a baseline whose line lists `sometimes:big` | a lost witness staying green |
| L6 | L3 under `--laws-baseline` with `--filter x` | refused, exit 2 | a filtered run certifying the inventory |
| L7 | L3 run twice, the second time reused | the reused row equals the executed row | reuse dropping the row |
| L8 | `check_tasks` law with 4 cases, each case spawning one task that calls `sometimes("t", true)` once | `sometimes t 4` on every `-j`, under the same build | a row depending on task completion order |
| L9 | `hirsel laws check` after editing one test body | exit 1, naming that test's `src` | lock currency missing a body change |

### Laws for tripwire reach and the ratchet

These go in the same harness, with expected values derived by hand from this document.
L16 goes in the recording same-observation harness that V13-1 names. Until core has
`assert`, a case written with it uses `option.unwrap`, and the kind in its key changes
with it.

| # | Package test | Expected | Bug it catches |
|---|---|---|---|
| L10 | `f` holds `assert(x < 10)` and is called 3 times; `g` holds one `option.unwrap` and no test names it | `f#assert1` hits 3; `g#unwrap1` listed unreached; `tripwires 1/2` | a never-lowered function's tripwire missing from the total |
| L11 | one generic `id_checked[T]` with one `assert`, called once at `u64` and once at `String` | one site, hits 2 | a site for each instance |
| L12 | `if n > 3 { fail("big") }` run with `n = 1`, then with `n = 9` under `isolate`, in a passing test | `#fail1` hits 2, fails 1 | a `fail` decision counted only when it fires, or an isolated failure dropping the count |
| L13 | L10 under `--laws-baseline`, FILE with no line for `g`, then FILE with `g unreached=1` | red `tripwire unreached` naming `g#unwrap1`; then not red | a new unreached tripwire staying green |
| L14 | FILE holds `g unreached=1` and `held 10/0` for the law of L4; a test now calls `g`, and the L4 law is narrowed; run the ratchet | `g`'s line removed, the L4 line still `held 10/0`, exit 1 | the ratchet writing a weaker row over its baseline |
| L15 | `hirsel laws write` after editing a test body whose line holds `rows=all#1:held:10/0` | `src` changed, `rows` byte-equal | an edit erasing the baseline, which left every row `pending` |
| L16 | a law with tripwires run with laws on and with laws off | the same SEM-8 observations, step counts included | the reach call taking a step, a charge or an admission |
| L17 | 4 tasks each evaluate one `assert` once, at `-j1` and `-j4` | hits 4 both times | a lost update between workers |
| L18 | `hirsel laws diff` from a lock with `held 10/0` to one with `held 5/0` and a new `unreached=1` line | both lines printed, exit 1 | an accepted weakening missing from the board's list |
