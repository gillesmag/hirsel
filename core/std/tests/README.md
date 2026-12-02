# Core and standard library contracts

Each hand-derived oracle is a comment before its private function:

    // expect: run example() = 7
    fn example()->u64 { ... }

The walker uses the real driver product path, Cranelift dev and LLVM release.
It prints every selected case as PASS, FAIL, NOT RUN or NOT APPLICABLE with its first cause and
owner. Zero matches fail; a missing native run never counts as passing.

    python3 core/tools/std_native.py --compiler <hirsel> --runtime <core-rt.a>         --filter file --backend both --report /tmp/file-native.json

For byte fixtures that need to run on the evaluator, a std test file may
start with `// test-vectors`. The walker and the std seed check append Hirsel
data definitions emitted on stdout by `vectors/<file-stem>/generate.py`
beside the test. Keep the pinned inputs there for offline runs.

The same walker discovers core/core/tests and core/std/tests. A filter is a module/function prefix (file, file:read, core.list, core.list:law) or source path prefix. Existing std filters retain their spelling; std.file also works.
Repeat --filter for several prefixes. The compiler and runtime are Buck targets
hirsel-cli-bin-hirsel and the shipping hirsel-core-rt-archives.
Use core/tools/measurement_artifacts.py to locate the release compiler and archive.

No-argument scalar tests, f(dir), f(out), f(err), f(clock), f(tasks) and f(dir, tasks) are supported. Dir tests receive
a fresh empty confined host directory and run locally on a host with openat2,
Linux >= 5.6 and a seccomp profile permitting the syscall. Expected failure syntax
is "= fail Bounds" (or Fail, Overflow etc); the cause and process status are checked.
A run stop uses "= stop UnitSocket" and checks the stop name and native exit status 102.

A stream contract can state exact output before its run oracle:

    // host: first_write 1
    // expect: stdout "éx"
    // expect: run flush_suffix(out) = true

This scripted host commits the first byte of the first stream write, then returns
Other(5), written=1. Subsequent writes use the production provider. It tests
arbitrary byte suffixes, including partial UTF-8 scalars, without timing races.
"// host: first_write 2 file" similarly commits two file bytes before the error.
"// host: remove_tree_prefix a" removes exactly child a, then fails; remaining
children stay intact. These scripts exist only in the native test link.

A task law can run under scripted schedules:

    // schedule: seeds 32 max_events 64
    // expect: run law(tasks) = true

core/tools/std_schedule.c wraps the OS entry and runs the law once per seed 1..N with a
seeded scheduler choice; every run must meet the oracle. It refuses a law whose seeds
all produced one event stream, and, with max_events, any run with more events.

Private-state tests may use this FIRST LINE:

    // test-of: std.pool
    // test-reason: public APIs cannot seed a private slot at MAX generation
    // expect: run retirement_at_max() = true
    fn retirement_at_max()->bool { ... }

For that case only, the walker concatenates pool.hirsel and the marked test source
as ONE module and builds its native adapter there. The file may add only private
test/helper functions with bodies; type/const/pub additions, duplicate names and names already
in the original module are refused. A reason comment is required. Use
--filter pool_internal[:function] for a file named pool_internal.hirsel.

All files under core/std/tests and core/core/tests are test-build inputs only,
regardless of their headers. User dependency discovery never includes either
tests subtree. A fixture must be selected explicitly by a contract runner; it
cannot assume it is an ordinary module of a user program. Marked fixtures gain
private access only through the walker's existing same-module splice.

Marked files are test-build inputs only. They are excluded from the ordinary
std_seed loader; published std, the cost corpora, M1 and LangArena load library
files only. Unmarked tests keep their tests.<stem> module and public-only access.
No production test hook or language visibility exception is introduced.

Core collection and kernel laws live in `core/core/tests/*.hirsel`. A core private
law uses the same FIRST-line marker, with its core module:

    // test-of: core.deque
    // test-reason: a hole state cannot be constructed through the public API
    // expect: run hole_round_trip() = true
    fn hole_round_trip()->bool { ... }

The walker splices `core/core/deque.hirsel` and this file into one temporary core
module. The same private-function, collision and reason rules apply. An unmarked
core test stays a separate `core.tests.<stem>` module and sees only public library
items. For native execution the temporary core test adapter is itself an `@test`
entry built through the ordinary core body and native product APIs. No test declaration
is added to the installed product. Recursive core and std directory discovery excludes their
root tests subtrees; bundled products, std seed, M1 library rows and LangArena use
library sources only. Real library source refusals still fail those paths.

Build the additional test backend `hirsel-core-contract-eval-bin-hirsel-core-contract-eval`
when evaluator-only laws are selected. This helper checks and assembles a single
source entry with the existing front test assembly, then evaluates it; selection,
expectations and reports remain in this walker. Example invocation:

    python3 core/tools/std_native.py --compiler <hirsel> --runtime <core-rt.a> --evaluator <hirsel-core-contract-eval> --filter core.deque --backend both --report /tmp/deque-laws.json

A whole test file may declare evaluator-only laws:

    // test-of: core.deque
    // test-backend: evaluator
    // test-reason: native slot operations deliberately have no misuse guards
    // expect: run take_empty() = fault "take of the empty slot at +0"
    fn take_empty()->u64 { ... }

`fault` requires an exact JSON string and is permitted only with the evaluator
marker. The ordinary `= true`, `= 7` and `= fail Bounds` oracles also work there.
Evaluator-only laws take no host arguments. A matching evaluator fault is a run;
a front refusal, unavailable body or backend crash is not a matching fault.
The report contains one evaluator result and explicit `NOT APPLICABLE` rows for
each selected native engine, with the reason. Those rows have `passed: null`,
`applicable: false`, and count as neither passing nor unavailable native tests.
A missing evaluator backend or empty filter is an error. There is no native skip
marker and no retry.

A file-level `// test-env: NAME=VALUE` runs each native law of the file a second
time with that variable set, and the law passes only when both runs do.
`std/tests/sha256.hirsel` uses `HIRSEL_SHA256=portable`, so its laws cover both the
CPU's SHA-256 instructions and the runtime's portable compression.

For every ordinary law with no host-capability argument, select the evaluator
as a third backend. `all` runs evaluator, Cranelift dev and LLVM release; `both`
continues to mean the two native engines. Evaluator-only selection needs neither
a compiler nor a runtime archive:

    python3 core/tools/std_native.py --backend evaluator --evaluator <hirsel-core-contract-eval> --report /tmp/evaluator-laws.json
    python3 core/tools/std_native.py --backend all --compiler <hirsel> --runtime <shipping-core-rt.a> --evaluator <hirsel-core-contract-eval> --filter core.walker_finalizer

The evaluator uses the same source adapter and exact return/output/failure oracle,
including private same-module laws. Its demand walk includes type finalizers and
their callees. It runs the form's checked evaluator, including loan modes. A
backend crash or checking refusal is NOT RUN, never an expected model fault.
Every capability-taking law has an explicit evaluator NOT APPLICABLE row with
`native_only: true`, `ran: false`, and `passed: null`. Each backend prints selected,
ran, passed, not-run, not-applicable, native-only counts and elapsed seconds.
Evaluator disagreements remain failing findings, routed to core-form-883 for
evaluation or core-check-895 for checking/assembly. Do not exclude them. The
existing evaluator-only fault marker and automatic execution on native selections
are unchanged. Filters that match nothing fail on every backend.

Declare other exclusions above the law's oracle with
`// test-native-only: CLASS: REASON`. Use `host-capability` for a native host
fixture, `timing` for a native timing oracle, `budget` for evaluator instruction
exhaustion, and `until LANE` for a named evaluator gap. `// test-net: RULE`
selects a native Net fixture and supplies a grant rule. Repeat it for each rule.
Scheduled Linux CI runs the `budget` and `until` laws against their source
oracles. The gate accepts the documented stop, fails with `XPASS` when the
evaluator matches the oracle, and reports other outcomes as engine disagreements.

Native adapters are PROG-4 `@test` functions returning `Result[(), ()]`. The
original scalar helpers and `// expect: run` values remain the hand-derived
oracles; the generated test compares the helper result and returns Error on a
mismatch. For a `fail Cause` oracle the walker compares the test's native failure
status and exact cause as before. A wrong result, unexpected failure or crash
still fails the law. Evaluator adapters remain scalar entries for their model
comparison; native-only and evaluator-only accounting is unchanged.

Each generated adapter runs through `hirsel test --inputs <manifest>`,
with an explicit 64 MiB root limit and the case's grants. The driver discovers
and executes exactly one adapter in an independent process. The walker checks
that identity and rejects empty or partial discovery. It compares captured
stdout, stderr and status with the original law oracle. An expected `fail Cause`
is still a failed PROG-4 test; observing that exact failure passes its law.
`--test-timeout 30` bounds only execution, never checking, compilation or linking.
Core tests pass `--source-core` so their temporary bodies stay in the source
request. No adapter is published and ordinary module privacy still applies.

Run the entire native law corpus on both engines, including evaluator-only laws
on their declared backend, with one aggregate exit status and no filters:

    python3 core/tools/std_native.py --compiler <hirsel> --runtime <shipping-core-rt.a> --evaluator <hirsel-core-contract-eval> --backend both --report /tmp/library-laws.json

This is the same discovery inventory and source adapters as the evaluator walker.
Every applicable law must run and satisfy its oracle. The command exits 1 for any
failed or unavailable applicable law, 2 for a configuration/selection error,
and 0 only when all applicable rows pass. Evaluator-only memory-misuse laws stay
explicitly inapplicable on native engines and run on the evaluator instead.

Evaluator assembly follows the driver's per-body order: check and install a
demanded source body, seal it, then materialize the instances it demands. Each
generic source body is retained as immutable checked input, as in the driver's
definition products, because the test assembler removes its source rows after
materializing. Later demands reuse those generic sources without rechecking
them. Nongeneric bodies are never restored or deferred past their seal. The
walker_generic and walker_sealed laws cover late generic instances and a
later-defined word-carried enum callee respectively.

A socket law uses `// expect: run law(network) = value`. Its parameters
are Net, Clock and Tasks, in that order. The walker supplies `sim.net`
and its virtual clock. The cross-unit socket laws and the native charge
parity oracle use host loopback grants.
