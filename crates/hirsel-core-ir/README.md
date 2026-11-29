# hirsel-core-ir

CoreIR is the lowered form the one-pass front end emits and the evaluator, Cranelift
and LLVM consume.
Data types (`src/ir.rs`), the text form (`src/text.rs`),
the well-formedness verifier (`src/wf.rs`) and one sample per
operation family (`samples/*.core`, each with its source program and hand-derived
`run:` lines that the tests execute). The crate docs (`src/lib.rs`) state which parts
are frozen (the base instructions and FORM v1a/v1b, all under the single `core v1`
text header) and which are still a draft (compact sequences and the destination
writer), the failure,
storage and admission rules, the runtime calls, the calling convention, the native
ABI and the instance rules. The samples are `failure`, `cleanup`, `admission`,
`counted`, `custody` and `variants` (v1b: `case`, `set_case`, inline arrays, `never`
calls); their run lines check exact `used` totals and the order resources were cleaned.

The `net` sample uses explicit harness-owned descriptors and grant rules instead
of ordinary run lines. `src/net_tests.rs` checks descriptor release and zero
admission on split. The evaluator-only `eval` feature uses the shared socket
ownership and rule code in `hirsel-core-net`; the data-only build does not.

The evaluator uses core-net's deterministic model for connect, listen, accept,
recv and send. Network readiness precedes virtual timers, and idle time jumps
to the next model event or deadline. Network harnesses configure the shared
model through `Network.sockets`; descriptor-only ownership fixtures remain
supported by the same registry.

SEM-11 vectors occupy 16 or 32 bytes. The lane type is an integer, f32 or f64.
The text form includes the count and type, for example `v4xf32`. Arithmetic
and comparisons use `Simd`. Fused multiply-add and select use `SimdTernary`.
`SimdShuffle` stores the complete lane map and `SimdExtract` stores a literal
lane index. Both immediates enter the body hash. Checked float-to-integer
conversion branches on scalar conversion status before publishing the result.

List, Inline and scalar Columns access checks the whole interval before
reading or writing. `PutLanes` counts bytes and supports a prefix append.

A function's text header carries `versioned` when the checker finds a vector
type after typing, including those it inferred. Closures carry their own
marks. For integer packets the evaluator and Cranelift operate lane by lane. LLVM emits fixed
vector IR. In x86-64 release builds, it emits each versioned body for the
psABI levels in the shared detection table. Calls between those bodies use
the same level. A vector-free entry stub reads the level chosen at executable
startup. AArch64 emits one NEON body. Every body keeps the source function's
identity and revision.
