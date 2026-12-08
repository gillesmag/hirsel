# Law table

`hirsel test --laws` reports law strength and tripwire reach.

Version note (2026-11-24, verify-phase-spec-2034): first text. This document specifies the
2026-11-22 ratified item 3 (the verdict table that never rounds up) as amended by the
2026-11-24 shortlist:

- **VP3.** The engine supplies the verdict strength and the runner reports it beside
  pass and fail.
- **VP4.** `sometimes` witnesses are explicit, and the runner flags vacuous runs.
- **`--locked`.** Its meaning is unchanged.
- **`/// bug:`** stays prose.

These are out of scope:

- the `grounded` flag;
- any checkable `/// bug:` form or mutation strength column (VM2);
- an expected-red registry.

Version note (2026-11-30, tigerstyle-reach-5118): "Automatic reach counters at each
assertion" was out of scope. The observer now counts every tripwire a test evaluates
("Tripwire reach").

Version note (2026-12-07, content-addressed-verification): `Exhaustive`, `Proved`,
and `RefutedExpected` verdicts and shared signed verdict receipts were previously out
of scope. Cached `Exhaustive`, `Proved`, and `RefutedExpected` verdicts (stored as
signed `VerdictRecord` receipts under `host:` and `tool:` domains and read or
published via `hirsel test` and `hirsel cache verdict get/put`) are now recognized as
verification-gate inputs. Under R28, cached verdicts and receipts remain strictly tool
evidence: they have no effect on language acceptance, lowering, replay, or `PROG-10`
identity.

This document, like [recording](recording.md), is a tool contract and not part of the
language. Under R28 ([reserved](spec/reserved.md)), no row or reach count is an
input to acceptance, lowering, code identity, replay or any observable of
[SEM-8](spec/semantics.md#sem-8-determinism), and no program reads one. No row is part of
any PROG-10 address or package digest, and nothing in the source tree records one. Under R29 nothing here adds a cause kind: a failing law still raises `Fail(text)`,
and rows and comparisons are runner output, never failures.

## Where results go

| check | what it runs | cost | where its red goes |
|---|---|---|---|
| **Verdict strength and reach** (`hirsel test --laws`) | the tests, in the law build | the tests' own cost; nothing outside a law build | the lane's one test for the laws it touched, and the nightly board for the rest; a red is routed to an owner and is not a pre-push gate |

`hirsel test --locked` keeps its meaning: it requires a current workspace lock
([packages](spec/packages.md)). Nothing in this document adds to it.

The nightly board (`core/tools/law_board.py nightly`, run by the perf board) runs every
workspace member's full suite with `--laws`, then builds the pinned external library
revisions: for each exact Git binding of each cohort member (`core/programs/realtime_cohort`), it
fetches the cohort with `--locked`, checks out the pinned commit and runs the member's suite under
`--frozen`. Per-package results under `laws/` retain the `cached` or `executed` source of
each verdict. The nightly rotates forced repeats and runs fresh-seed exploration
separately.

The board keeps each night's rows, witness counts and reach in its own history database,
never in the source tree. It compares a night with the board's earlier nights and flags in
`CURRENT-BOARD.md`:

- a drop in a package's law count, or a row weaker than the same site's row before
  ("Rows");
- a `sometimes` label that was witnessed before and is not now;
- a tripwire that was reached before and is not now, or a rise in a package's unreached
  tripwires.

## Pass and fail are unchanged

[PROG-4](spec/programs.md#prog-4-tests) still decides whether a test passed:

- `Ok(())` passes;
- `Error(e)`, a failure or a run stop fails.

The **strength row** is a second column beside that outcome. A row never turns a failure
into a pass or a pass into a failure. Tripwire reach is a third column on the same terms.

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
  ([model](../core/std/api/model.md));
- [`std.sim.world.campaign`](../core/std/api/sim/world.md).

When one engine call invokes another, for example `check` calling `search`, the observer
records the outermost outcome. Explicit `sometimes` witnesses count even inside an engine call.

**What is observed.** The observer reads the outcome when the engine settles it, on
return or, for a failing check, immediately before the engine raises its own failure:

- the outcome the function computed, with its counts;
- the configuration fields the outcome depends on: `Config.cases`, `max_choices`,
  `max_rejects` and `gen_steps` for properties, `Bounds.depth` and `states` for models,
  and `CampaignConfig.cases`, `max_features` and `max_draws` for campaigns;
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

A test whose rows `--laws` asked for fails when they cannot be observed. Law sites the
runner cannot resolve, or an observation file it cannot attach, stop the run (`stopped`).
A run that writes no observation, or one the runner cannot read, fails with kind
`unobserved` and the cause as `detail` ([test failures](spec/cli.md#test-failures)). A
site the run never reached is not `unobserved`: it is absent from an observed row set.
Only FFI-8's `unobserved (FFI-8)` passes without rows.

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
  `std.model.Outcome` or `Conformance`.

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
| `loop` | the `limit` of a limited `loop` or `while` ([LANG-16](spec/language.md#lang-16-loops)) | a run of the loop enters its body | not recorded; the site keeps its high-water count instead |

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
them, so the board compares a definition's unreached count, never its keys.

**Counting.** In a law-observing build, each tripwire calls the observer before its
failure edge, so an evaluation that fails is counted. The observer keeps two saturating
counters for each site, `hits` and `fails`, in a table sized at process entry from the
build's site list. The call takes no lock and allocates nothing. Adding and taking a
maximum are commutative, so the counts do not depend on task order or on `-j`.

- A site is **reached** in a run when `hits` is above 0. Only that is compared across
  nights. The counts are reported.
- `fails` is above 0 in a passing test only where an
  [`isolate`](spec/failure.md#fail-16-isolation) caught the failure.
- A `loop` site counts a hit for each run of the loop that enters its body, and keeps
  the most body entries one run made in place of `fails`. The entry the limit refuses
  counts, so a run that hit its limit reads one above it: `limit 4` refused shows 5.
  The count is taken at every entry, so it holds however the run then leaves: by its
  condition, `break`, `return`, a failure in the body or the limit. A loop whose
  condition is false at the first test is not reached.
- The observation file lists every site of every lowered definition, so a site with no
  hit is a line and not an absence.

The call obeys the observer's rules below. It also changes no checked IR, body hash,
PROG-5 identity or step plan, so it is legal where the program may not allocate.

**Scope.** A package's reach covers the tripwires of its own production definitions:
those in its source that are not test-source definitions, the split `src` and `sig` use.
A tripwire in test source is the law's own check and is not counted. A tripwire in
another package belongs to that package's suite. The run still reports the
outside sites it reached, so the board can say that a tripwire its own suite misses is
reached from another.

**Suite reach.** A site is reached by a full run when any test of the run reached it. A
test that failed still counts for what it evaluated. A test whose row is
`unobserved (FFI-8)` contributes nothing. When any other test of the run is `unobserved`,
the package's reach is `unobserved`: it is reported and never compared.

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
| script campaign (`sim.world.campaign`) | `falsified` < `vacuous` < `saturated` < `sampled` |

A campaign row carries `[cases, features, dropped_draws]` in `numbers`.
A falsified case takes precedence over saturation. A saturated row names each limit that
dropped draws or excluded a new feature.

**Vacuous runs.**

- A run that checked no case is `vacuous`, never `held` or `sampled`. That covers
  `Held(0, d)` with every path discarded, and `Passed(0)`.
- A `std.model` walk cannot be vacuous, because `init` is never empty and every model has
  a state witness (`sometimes`) or a transition witness (`sometimes_step`).

A swallowed result shows in its row. A law with a catch-all arm, `_ => Ok(())`, that
receives `Truncated` passes, but its row is `truncated`. A law that never reaches its
engine call has no row at that site.

**Bound and source.** Every row except `held`, `closed` and `conforms` prints the bound
that stopped it and the field it came from: `cases=512`, `max_choices`, `gen_steps`,
`depth=6` or `states=10000`.

**Bounds that differ per build (MEM-30 Q1).** A row whose class was caused by a step or
byte bound is a fact about one build. It is printed with `(per build)` and its numbers are
never compared across builds. These rows are per build:

- `truncated` by `gen_steps`;
- `falsified` with class `OutOfTime` or `Capacity`;
- a model `failed` of kind `Handler`.

`truncated` by `max_choices` cannot be told apart from `gen_steps` by the returned
`Truncated(run, discarded)` alone. Both leave `run + discarded < cases`, so both are
per build. Every other row is a count row: the same on every engine, and comparable.

**Witnesses.** `pub fn sometimes(label: String, cond: bool) -> bool` in `std.prop` returns
`cond` unchanged. It is ordinary code: its call is the same in every build and costs one
step in every build. The observer counts, per test and label, the calls where `cond` was
true. A law opts in by calling it, and `sometimes` is never required in `std.prop`. A test
with no `sometimes` shows `no witness declared`, which is not red. A witness records a
situation the law names. Tripwire reach records a place, with no label and no opt-in.
They are separate observations, and neither stands in for the other. A `std.model` model
must declare at least one state or transition witness. Their counts appear in its row as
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
  local/app@1/ledger/post  2 of 7 unreached
    local/app@1/ledger/post#assert3   ledger.hirsel:88:5
    local/app@1/ledger/post#unwrap1   ledger.hirsel:93:17   reached from store@1
```

The test's strength is its weakest row, with `none` when it has no rows. `--json` adds a
`laws` array per test, where each element has `callee`, `site`, `class`, `numbers`,
`bound`, `per_build` and `witnessed`.

A test's `reach` line counts the tripwires of the package that it reached. The package
section follows the tests of a full run only, since a narrowed run cannot say what the
suite misses. It lists each definition that has unreached tripwires, most unreached
first and then by path, with its unreached sites. The text shows 20
definitions and then the count left. `reached from` is added by the board, which has the
other packages' runs.

`--json` gives each test a `reach` count and adds one top-level `reach` object:

- `package`, and `tripwires` as `{reached, total}`;
- `sites`: for each site of the package its `site`, `kind`, `definition`, `file`, `line`,
  `col`, the number of `tests` that reached it, and `hits` and `fails` summed over the
  run. A `loop` site gives `high_water`, the most over the run, in place of `fails`.
  An `unwrap` site reports hits only;
- `definitions`: for each definition with unreached tripwires its `total` and its
  `unreached` keys;
- `reached_outside`: the keys of tripwires in other packages given as source that this
  run reached;
- `unobserved`: the reason, when the package's reach is `unobserved`.

Version note (2026-11-24, verify-observer-2037): implements call-site rows, JSON output
and pass reuse with recorded observations.

## Comparing nights

The board compares a row with the row for the same test and site on its last complete
night. A row is **weaker** when:

- **Weaker class.** Its class is weaker than the earlier one in the family order.
- **Fewer numbers.** It has the same class and a smaller count: `run` for `held`, cases
  for `sampled`, states for `closed`, entries for `conforms`, or `k` for `to depth`.
- **Negative row changed.** The earlier class is a negative one: `falsified`, `failed` or
  `diverged`, from a law that asserts its own counterexample. Any change of class or kind
  counts.
- **Witness lost.** A `sometimes` label is missing or has count 0.
- **Site missing.** An earlier site is missing, or the test is missing.
- **Per-build row.** The earlier row is a count row and the run produced a per-build row
  instead.

An earlier per-build row is satisfied by any row except a negative one. A stronger row
and a smaller unreached count are not flagged. Tripwire reach is a fact of the build that
ran, so the board compares it on its one law build. A narrowed run cannot say what the
suite misses, so the board compares full runs only.

## Laws for this phase

Each law's expected value is derived by hand from the `std.prop` text and this document.
Cases go in `crates/hirsel-core-driver/src/test_run_native.rs`, the package-law harness
that already runs `hirsel test` on small packages.

| # | Package test | Expected row | Bug it catches |
|---|---|---|---|
| L1 | `all(c, u64_in(0, 9), ok)` with `cases = 5`, arm `_ => Ok(())` | test `ok`, row `truncated (run 5, discarded 0; cases=5)` | a catch-all arm passing as `held` |
| L2 | `all(c, filter(u64_in(0, 3), never), ok)`, arm `Held(_, _) => Ok(())` | `vacuous (Held(0, 4))` | an all-discarded run reported as `held` |
| L3 | `all(c, u64_in(0, 9), ok)` with `cases = 100`, and again with `cases = 10` | `held (run 10, discarded 0)` both times (prop: reaching the case limit on the final leaf still returns `Held`) | a wrong count, or the final leaf at the limit reported as `truncated` |
| L5 | a test calling `sometimes("big", x > 100)` over `u64_in(0, 9)` | `sometimes big 0` | a lost witness reported as witnessed |
| L7 | L3 run twice, the second time reused | the reused row equals the executed row | reuse dropping the row |
| L8 | `check_tasks` law with 4 cases, each case spawning one task that calls `sometimes("t", true)` once | `sometimes t 4` on every `-j`, under the same build | a row depending on task completion order |

### Laws for tripwire reach

These go in the same harness, with expected values derived by hand from this document.
L16 goes in the recording same-observation harness that V13-1 names. Until core has
`assert`, a case written with it uses `option.unwrap`, and the kind in its key changes
with it.

| # | Package test | Expected | Bug it catches |
|---|---|---|---|
| L10 | `f` holds `assert(x < 10)` and is called 3 times; `g` holds one `option.unwrap` and no test names it | `f#assert1` hits 3; `g#unwrap1` listed unreached; `tripwires 1/2` | a never-lowered function's tripwire missing from the total |
| L11 | one generic `id_checked[T]` with one `assert`, called once at `u64` and once at `String` | one site, hits 2 | a site for each instance |
| L12 | `if n > 3 { fail("big") }` run with `n = 1`, then with `n = 9` under `isolate`, in a passing test | `#fail1` hits 2, fails 1 | a `fail` decision counted only when it fires, or an isolated failure dropping the count |
| L16 | a law with tripwires run with laws on and with laws off | the same SEM-8 observations, step counts included | the reach call taking a step, a charge or an admission |
| L17 | 4 tasks each evaluate one `assert` once, at `-j1` and `-j4` | hits 4 both times | a lost update between workers |
