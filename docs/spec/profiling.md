# CPU profiling

Use `hirsel prof` to sample a running Hirsel program and attribute samples to definitions.
This chapter specifies the sampler, the profile file and the queries it supports.

## Native unwind information

LLVM emits asynchronous `.eh_frame` unwind information for defined Hirsel
functions on x86-64 and AArch64. Hirsel failures still use the call ABI.
Linker garbage collection discards the unwind records of discarded code.
Release builds can reuse whole modules on both architectures. x86-64 ELF
also supports splitting and reusing individual definitions. AArch64 emits
and reuses whole modules only.

Cranelift emits `.eh_frame` for every native definition, including the entry
adapter and foreign-call glue. It uses PC-relative FDE addresses so the
same objects link into position-independent executables on both targets.

Both architectures mark `fiber_start` and `switch` as stack boundaries. Their
unwind records use the active stack pointer as the CFA and mark the return
address undefined. An unwinder stops there, including during a stack switch.
LLVM's inline stack-probe loops can use a temporary CFA register (`r11` on
x86-64 and `x9` on AArch64). A sample inside such a range with that register
absent is `eval_error` with stack root `failed`.

Across 26 x86-64 AWFY and LangArena executables, the final builds had an FDE
for each of the 1,420 Hirsel function symbols and all 52 startup symbols,
including `main` and `__hirsel_entry`. Compared with the pre-change builds,
`.eh_frame` grew by 119,500 bytes (4.53% of Hirsel function text) and
`.eh_frame_hdr` grew by 12,216 bytes. The largest instruction increase across
the 72 workloads was 0.3401% (AWFY Json), within the 0.5% Guard B threshold.
Cross-linked AArch64 images verified FDE coverage for whole and reused
modules with both backends.

## DWARF and symbol resolution

Both compilers extract source-relative debug rows when they emit native code.
The LLVM release cache identifies locations by emitted instruction order, so
source-coordinate edits can reuse code while rebinding its debug rows.
The link step resolves these rows to file, line and column, with the inlined
call chain and Hirsel definition path where available. `hirsel build -o PATH`
writes the detached ELF DWARF under the directory containing `PATH`. A GNU
build ID selects `.build-id/XX/REST.debug`, where `XX` is the first byte in
hex. With no GNU build ID, the file is `.hirsel-debug/DIGEST.debug`, where
`DIGEST` is the exact image byte digest. `hirsel prof` looks for that path
relative to the executable's directory, regardless of its working directory.
The detached ELF file also holds function names from the linked image,
including the statically linked runtime.
`--debug-lines on` also embeds the DWARF on ELF. On macOS, keep the
UUID-matched `.dSYM`. Both settings emit identical native objects and preserve
failure positions.

With cold native caches, always-on extraction and binding increased combined
release build time for the x86-64 corpus from 268.18 s to 270.50 s (+0.87%).
AWFY with embedded DWARF took 123.00 s before and 119.18 s after. LangArena
with default flags took 145.18 s before and 151.32 s after.

**Image identity per object format.** The rule above is written for ELF. A Mach-O
image (`aarch64-apple-darwin`) follows the same rule with the platform's
equivalents:

| | ELF | Mach-O |
|---|---|---|
| release link identity | GNU build ID | `LC_UUID`, which the linker derives from the image's content |
| release link detached file | `.build-id/XX/REST.debug` | `NAME.dSYM/Contents/Resources/DWARF/NAME`, a Mach-O file with a `__DWARF` segment and the same UUID, where `lldb` looks with no configuration |
| dev link identity | none, so the image digest | `LC_UUID`, as a release link's: dyld refuses an arm64 executable without one, so a resident link that patches a dev image in place writes the patched image's UUID |
| dev link detached file | `.hirsel-debug/DIGEST.debug` | `NAME.dSYM`, as a release link's |

The driver writes the Mach-O debug file itself, as it writes the ELF one, so no `dsymutil`
and no debug map are involved. In a `.hprof`, the `build_id` column and key hold the
GNU build ID of an ELF image or the `LC_UUID` of a Mach-O image, as lowercase hexadecimal;
the profile file's version does not change.

A resolver reports `full_dwarf` when the image embeds DWARF or the detached
file matches its image identity (GNU build ID, `LC_UUID`) or exact image digest. `symtab_only` provides
ELF function names when the image has a symbol table. `offsets_only` reports
the mapping and relative PC when neither source is available.

## Profile file

`prof run`, `prof attach` and `prof replay` take an output path with `--out`.
The default path is `profile.hprof`.

A `.hprof` is a self-contained SQLite database with `application_id =
0x48505246` and `user_version = 7`. Readers open the current version
read-only and refuse other versions. A `cpu_sample` row's `cpu` is NULL when
the host does not report which CPU ran the sampled thread.
Source snippets and symbol names are recorded in the database so it can travel
without the source tree, executable or debug files.

Hirsel frames use a logical package and source path. `prof attach` looks for
the file under `--source-root DIR` first, then in the workspace containing the
invocation's working directory, then in the toolchain's bundled std sources.
An explicit directory can hold the package tree named by the site or be a
package root. The profiler includes a snippet only when the file's content
digest matches the build. Unavailable or stale sources leave the logical
site in the profile. Attach prints a single count of those sites.

`crates/hirsel-prof/src/schema.sql` creates the database, and it is the
only list of its tables, views and columns. `host_stack_interval` records
when a task ran host code, so a host-stack sample in `cpu_sample` names the
task and source site that called it. `io_op` records each I/O operation, its
callback time and its wait time.

`run_meta` has the keys `hprof_version`, `capture_mode`, `target`, `cmdline`,
`build_id`, `image_digest`, `symbol_tier`, `clock`, `primary_event`,
`primary_unit`, `freq_hz`, `fallback_reason`, `start_ns`, `duration_ns`,
`samples_total`, `samples_lost`, `stacks_truncated`, `unwind_failed`,
`unresolved_samples`, `host_root_samples`, `fiber_root_samples` and
`kernel_samples`.

Addresses in `*_hex` columns are hexadecimal text. Unsigned numeric values
above the SQLite signed integer range use exact decimal text. Timestamps
and run times are in nanoseconds and use 20 digits for that text, including
leading zeroes, so comparisons and ordering stay exact. Use
`u64_elapsed(end_ns, start_ns)` in `prof sql` for exact subtraction.
An unresolved sample has no named function for its leaf frame.

A callsite identifies a frame in its caller chain. A self total counts the
event periods attributed to the leaf frame. An inclusive total counts each
sample's event period once per function on that chain, even when recursion
or inlining repeats the function. The function sample count uses that same
membership rule. Line summaries attribute self totals only.

## Linux sampling

### Run

`hirsel prof run` takes native build options and passes arguments after `--`
to the executable. The guest inherits standard streams by default.
`prof run --json` uses [structured execution](cli.md#structured-execution).
An unsuccessful guest exit gives command status 1. The command writes the
profile after the guest exits.

`hirsel prof run` builds a native executable and opens the perf events before
releasing the child to exec. Linux enables the events at exec. With `--tasks`,
capture continues if CPU sampling is unavailable and reports the perf
diagnostic in `fallback_reason`.

### Sampling and unwinding

Sampling uses `CLOCK_MONOTONIC`, per-CPU mmap rings and a timestamp merge across CPUs. The
capture records kernel-reported losses. The observer binds [CPU frequency](../operator-settings.md#host-prof-cpu-hz) and [Linux stack bytes](../operator-settings.md#host-prof-stack-bytes) at capture start.

The default event is `cycles`. The profiler uses `cpu-clock` if the PMU lacks
hardware cycles and records the reason in `fallback_reason`. Each `--pmu`
event contributes its own samples. Each `cpu_sample` row stores one
event and one exact unsigned period. The period is a nonnegative SQLite
integer up to 9 223 372 036 854 775 807, with larger u64 values stored as
canonical decimal text. CPU rollups and pprof weights use that row's
event and period. Instruction profiles use the `instructions` event directly.

Linux sampling events default to user execution. Pass `--kernel` to
`prof run` or `prof attach` to include kernel execution. The host's
`perf_event_paranoid` setting or profiler capabilities such as
`CAP_PERFMON` determine access. If perf denies kernel access, the
profiler retries with user-only events and records the reason in
`fallback_reason`. The summary reports `kernel_capture` as `enabled`,
`user_only` or `unavailable`. When requested kernel samples are absent,
the summary warns with `kernel_samples_unavailable` or `no_kernel_samples`.

The unwinder reads DWARF CFI (`.eh_frame`, `.debug_frame`) with gimli and
uses the captured stack and registers. A Mach-O image's linker keeps an
`__eh_frame` FDE only where compact unwind cannot state the rules, so for
arm64 Mach-O images the unwinder also reads `__TEXT,__unwind_info`: a frame
encoding recovers the caller from the frame record at X29, a frameless
encoding from LR and its stack size, and a function without an encoding
falls back to frame pointers as missing CFI does. It leaves the sampled
instruction pointer intact and subtracts one byte once from caller return
addresses. x86-64 captures IP, SP and BP. AArch64 captures PC, LR, SP and
X29. Linux also samples R11 on x86-64 and X9 on AArch64 so CFI can recover
the caller while the interrupted frame probes its stack. The probe register
value applies only to the interrupted frame.

`stack_root` is `fiber`, `host`, `truncated`, `failed` or `kernel`. A host stack
can contain a Foreign or OS operation whose calling fiber is unreachable.
`unwind_status` is `ok`, `fiber_root`, `truncated_stack`, `missing_cfi`,
`unknown_mapping`, `eval_error` or `not_attempted`. An undefined return address ends the
walk. On Mach-O, a step out of the main image's `LC_MAIN` entry function to
an address with no image file ends the walk with a `host` root and `ok`:
dyld calls the entry from the shared cache, which has no file to unwind.
Missing CFI may permit frame-pointer recovery, but the sample retains
`missing_cfi` and a `failed` root. An x86-64 ELF `.iplt` jump through an
IFUNC relocation leaves the return address at RSP. The unwinder uses that
rule for the jump instruction and names it after the resolver when its
symbol is available. On x86-64 ELF, CFI can still name the saved RBP slot
at CFA−16 after `pop rbp` has moved that slot below the sampled stack copy.
At a sampled return or direct jump immediately after the pop, the unwinder
checks the instruction bytes and the CFI transition and recovers RBP from
the sampled register. The return address still comes from CFI. Expression
rules for the return address or frame pointer and CFA rules that require
uncaptured registers produce `eval_error` with a `failed` root.
Rules for other registers do not affect the walk, except that AArch64's
`RA_SIGN_STATE` must be the literal zero Cranelift emits (an unsigned return
address).

Linux also records the user frame-pointer callchain at the sample interrupt.
As DWARF restores each frame pointer from the stack copy, the importer checks
its saved pointer and return address against the frame record and the perf
callchain. If the stack copy ends, the importer can follow the remaining
return addresses where CFI places both saved words in the frame record.
Reaching the end of the callchain before a CFI root leaves the stack truncated.

A sample marked as kernel by perf, or with a kernel-range IP outside user
mappings, has a single kernel leaf and `unwind_status = 'not_attempted'`.
It contributes to `kernel_samples` without contributing to unknown user
mappings or unwind failures. Hotspots show `[kernel] SYMBOL` when the
current boot's `/proc/kallsyms` can resolve the address and `[kernel]`
otherwise. The sample keeps its original event and period.

`symbol_tier` is `full_dwarf` for matched detached or embedded DWARF,
`symtab_only` for ELF symbols, or `offsets_only` if only mapping-relative
addresses are available. A function's `module_kind` is `hirsel`, `runtime`,
`foreign`, `kernel` or `unknown`.
If the linked image contains native DWARF, the detached debug file preserves
its inline frames alongside Hirsel's generated source positions.
On Linux, the profiler uses a shared library's build ID to find debug data
under `/usr/lib/debug/.build-id`. It also looks for its GNU debuglink file
next to the library, under its `.debug` directory, or under the mirrored
directory in `/usr/lib/debug`. The build ID or debuglink CRC must match.

### Attach

`hirsel prof attach` samples a running process without stopping it.
Sampling ends after `--duration`, at process exit or on Ctrl+C. For an
executable without embedded DWARF, `--debug` selects a detached native debug
file, a `.hirsel-debug` bundle file, or a directory containing native debug
files. A directory can contain a `.build-id` tree or files named for the
image's build ID or digest. Attach checks the selected file against the
[image identity](#dwarf-and-symbol-resolution). A bundle file can travel
without the directory.
Instruction and inline call-site lines take precedence. Where a generated Hirsel frame
has no statement line, the profiler reports its definition’s DWARF declaration location,
not a nearby instruction’s line.

The profiler enables mapping, command and task records before it
reads the target's thread list or mappings. It snapshots the vDSO build ID
and enables CPU sampling after recording the initial mappings.
The profiler opens per-CPU events until the CPU count times the target's
thread count plus one reaches 1000, when it uses one set of events per thread
that follows the thread across CPUs.

## Memory and budgets

`prof replay --mem` observes a serial replay using the recorded tape's
divergence check. A bare `--mem` selects sampled mode. `--mem=sampled` samples
backing allocations with a 512 KiB mean geometric byte interval. An allocation
of `n` bytes is included with
probability `1 - (1 - 1/524288)^n`. The estimate weights its count and bytes
by the inverse of that probability. `--mem=exact` records every observed
backing lifetime and tracks the peak membership in bounded runtime storage.
The offline importer unwinds the captured registers and stack bytes with
the same CFI evaluator as CPU profiles, then aggregates by callsite.

Memory uses metric version 2. `charged_bytes` counts MEM-19 reservations
from the root, including bounds, tasks, grants and startup. `retained_bytes`
counts live backing requests. `slack_bytes` counts unassigned region chunk
tails. The metrics have separate snapshots because their peaks can occur
at different times. Bytes that cannot be assigned to an allocation site,
including root reservations, appear under an unattributed callsite.

Before any runtime credit increases a payer's available balance, the
observer samples the balance. It also samples at scope exit. This captures
the peak after inline debits without emitting `observe_charge`. Attribution
of those debits is at refill or scope granularity. An elided bound shares
the Capacity raise with other operations. Such raises can appear as
`capacity_unattributed`, with a raise stack and null parent and limit.

Budget rows retain all observed refusals and the [selected number of highest near-misses](../operator-settings.md#host-prof-near-misses)
at or above the [configured percentage](../operator-settings.md#host-prof-threshold) of their limit. An unopened or still-open scope has a null
exit timestamp. A recorded parent may fall below the reporting threshold.

Exact capture can generate a stack snapshot for each allocation. Set
`HIRSEL_PROFILE_CHUNK_BYTES` to size the two per-worker chunks that all
runtime streams share. The default is 65536 bytes per chunk. A full chunk
can cause event loss, reported in `mem_records_lost`. The [observation entry budget](../operator-settings.md#host-prof-mem-entries) bounds each collection. State loss is reported separately.
Dropping allocation or free events marks callsite aggregation inexact.
The final runtime peak counters are independent of those transport losses.

Charges, slack and budgets depend on one replay worker owning region tails
and observing the order of payer credits. Live workers can change both
concurrently, and forcing them to run serially would change scheduling.

`prof run --mem` profiles a live process with sampling only; `--mem=exact`
refuses and names replay. Each worker has its own sampler with the same
512 KiB mean byte interval and records stack snapshots in its own chunks.
A sampled allocation marks its address bucket so a free on any worker can
skip the live sample lookup when that bucket is empty. More simultaneous samples than the observation entry budget or a free on a thread
without a runtime stream counts toward `mem_state_lost`.

The drain thread reads process RSS from `/proc/self/statm` at the [RSS interval](../operator-settings.md#host-prof-rss-ms) while
the runtime is active. At each read it uses Linux `mincore` to count the
bytes of each sampled allocation that overlap resident pages. It keeps the
highest RSS read and the last read before exit, with their backing
residency. `run_meta` records them as `rss_peak_ns`, `rss_peak_bytes`,
`rss_last_ns` and `rss_last_bytes`. In live `prof peak-mem` output the
`retained_bytes` snapshots and callsites give `allocated_bytes` and
`resident_bytes` side by side. Both estimates weight each sampled backing
by the inverse of its inclusion probability. Backings that share a page
count only the bytes they occupy on that page. An unavailable residency
reading leaves the callsite and snapshot resident total null. The weighted
resident totals cover sampled backing classes and can differ from the
process RSS.

`mem_alloc_agg` gives weighted allocation traffic, and `prof peak-mem`
divides it by the run time to report `bytes_per_s`. `run_meta` lists
`charged_bytes`, `slack_bytes` and `budget_near_misses` in
`mem_absent_metrics`. `prof peak-mem` reports null budgets for live runs.

`hirsel prof attach` refuses memory sampling. Retained bytes can only be attributed to
allocations that were sampled when they were made, so an attached capture
would miss everything the process allocated before it.

## Query results

`--limit` sets the row limit. It defaults to 20 rows, or 500 for SQL.
Every JSON query includes `quality` and `result`. `quality` contains the
`run_meta` fields, an `unresolved_pct`, a `host_stack_share` between zero
and one, a `verdict` and `warnings`. A host-root stack is a successful
unwind, whether it ends at a native thread's root or at a host stack
boundary. Its share describes how much of the capture reached host roots.
A share is null when no samples were captured. Query results encode
unsigned integers above 2^53 as decimal strings.
The `truncated_stacks` warning applies when more than 0.5% of received CPU
samples have truncated stacks (`stacks_truncated` divided by `samples_total`).
Every truncated stack remains in the count. Any quality warning makes the
verdict `degraded`.

### Summary and schema

`prof schema` lists the profile's tables and columns. `prof summary` groups
hotspots by event and shows at most five rows per event. It reports lost
samples, truncated stacks and samples ending at
a fiber root separately in `samples_lost`, `stacks_truncated` and
`fiber_root_samples`. Function grouping deduplicates the definition across all
instances in a stack. A frame with a source location and no function name
appears as `<file>:<line>` in hotspots.

### Top, callers and callees

`prof top` defaults to self cost and groups by definition path. `prof callers`
and `prof callees` follow sampled stacks up to the depth selected with
`--depth`, which defaults to 5.

### Diff

`prof diff` uses the same cost and grouping defaults as `prof top`. The two
captures must share the same target, clock, primary event and primary unit,
and must both be live or both be replay captures. A default `cycles`
capture and its `cpu-clock` fallback have different primary events.

The achieved kernel scope must also match. Both `user_only` and
`unavailable` mean the capture sampled user execution only. Captures with
`enabled` included kernel execution. A missing `kernel_capture` entry means
the scope is unknown and compares only with another unknown scope.

Each row reports base and head sums of raw sample periods and their
difference, head minus base. The result identifies functions found in only
one capture. `--min-delta-pct` defaults to 1.0 and filters matched functions
by absolute percent change. `statistical_noise` flags possible sampling
noise for all events, including `instructions`. The result includes
`head_quality` alongside the outer `quality` for the base capture.

### Annotate

`annotate FILE:LINE` uses an exact stored path if present. Otherwise it accepts
a unique path suffix on component boundaries. An ambiguous suffix reports the
matching paths, even if only one contains observations for the requested line.

`annotate` returns one row per source line with saved source text and separate
`cpu`, `remarks` and `allocations` arrays. It sums CPU periods and sample counts
across the selected functions by source line and event. It aggregates
compiler remarks by source line, kind, outcome and evidence level. LLVM
remarks also group by pass details and compiled function instance. It
aggregates backing allocation totals by source line and allocation kind.
The join reports each CPU sample period once even when the line has several
remarks or kinds of allocation. Lines with no CPU observations have an empty
`cpu` array.

LLVM release builds record source remarks when `CounterRangePass` folds a
proven overflow flag or a branch to a known Bounds cause, or when the cold
step-sync pass coalesces a flush, refill and reload. LLVM's loop vectorizer
and SLP vectorizer supply source-positioned `llvm_vectorization` remarks
with `passed`, `missed` or `analysis` outcomes. Their `llvm` object gives the release pipeline,
compiled function instance, emitting pass and LLVM's reason. Vector width
and interleave count are present when LLVM supplies them. The
`llvm_pipeline` remark identifies a function compiled with the
`large_partition` pipeline, which skips both vectorizers.

The rows use `evidence_level = 'source_remark'`. They describe the pipeline
and the decisions its passes reported.
Counts can include multiple compiled instances at one source position.
The linked image's debug product binds the remarks to the current source
coordinates and carries them into the profile even when the line gets no
CPU samples.

### SQL

`prof sql` accepts one read-only statement that returns rows. An SQLite
authorizer denies writes, ATTACH and connection-changing statements. The
result includes the ordered column names, rows, row limit, returned row count
and a truncation flag. The profiler interrupts a query that exceeds
`--timeout-ms`, which defaults to 5000 ms.

### Export

`prof export --format pprof` writes an uncompressed pprof protobuf to the
requested path. It preserves mapping addresses, inline frame order and one
value per event. Values that exceed the signed
64-bit fields in pprof are refused.

## Runtime archives

The default runtime archive compiles out runtime profiling.
`core-product --install` and `std-product --install` take `--prof-runtime ARCHIVE`
and `--prof-recording-runtime ARCHIVE` to register the profiling and combined
profiling/recording archives for each target. `hirsel env` lists both paths and
`hirsel --version` reports their content identities.

The recording entry reads and clears recording environment variables
even when there is no recording destination. Live profiling can use the
profiling archive without paying for that startup path.

The chosen archive's content identity participates in native object, release
part, release std and executable assembly cache keys. Runtime archive
selection preserves semantic code addresses and `hirsel_code_revision`.

## Task, host-stack and I/O observations

`hirsel prof run --tasks` selects the profiling runtime and adds task
lifetimes, state and dispatch intervals, measured wakes, host-stack
intervals and provider I/O operations. A task row
has a scheduler-local runtime ID and a profile-wide ID. A causal edge records
the witnessed source, destination and object. Timer, external and unresolved
wakes end the measured chain. Latest reads and publishes do not park.

Each worker appends to two preallocated host chunks outside the program's
memory budget. `HIRSEL_PROFILE_CHUNK_BYTES` sets each chunk's size in
bytes for all runtime streams, from 65,536 bytes to 67,108,864 bytes.
Live memory defaults to 524,288 bytes. Other streams default to 65,536 bytes.
A drain thread writes sealed chunks, and sealing a chunk wakes it. A full
buffer drops the new record, and so does a record emitted while its
thread's writer is already in use, such as from an allocation inside it.
At worker retirement the drain writes a LOSS footer with the recorded OS
thread ID, the worker's dropped record count and its memory record attempt
count. Import writes a `runtime_loss_footer` row for each complete footer,
including zero-loss footers. The key is the stream ID (0 for the capture's
runtime stream) and the zero-based LOSS ordinal in file order. A TID can
appear in multiple rows. Footer counts give worker totals across the capture.
They cannot locate loss within a time interval or assign records to a
particular worker when a TID is reused.

`runtime_events_lost`, where reported, is the sum of received `lost` values,
even if the stream lacks END. A truncated or absent footer contributes no
row or estimate. For a complete memory stream, `mem_records_emitted` sums
producer attempts, `mem_records` counts received records, and
`mem_records_lost` is their difference. With missing END, the summary omits
`mem_records_emitted` and reports the received footer drop total as
`mem_records_lost`. Observations take no scheduler turn and add no tape event.

The runtime stream starts with the magic `HIRSOBS4`. Its assigned record
kinds are one table, `Kind` in `hirsel-observation-format`, which both the
runtime writer and import use:

| Kinds | Records |
| --- | --- |
| 1–5 | Task, State, DispatchBegin, DispatchEnd, Wake |
| 6–7 | HostBegin, HostEnd |
| 8–11 | IoBegin, IoCallback, IoPending, IoEnd |
| 12 | Mapping |
| 13–14 | CpuSample, CodeFrames |
| 16–23 | Alloc, Peak, BudgetScope, ScopeStack, MemoryMeta, SlackMember, ResidentSnapshot, ResidentMember |
| 24–29 | Mark, Link, UnitState, Counter, Gap, UnitTime |
| 65 534 | END |
| 65 535 | LOSS |

Import refuses every unassigned kind. A new record kind needs a new stream
version, because an older reader refuses it.

For a host-stack sample, import pairs the thread ID and monotonic timestamp
with the calling task and source site in `host_stack_interval`. The launch
records executable mappings from `/proc/self/maps` before program operations.
Live profiles use perf mapping records for libraries loaded by audited C.
If sampling fails, the profiler tries a mapping-only perf event. If that also
fails, only the startup mappings are available. A user PC outside the known
mappings has status `unknown_mapping`.

`io_op` records the request's site, delivered byte count and error. Time spent
in the wait, issue, resume, deliver and abort callbacks contributes to
`callback_ns`. Time waiting for readiness or a deadline contributes to
`pending_ns`. The total operation interval can also include scheduler delay.

## Joins, stage intervals and Unit states

The profiling runtime ties work to bounded numeric IDs. An ID names a
request, Unit, task, batch, journal group, sync, durable prefix or reply and
carries no arguments, keys or labels. The vocabularies of entities, stages,
Unit states and causes, counters, outcomes and drop causes are the
`vocabulary!` tables in `hirsel-observation-format`; import refuses any
other code. The default runtime archive compiles out every emitter, so an
ordinary build pays no allocation, wake, timer or wire field for them.

| Record | Words |
| --- | --- |
| Mark | stage, edge (`point`, `begin`, `end`), entity kind, entity ID, width, bytes, outcome |
| Link | member kind and ID, container kind and ID |
| UnitState | Unit, state, cause, pending eligible work |
| Counter | counter, entity kind, entity ID, value |
| Gap | drop cause, count, first and last drop time |
| UnitTime | Unit, state, cause, nanoseconds and entries since the capture began |

A begin and the next end of the same stage and entity form one
`stage_interval`, whichever workers recorded them; `begin_tid` and
`end_tid` keep both. The end's width, bytes and outcome describe the
interval. A point is an interval of zero length. A begin without an end is
`open`, a second begin before an end leaves the first `reopened`, and an end
without an earlier begin is `missing_begin`. An interval spanning a window
in which a writer lost records is `gap`, because its edges may belong to
different intervals. Such rows have no duration and contribute to no
summary. Import orders records by the per-process
monotonic clock, so an end stamped before its begin on another worker is
reported as `missing_begin` followed by `open`, never as an interval.

`entity_link` records membership: a request in a batch or journal group, a
group in the sync that made it durable, a sync in the durable prefix it
released, a reply in its request. A request can join several groups, for
example after a rollback, and one sync can release many groups.

`stage_busy` holds each stage's busy time as the union of its closed
intervals, so overlapping intervals of one stage count once, with their
count, summed width and bytes. `stage_limit` ranks the stages by busy time
and gives occupancy over `join_window_ns`, cost per item (busy time divided
by width) and cost per interval. A sync of width 40 adds its time once.
`stage_duration` summarizes each `(stage, entity_kind)` pair's closed
interval durations (`min_ns`, nearest-rank `p50_ns`/`p95_ns`/`p99_ns`,
`max_ns`, `total_ns`), per-item vs per-interval cost and `boundary_intervals`.

`request_stage_span` splits each closed `request` interval among the closed
intervals of the request, its members and the transitive containers of
both, clipped to the request. At each instant the covering interval that
started last owns the time. Time no interval covers is `unattributed`;
attribution never crosses a missing boundary. `request_latency` ranks the
requests by duration, and `tail_stage` sums the spans of the requests at or
above the nearest-rank p99 by stage. One sync appears in the latency of
every request it released and once in `stage_busy`.

The scheduler keeps each Unit's time per state and cause in cycle-counter
ticks on the Unit and stores the totals as UnitTime records when the Unit
ends and at most once a millisecond before, so a capture writes no record
per turn. Each record holds the total since the capture began, converted to
nanoseconds against the monotonic clock; a later record replaces an earlier
one, so a lost record costs nothing once a later one arrives. `unit_time` keeps the last total of each Unit, state and cause and an `ended`
row when the Unit ended. `unit_time_breakdown` gives each state's time,
entries and share of the Unit's time. `unit_state_summary` pivots each Unit's
`unit_time` totals (`entries`, `total_ns`, `running_ns`, `runnable_ns`,
`blocked_ns`, `blocked_wake_ns`, `blocked_timer_ns`, `blocked_vacate_ns`,
`ended`). A Unit with no `ended` row is `unit_time` `open` in `loss_ledger`:
its time after its last record is unknown. `HIRSEL_PROFILE_TASKS=0` turns
UnitTime off with the task records.

`unit_state_slice` records the `running`, `runnable`, `blocked` and `idle`
slices Hirsel code reports through the `unit_state` marker, with their cause
and pending eligible work. UnitTime counts `runnable` from when a Unit is
queued, `running` from when a worker enters it,
`blocked` when it parks (cause `timer` with a deadline, `vacate` when its
stack was given back, `wake` otherwise) and ends the last slice when it is
done. The Unit ID is its pool key; a task's `unit_id` is its scheduler.
`unit_state_breakdown` sums each state and cause and reports `pending_ns`,
the time spent with eligible work pending. `counter_rate` gives each counter
per second of the join window and per completed request.

A writer that drops records keeps a gap per cause: `lost` when both chunks
await the drain and `omitted` when a record exceeds a chunk. It stores the
gap as a Gap record ahead of its next stored record, or at retirement when
there is room. `runtime_gap` holds those rows. `loss_ledger` lists located
gaps, interval boundaries, open Unit slices, open `unit_time` Units,
`unlocated` footer drops and `truncated` streams (missing `END`). Chunks never
overwrite stored records. Any non-empty `loss_ledger` degrades `quality.verdict`
with explicit warnings and surfaces in `prof summary`, `prof stages`,
`prof units` and `prof losses`.

Hirsel code can emit join records through `core.prof::{mark, link,
unit_state, count}` (`hirsel_core_prof_mark`, `hirsel_core_prof_link`,
`hirsel_core_prof_unit_state`, `hirsel_core_prof_count`). Each call is
`noalloc`, takes no step, and compiles to an empty no-op in the default
runtime archive.

## Tape replay

`hirsel prof replay --tape TAPE` executes the tape serially with the combined
profiling and recording runtime. `--tasks` captures runtime task observations.
For an executable built with `--inputs MANIFEST --entry DEFINITION`, pass the
same two options to replay.
The entry is a full definition path. The regular replay verifier checks
revision, event positions and outcome. Its
[verdict](../recording.md#replay) determines the command's exit status. A
refusal or divergence leaves no profile. Replay records no CPU samples.
Its I/O timing describes the
replay callbacks and passes through the tape provider.

Replay starts with executable mappings from `/proc/self/maps`. FFI-8
refuses programs that reach Foreign code before replay, and the replay
runtime does not dynamically load libraries.

## Task latency

`hirsel prof tail` counts completed tasks and tasks censored by a missing
start or end. The p50, p95 and p99 are nearest-rank percentiles in
nanoseconds over completed lifetimes. Each lifetime runs from task creation
through its end. With no completed lifetime, the percentiles are null.
The result includes measured causal edges, the count of wakes whose source
does not identify an observed task and any truncation from `--limit`.
The `task_wait_episode` view uses the ID of a waiting or provider slice.
It pairs the slice with a unique wake for its destination, time interval
and object when both records carry one. A paired wake ends the blocked
interval. `slice_end_ns` retains the following state timestamp. Missing
or ambiguous wakes, timestamp ties, external wakes and capture loss appear
in `boundary`. An open wait has a null end.

The `task_wait_critical_path` view follows the waking task's running slice
and preceding slices of that task. Each hop across a wake increases
`depth`. The view clips dependencies to the blocked interval and gives
each span to the deepest observed slice. It reports running and ready time
in separate rows. A non-null `boundary` identifies unknown attribution,
including time before any observed source slice. Two tasks can wake each
other in different episodes. Replay profiles report replay timings.

Pass a statement like this to `hirsel prof sql FILE.hprof`. Replace task
17 and the half-open time window with the task and interval to inspect.
For bounds above SQLite's signed integer range, use quoted 20-digit
decimal strings.

```text
WITH bounds(lo, hi) AS (VALUES (1000, 2000)),
spans AS (
    SELECT root_id, depth, task_id, state, wait_reason, object_id, boundary,
           max(start_ns, lo) AS start_ns,
           min(coalesce(end_ns, hi), hi) AS end_ns
    FROM task_wait_critical_path, bounds
    WHERE root_task_id = 17 AND start_ns < hi AND (end_ns IS NULL OR end_ns > lo)
)
SELECT *, u64_elapsed(end_ns, start_ns) AS duration_ns
FROM spans WHERE start_ns < end_ns
ORDER BY start_ns, root_id;
```

Sum `duration_ns` with `u64_sum` by root and by running, ready or unknown
attribution to account for the interval. The SQL command's row limit and
timeout apply to this query.
