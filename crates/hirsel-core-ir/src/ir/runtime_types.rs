use super::{HostOp, Loan, Param, PlaceTy, Scalar, Signature, Ty, TypeId};
mod fails;
mod wait;
pub use wait::Wait;

/// Engine operations a call can name. Rows are in the crate docs;
/// a `take` argument is passed by address and is the callee's only after the
/// operation's commit point (FAIL-3), so a refused operation leaves it in place.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RtOp {
    Spawn {
        x: TypeId,
        r: TypeId,
    },
    Join {
        r: TypeId,
    },
    /// `task.try_join`: `Join`'s row that never waits; kind 3 is a running
    /// child, whose handle stays with the caller.
    TryJoin {
        r: TypeId,
    },
    Cancel,
    /// `task.widen` (MEM-19): the holder pays and the child's limit grows.
    Widen,
    /// `task.give_back` (MEM-19): the running task's limit shrinks, its funder gains.
    GiveBack,
    CheckCancel,
    ChannelNew {
        item: TypeId,
    },
    ChannelSender,
    Send {
        item: TypeId,
    },
    TrySend {
        item: TypeId,
    },
    Receive {
        item: TypeId,
    },
    ReceiveUntil {
        item: TypeId,
    },
    TryReceive {
        item: TypeId,
    },
    /// `latest.new`: `item` is `Arc[T]`, whose drop the root keeps for its last handle.
    LatestNew {
        item: TypeId,
    },
    LatestHandle,
    /// `conn.new` (CONC-17): `(cap, b) -> (client, inbox, available)`; a null
    /// client is `Capacity`, and `cap` 0 fails with `Bounds`.
    ConnNew {
        item: TypeId,
    },
    /// `conn.client`: one more client of the same connection.
    ConnClient,
    /// `secret.share` (TLS-5): one more holder of the designation, as its key.
    SecretShare,
    /// `conn.send`: 0 accepted, 1 closed (the item stays in its place).
    ConnSend {
        item: TypeId,
    },
    /// `conn.try_send`: 0 accepted, 1 closed, 2 full (the item stays in its place).
    ConnTrySend {
        item: TypeId,
    },
    /// `conn.receive`: `(outcome, requested, available)`, outcome 0 an item,
    /// 1 closed, 2 `Capacity` (the item stays queued).
    ConnReceive {
        item: TypeId,
    },
    /// `conn.try_receive`: as `ConnReceive`, and outcome 3 empty.
    ConnTryReceive {
        item: TypeId,
    },
    /// `conn.receive_until`: as `ConnTryReceive`, with an optional deadline.
    ConnReceiveUntil {
        item: TypeId,
    },
    /// `task.spawn_unit` (CONC-15): `Spawn`'s operands, and
    /// `(task, requested, available)`; a null task is `Capacity`.
    SpawnUnit {
        x: TypeId,
        r: TypeId,
    },
    /// Installs a node and returns the old root's node, which the caller releases.
    LatestPublish,
    /// The root's node, which the caller shares before any other event.
    LatestRead,
    /// `shared.new` (CONC-15): `(x, charge) -> (node, available)`; the runtime
    /// admits `charge` and moves `x` into a new node. A null node is `Capacity`,
    /// with `x` still in its place.
    SharedNew {
        item: TypeId,
    },
    /// `shared.share`: one more holder of the node, counted atomically and not
    /// an event (CONC-15).
    SharedShare,
    /// One holder of a `Shared[item]` node fewer; the last one cleans the payload
    /// and refunds the node through its own record (CONC-15).
    SharedRelease {
        item: TypeId,
    },
    DestId,
    /// Bytewise order of two byte ranges (SEM-7): `String`, `Text` and `Bytes`.
    CompareBytes,
    /// Keyed SipHash-1-3 over a byte sequence or one canonical scalar word.
    MapHashBytes,
    MapHashWord,
    /// Composite Hash: initialize, append to, and finish the caller's scratch.
    MapHashStart,
    MapHashAddWord,
    MapHashAddBytes,
    MapHashFinish,
    MapPlaceWord,
    MapPlaceBytes,
    MapStrongWord,
    MapStrongBytes,
    MapStrongStart,
    /// The SHA-256 compression of whole blocks into an eight-word state (crate docs, "SHA-256").
    Sha256Blocks,
    Sha512Blocks,
    /// The next cell of a `Causes` chain, or null (crate docs, "Causes").
    CauseNext,
    /// A cause cell's `Cause`, in core's layout (crate docs, "Causes").
    CauseValue,
    /// `args.len` (CAP-5): the run's argument count.
    ArgsLen,
    /// `args.get`: a run-owned `String` carrier of capacity 0, or null.
    ArgsGet,
    /// A provider operation of `host`, `stdout` or `stderr` (CAP-5).
    Host(HostOp),
    /// `isolate`'s entry: reserve a cause cell (crate docs, "Isolation").
    IsolateEnter,
    /// `isolate`'s body returned: refund the innermost reservation.
    IsolateLeave,
    /// `isolate`'s handler: take the caught chain as a `Causes`, or fail on with
    /// it when its primary cause is `Cancelled`.
    IsolateCatch,
    /// Reserve steps from the current bound; false leaves the stack unchanged.
    StepEnter,
    /// Close the current lexical step scope and refund unused steps.
    StepLeave,
    /// Close a failed step scope, catching only its own OutOfTime causes.
    StepCatch,
    /// Charge MEM-30's logical units. The low six bits of the second operand
    /// name the quantum's exponent. The third operand is the fixed weight.
    WorkSteps,
    /// Read (kind, limit) from the calling task's original or active byte grant.
    ByteGrant {
        current: bool,
    },
    /// Private immutable launch metadata: `(field, index) -> word`.
    LaunchWord,
    /// Private launch target as a borrowed String carrier, anchored to this run.
    LaunchTarget {
        view: TypeId,
    },
    /// The fixed Runner serving fields, borrowed from the active Execution.
    ServingFields {
        view: TypeId,
    },
    /// Borrow the immutable one-shot Prepare input.
    PrepareFields {
        view: TypeId,
    },
    /// Borrow the class Install input pinned by this Execution.
    ClassInstallFields {
        view: TypeId,
    },
    /// Deliver Runner's bounded class Install answer to this Execution.
    ClassInstallReply,
    /// Write a Bytes carrier through the private describe transport.
    DescribeEmit,
    /// Owner flow operation with pointers to its fixed operand and result words.
    Flow(hirsel_core_layout::flow::Op),
    /// SHA-1 compression of a byte span and its RFC 3174 padding.
    Sha1Blocks,
    /// Zero a byte span of a list's storage (crate docs, "Zero fill").
    ZeroBytes,
    /// XXH3-64 over at most 240 bytes with seed zero and the default secret.
    Xxh3Short,
    /// Accumulate complete XXH3 stripes in eight words with the given secret.
    Xxh3Stripes,
    /// Take the lifecycle control stream designated by the Place host.
    LifecycleSession,
    /// Take the scoped export and backup directory from this Place's startup.
    StartupScratch,
    /// Take this Place's connected Front stream once.
    FrontSession,
    /// Take one right the launcher gave this process, selected by the second operand.
    /// 0 to 3 are the supervised ingress Execution's: its control session, or the
    /// listener, Place stream or edge stream of the named transfer. 4 and 5 read secret
    /// right `index` (launch.md "Secret rights"): a new holder of its `Secret`, or its
    /// label.
    IngressRight,
    SeatRight,
    InstalledBindings {
        output: TypeId,
    },
    /// Adopt the registered table of a Place this Program starts (PACK-17):
    /// `(out handle, table address, fact descriptor)`.
    AdoptBindings {
        output: TypeId,
    },
    /// Forget an adopted table's handle.
    ReleaseBindings,
    RunnerCompute {
        output: TypeId,
        input: TypeId,
    },
    RunnerGranted {
        output: TypeId,
        input: TypeId,
    },
    RunnerTransactLocal {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerTransactServe {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerTransactResume {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerTransactTrigger {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerTransactAttempt {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },
    RunnerQuery {
        output: TypeId,
        declarations: TypeId,
        input: TypeId,
    },
    RunnerFencedAttempt {
        output: TypeId,
        draft: TypeId,
        indexes: TypeId,
        input: TypeId,
    },

    /// Extend a finalized Castagnoli CRC over a readable byte range.
    Crc32c,
    /// Extend a finalized NVME CRC over a readable byte range.
    Crc64Nvme,
    /// Concatenate finalized CRC-32C checksums.
    Crc32cCombine,
    /// Concatenate finalized CRC-64/NVME checksums.
    Crc64NvmeCombine,
    /// Append one telemetry record to the executing unit's ring (TEL-1).
    TelemetryEmit,
    /// Stamp the start of a span in the executing unit's open-span table.
    TelemetryOpen,
    /// Finish a span: one record with both stamps, and its latency sample.
    TelemetryClose,
    /// Add to one of the executing unit's telemetry counters.
    TelemetryAdd,
    /// Move whole records out of one sink's ring.
    TelemetryDrain,
    /// Read one word of a sink's cells.
    TelemetryCell,
    /// Verify a pure Ed25519 signature over a message.
    Ed25519Verify,
    /// Verify a fixed-width P-256 ECDSA signature over a message with SHA-256.
    P256Verify,
    /// Verify a DER P-256 ECDSA signature over a message with SHA-256.
    P256VerifyDer,
    /// Verify a fixed-width P-384 ECDSA signature over a message with SHA-384.
    P384Verify,
    /// Verify a DER P-384 ECDSA signature over a message with SHA-384.
    P384VerifyDer,
    /// Verify an ML-DSA-65 (FIPS 204) signature over a message with an empty context.
    Mldsa65Verify,
    /// Verify an RSA PKCS#1 v1.5 signature over a message with SHA-256.
    RsaVerifyPkcs1Sha256,
    /// Verify an RSA-PSS signature with SHA-256 and a 32-byte salt.
    RsaVerifyPssSha256,
    /// Argon2id v0x13 with block steps and temporary working-memory admission.
    Argon2id,
    /// The running task's frame record (`crate::returnable`). Takes the area
    /// size and `u8` flags for network and connection-send state. Allocated
    /// on first entry, reused on resume, and freed when the root ends.
    FrameRecord,
    /// A wait that may park with the stack given back (`crate::returnable`):
    /// a leading pointer to the caller's child word, then the wrapped row's
    /// operands and results. The word is 1 when the task parked and the
    /// result is not yet delivered, else 0 with the row's result.
    Returnable(Wait),
    /// `Receive` that may park with the stack given back (`crate::returnable`):
    /// a leading pointer to the caller's child word, then `Receive`'s operands.
    /// The word is 1 when the task parked and nothing is received yet, else 0
    /// with `Receive`'s outcome.
    ReceiveRec {
        item: TypeId,
    },
    /// Hand the running task to a fresh root (`crate::returnable`): copy the
    /// `x` input the leading address takes into new zero-charge task input,
    /// with the code word after it, and make the task's body enter that code
    /// through the transfer glue of `(x, r)` once its current frames have
    /// returned; a nonzero `u8` says the root reads none of it once parked,
    /// so it is freed then. True when taken; false (no frame record, replay).
    Transfer {
        x: TypeId,
        r: TypeId,
    },
    /// SHA-1 compression of complete blocks, without padding.
    Sha1Compress,
    /// FAIL-17 glue worklist (crate docs, "Glue worklist"): the running task's
    /// worklist depth, the mark a walk truncates back to.
    GlueMark,
    /// Push one four-word entry `(place, place, resume, index)` on the worklist.
    GluePush,
    /// Pop the top entry above the mark operand: a pointer to its four words, valid
    /// until the next push, or null when the worklist is at the mark.
    GluePop,
    /// Truncate the worklist to the mark operand.
    GlueCut,
    /// A function on LANG-20's closed list is reached; [`super::CLOSED`] names it by
    /// index. It does nothing at run time. A constant's initialiser that
    /// reaches it stops there, and the constant is refused.
    Closed(u8),
    /// `code.bind(f)`: bind a PROG-9 descriptor to a `Code[F]` handle (PACK-14).
    CodeBind,
    /// `code.load[F](loader, key, entry_id)`: validate and load a typed entry (PACK-14).
    CodeLoad,
    /// `code.share(c)`: retain one more counted `Code[F]` handle (PACK-14).
    CodeShare,
    /// `code.slot[F](loader)`: create an empty version-0 `CodeSlot[F]` (PACK-14).
    CodeSlotNew,
    /// `code.activate(mut s, expected, c)`: linearised slot swap (PACK-14).
    CodeActivate,
    /// `code.dispatch` entry: borrow worker-cached generation, or null if empty (PACK-14).
    CodeDispatchBegin,
    /// `code.dispatch` exit: release worker borrow or promoted continuation pin (PACK-14).
    CodeDispatchEnd,
    HeldNew {
        item: TypeId,
    },
    HeldTake {
        item: TypeId,
    },
    ResourceOrigin {
        item: TypeId,
    },
    /// Relocate a loaded image's owned static `String` literal into its `CauseData` R/NX mapping.
    StaticString,
    /// Relocate a loaded image's owned static `FrozenBytes` literal into its `CauseData` R/NX mapping.
    StaticFrozen,
    /// Read the writable capacity word of the `carrier` row. A loaded String
    /// literal's tagged owner reads as no capacity. A generic carrier is
    /// decided by its instance.
    ByteCapacity {
        carrier: TypeId,
    },
    /// Drop the contiguous String leaves of an immutable literal binding.
    DropStaticStrings,
    /// Try to share a FrozenBytes literal, retaining its native owner.
    ShareStaticFrozen,
    /// Release the count encoded in a loaded String capacity.
    ReleaseStaticBytes,
    /// Borrow the compiler witness and input. The next nine words are the
    /// data limits in declaration order. Commit the owned result only on the
    /// normal edge. On a capacity or step failure the operation frees every
    /// staged block and the destination remains uninitialized.
    DataDecode {
        witness: TypeId,
        bytes: TypeId,
        output: TypeId,
    },
    /// `code.identity(c)`: PROG-9 identity bytes view anchored in `c` (PACK-14).
    CodeIdentity,
    /// `code.revision(c)`: optional PROG-9 revision bytes view anchored in `c` (PACK-14).
    CodeRevision,
    /// Specialization only. True when more than the count of steps can run
    /// before the next slice end, draw or refusal. Changes nothing.
    StepRoom,
    /// Specialization only. Spend the count unchecked under a `StepRoom` grant.
    StepPaid,
    /// Reserve up to the requested steps, returning the reservation.
    StepEnterClamped,
}

impl RtOp {
    pub fn binding_operation(self) -> Option<hirsel_core_ids::binding::BindingOperation> {
        use hirsel_core_ids::binding::BindingOperation;
        Some(match self {
            RtOp::RunnerCompute { .. } => BindingOperation::Compute,
            RtOp::RunnerGranted { .. } => BindingOperation::Granted,
            RtOp::RunnerTransactLocal { .. } => BindingOperation::TransactLocal,
            RtOp::RunnerTransactServe { .. } => BindingOperation::TransactServe,
            RtOp::RunnerTransactResume { .. } => BindingOperation::TransactResume,
            RtOp::RunnerTransactTrigger { .. } => BindingOperation::TransactTrigger,
            RtOp::RunnerTransactAttempt { .. } => BindingOperation::TransactAttempt,
            RtOp::RunnerQuery { .. } => BindingOperation::Query,
            RtOp::RunnerFencedAttempt { .. } => BindingOperation::FencedAttempt,
            _ => return None,
        })
    }

    /// The signature row a call of this operation names. A `take` input is `&take T`
    /// and stays the caller's when the operation refuses before its commit point; an
    /// output the operation writes is `&mut T`.
    ///
    /// | op | params | results |
    /// |---|---|---|
    /// | `spawn[X, R]` | `n: u64`, `&X`, `f: ptr`, `tasks: u64` | task `ptr` (null on `Capacity`), `available: u64` |
    /// | `join[R]` | task `ptr`, `&R` | status `u8`: 0 Ok (R written), 1 Failed, 2 Cancelled; `Causes` `ptr` (null when Ok) |
    /// | `cancel` | task `ptr` | |
    /// | `widen` | task `ptr`, `n: u64` | `refused: u64` (0 widened), `available: u64` |
    /// | `give_back` | `n: u64` | `refused: u64` (0 given back), `available: u64` |
    /// | `check_cancel` | | |
    /// | `channel_new[T]` | `cap: u64` | sender `ptr`, receiver `ptr` (null on `Capacity`), `available: u64` |
    /// | `channel_sender` | sender `ptr` | sender `ptr` |
    /// | `send[T]` | sender `ptr`, `&T` | `bool`: published (false: `Closed`, the item stays) |
    /// | `try_send[T]` | sender `ptr`, `&T` | status `u8`: 0 published, 1 `Full`, 2 `Closed` |
    /// | `receive[T]` | receiver `ptr`, `&T` | `bool`: received (false: `Closed`) |
    /// | `try_join[R]` | task `ptr`, `&R` | kind `u8`: `join`'s status, or 3 running (handle kept); `Causes` `ptr` |
    /// | `try_receive[T]` | receiver `ptr`, `&T` | status `u8`: 0 received, 1 `Empty`, 2 `Closed` |
    /// | `dest_id` | | `u64`: a destination identity no other call of the run returns (MEM-4) |
    /// | `compare_bytes` | `a: ptr`, `a_len: u64`, `b: ptr`, `b_len: u64` | `i8`: -1, 0 or 1 as `a` orders before, equal to or after `b` |
    /// | `map_hash_bytes` | `data: ptr`, `len: u64` | `u64`: keyed byte sequence hash |
    /// | `map_hash_word` | `word: u64` | `u64`: keyed scalar hash |
    /// | `map_hash_start` | `state: ptr` | |
    /// | `map_hash_add_word` | `state: ptr`, `word: u64` | |
    /// | `map_hash_add_bytes` | `state: ptr`, `data: ptr`, `len: u64` | |
    /// | `map_hash_finish` | `state: ptr` | `u64`: keyed hash of the stream |
    /// | `xxh3_short` | `data: ptr`, `len: u64` | `u64`: XXH3-64 (crate docs, "XXH3") |
    /// | `xxh3_stripes` | `acc: ptr`, `data: ptr`, `secret: ptr`, `count: u64` | (crate docs, "XXH3") |
    /// | `sha1_blocks` | state `ptr`, `data: ptr`, `len: u64` | (crate docs, "SHA-1") |
    /// | `sha1_compress` | state `ptr`, `data: ptr`, `blocks: u64` | (crate docs, "SHA-1") |
    /// | `zero_bytes` | `block: ptr`, `at: ptr`, `len: u64` | (crate docs, "Zero fill") |
    /// | `sha256_blocks` | state `ptr`, `data: ptr`, `blocks: u64` | (crate docs, "SHA-256") |
    /// | `sha512_blocks` | state `ptr`, `data: ptr`, `blocks: u64` | (crate docs, "SHA-512") |
    /// | `crc32c` | `crc: u32`, `data: ptr`, `len: u64` | `u32`: updated CRC-32C |
    /// | `crc64nvme` | `crc: u64`, `data: ptr`, `len: u64` | `u64`: updated CRC-64/NVME |
    /// | `crc32c_combine` | `a: u32`, `b: u32`, `len_b: u64` | `u32`: concatenated CRC-32C |
    /// | `crc64nvme_combine` | `a: u64`, `b: u64`, `len_b: u64` | `u64`: concatenated CRC-64/NVME |
    /// | `telemetry_emit` | `name: u32`, `data: ptr`, `len: u64` | |
    /// | `telemetry_open` | `span: u64` | |
    /// | `telemetry_close` | `span: u64`, `name: u32`, `data: ptr`, `len: u64` | |
    /// | `telemetry_add` | `cell: u32`, `n: u64` | |
    /// | `telemetry_drain` | `region: u64`, `sink: u64`, `data: ptr`, `cap: u64` | `u64`: bytes written |
    /// | `telemetry_cell` | `region: u64`, `sink: u64`, `cell: u64` | `u64`: the word, 0 when absent |
    /// | `ed25519_verify`, `p256_verify`, `p256_verify_der`, `p384_verify`, `p384_verify_der`, `mldsa65_verify` | key, message and signature pointer/length pairs (lengths `u64`) | `u64`: 1 if valid, 0 otherwise |
    /// | `rsa_verify_pkcs1_sha256`, `rsa_verify_pss_sha256` | modulus, exponent, message and signature pointer/length pairs (lengths `u64`) | `u64`: 1 if valid, 0 otherwise |
    /// | `cause_next` | cell `ptr` | `ptr`: the next cell, null after the last |
    /// | `cause_value` | cell `ptr` | `ptr`: the cell's `Cause` |
    /// | `args_len` | `Args: u64` | `u64` |
    /// | `args_get` | `Args: u64`, `i: u64` | `ptr`: a `String` carrier, null past the end |
    /// | `host_open` | `Dir: u64`, path `ptr`, `mode: u8` | outcome |
    /// | `host_read` | `HostFile: u64`, buffer `ptr` | outcome |
    /// | `host_write` | `HostFile: u64`, bytes `ptr` | outcome |
    /// | `host_close`, `host_try_lock`, `host_unlock`, `host_sync` | `HostFile: u64` | outcome |
    /// | `host_sync_dir`, `host_dir_windows_backed`, `host_zero_extension` | `Dir: u64` | outcome |
    /// | `host_random` | `Random: u64`, buffer `ptr` | |
    /// | `host_mkdir`, `host_remove`, `host_remove_tree` | `Dir: u64`, path `ptr` | outcome |
    /// | `host_mkdtemp` | `Dir: u64`, name `ptr` | outcome |
    /// | `host_wall_ms`, `host_mono_ns` | `Clock: u64` | `u64` |
    /// | `stdout_write`, `stderr_write` | stream `u64`, string `ptr` | outcome |
    /// | `isolate_enter` | | `bool`: reserved; `available: u64` (0 when reserved) |
    /// | `isolate_leave` | | |
    /// | `isolate_catch` | | `Causes` `ptr`: the caught chain's head |
    ///
    /// `f` is a plain function `(&X) -> () dest R`. `channel_new` with `cap` 0 fails
    /// with `Bounds`; `send`, `receive`, `join` and `check_cancel` fail with
    /// `Cancelled` when they observe it (CONC-7). `isolate_catch` fails, adding no
    /// cause, when the chain it would catch has the primary cause `Cancelled`. Every
    /// provider row can fail (for example `Cancelled` or `Bounds`). These are the rows
    /// that can fail
    /// ([`RtOp::fails`]); the others never do.
    ///
    /// `compare_bytes` orders unsigned bytes from the first, a proper prefix first
    /// (SEM-7); it reads both ranges, writes nothing, admits nothing and takes no
    /// context. A pointer with length 0 is never read, so it may be null.
    ///
    /// The provider rows (crate docs, "Providers") take the capability or file
    /// handle, and each `String` or `Bytes` operand as a pointer to its carrier.
    /// An outcome is `value: u64, error: u8, code: u32, written: u64`: `error` is
    /// 0 for success, else `IoError`'s case + 1 (`code` is `Other`'s payload),
    /// `value` is the opened `HostFile`, the bytes read, the lock taken (1) or the
    /// new `Dir`, and `written` the bytes written.
    pub fn signature(self) -> Signature {
        use Param::Value as V;
        let take = |ty| Param::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::Take,
        };
        let view = |ty| Param::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::View,
        };
        let out = |ty| Param::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::Mut,
        };
        let (u8_, u64_, bool_) = (
            Ty::Scalar(Scalar::U8),
            Ty::Scalar(Scalar::U64),
            Ty::Scalar(Scalar::Bool),
        );
        let p = Ty::Ptr;
        let (params, results) = match self {
            RtOp::Spawn { x, .. } => (vec![V(u64_), take(x), V(p), V(u64_)], vec![p, u64_]),
            RtOp::Join { r } | RtOp::TryJoin { r } => (vec![V(p), out(r)], vec![u8_, p]),
            RtOp::Cancel => (vec![V(p)], vec![]),
            RtOp::Widen => (vec![V(p), V(u64_)], vec![u64_, u64_]),
            RtOp::GiveBack => (vec![V(u64_)], vec![u64_, u64_]),
            RtOp::CheckCancel => (vec![], vec![]),
            RtOp::ChannelNew { .. } => (vec![V(u64_)], vec![p, p, u64_]),
            RtOp::ChannelSender => (vec![V(p)], vec![p]),
            RtOp::Send { item } => (vec![V(p), take(item)], vec![bool_]),
            RtOp::TrySend { item } => (vec![V(p), take(item)], vec![u8_]),
            RtOp::Receive { item } => (vec![V(p), out(item)], vec![bool_]),
            RtOp::ReceiveRec { item } => (vec![V(p), V(p), out(item)], vec![bool_]),
            RtOp::ReceiveUntil { item } => {
                (vec![V(p), out(item), V(u8_), V(u64_), V(u64_)], vec![u8_])
            }
            RtOp::TryReceive { item } => (vec![V(p), out(item)], vec![u8_]),
            RtOp::LatestNew { .. } => (vec![V(p)], vec![p, u64_]),
            RtOp::ConnNew { .. } => (vec![V(u64_), V(u64_)], vec![p, p, u64_]),
            RtOp::ConnClient => (vec![V(p)], vec![p]),
            RtOp::ConnSend { item } | RtOp::ConnTrySend { item } => {
                (vec![V(p), take(item)], vec![u8_])
            }
            RtOp::ConnReceive { item } | RtOp::ConnTryReceive { item } => {
                (vec![V(p), out(item)], vec![u8_, u64_, u64_])
            }
            RtOp::ConnReceiveUntil { item } => (
                vec![V(p), out(item), V(u8_), V(u64_), V(u64_)],
                vec![u8_, u64_, u64_],
            ),
            RtOp::SpawnUnit { x, .. } => {
                (vec![V(u64_), take(x), V(p), V(u64_)], vec![p, u64_, u64_])
            }
            RtOp::LatestHandle | RtOp::LatestRead | RtOp::SharedShare => (vec![V(p)], vec![p]),
            RtOp::SharedNew { item } => (vec![take(item), V(u64_)], vec![p, u64_]),
            RtOp::SharedRelease { .. } => (vec![V(p)], vec![]),
            RtOp::LatestPublish => (vec![V(p), V(p)], vec![]),
            RtOp::DestId => (vec![], vec![u64_]),
            RtOp::CompareBytes => (
                vec![V(p), V(u64_), V(p), V(u64_)],
                vec![Ty::Scalar(Scalar::I8)],
            ),
            RtOp::MapHashBytes | RtOp::MapPlaceBytes | RtOp::MapStrongBytes => {
                (vec![V(p), V(u64_)], vec![u64_])
            }
            RtOp::MapHashWord | RtOp::MapPlaceWord | RtOp::MapStrongWord => {
                (vec![V(u64_)], vec![u64_])
            }
            RtOp::MapHashStart | RtOp::MapStrongStart => (vec![V(p)], vec![]),
            RtOp::MapHashAddWord => (vec![V(p), V(u64_)], vec![]),
            RtOp::MapHashAddBytes => (vec![V(p), V(p), V(u64_)], vec![]),
            RtOp::MapHashFinish => (vec![V(p)], vec![u64_]),
            RtOp::Xxh3Short => (vec![V(p), V(u64_)], vec![u64_]),
            RtOp::Xxh3Stripes => (vec![V(p), V(p), V(p), V(u64_)], vec![]),
            RtOp::Sha1Blocks | RtOp::Sha1Compress => (vec![V(p), V(p), V(u64_)], vec![]),
            RtOp::ZeroBytes => (vec![V(p), V(p), V(u64_)], vec![]),
            RtOp::GlueMark => (vec![], vec![u64_]),
            RtOp::GluePush => (vec![V(p), V(p), V(u64_), V(u64_)], vec![]),
            RtOp::GluePop => (vec![V(u64_)], vec![p]),
            RtOp::GlueCut => (vec![V(u64_)], vec![]),
            RtOp::Sha256Blocks | RtOp::Sha512Blocks => (vec![V(p), V(p), V(u64_)], vec![]),
            RtOp::Crc32c => {
                let u32_ = Ty::Scalar(Scalar::U32);
                (vec![V(u32_), V(p), V(u64_)], vec![u32_])
            }
            RtOp::Crc64Nvme => (vec![V(u64_), V(p), V(u64_)], vec![u64_]),
            RtOp::Crc32cCombine => {
                let u32_ = Ty::Scalar(Scalar::U32);
                (vec![V(u32_), V(u32_), V(u64_)], vec![u32_])
            }
            RtOp::Crc64NvmeCombine => (vec![V(u64_), V(u64_), V(u64_)], vec![u64_]),
            RtOp::TelemetryEmit => (vec![V(Ty::Scalar(Scalar::U32)), V(p), V(u64_)], vec![]),
            RtOp::TelemetryOpen => (vec![V(u64_)], vec![]),
            RtOp::TelemetryClose => (
                vec![V(u64_), V(Ty::Scalar(Scalar::U32)), V(p), V(u64_)],
                vec![],
            ),
            RtOp::TelemetryAdd => (vec![V(Ty::Scalar(Scalar::U32)), V(u64_)], vec![]),
            RtOp::TelemetryDrain => (vec![V(u64_), V(u64_), V(p), V(u64_)], vec![u64_]),
            RtOp::TelemetryCell => (vec![V(u64_), V(u64_), V(u64_)], vec![u64_]),
            RtOp::Ed25519Verify
            | RtOp::P256Verify
            | RtOp::P256VerifyDer
            | RtOp::P384Verify
            | RtOp::P384VerifyDer
            | RtOp::Mldsa65Verify => (
                vec![V(p), V(u64_), V(p), V(u64_), V(p), V(u64_)],
                vec![u64_],
            ),
            RtOp::RsaVerifyPkcs1Sha256 | RtOp::RsaVerifyPssSha256 => (
                vec![V(p), V(u64_), V(p), V(u64_), V(p), V(u64_), V(p), V(u64_)],
                vec![u64_],
            ),
            RtOp::Argon2id => {
                let u32_ = Ty::Scalar(Scalar::U32);
                (
                    vec![
                        V(p),
                        V(u64_),
                        V(p),
                        V(u64_),
                        V(p),
                        V(u64_),
                        V(p),
                        V(u64_),
                        V(u32_),
                        V(u32_),
                        V(u32_),
                        V(u64_),
                        V(p),
                    ],
                    vec![u64_, u64_, u8_],
                )
            }
            RtOp::CauseNext | RtOp::CauseValue => (vec![V(p)], vec![p]),
            RtOp::ArgsLen => (vec![V(u64_)], vec![u64_]),
            RtOp::ArgsGet => (vec![V(u64_), V(u64_)], vec![p]),
            RtOp::InstalledBindings { output } => (vec![out(output), V(u64_)], vec![]),
            RtOp::AdoptBindings { output } => (vec![out(output), V(u64_), V(u64_)], vec![]),
            RtOp::ReleaseBindings => (vec![V(u64_)], vec![]),
            RtOp::RunnerQuery {
                output,
                declarations,
                input,
            } => (
                vec![
                    out(output),
                    V(u64_),
                    V(u64_),
                    view(declarations),
                    view(input),
                ],
                vec![],
            ),
            RtOp::RunnerCompute { output, input } => {
                (vec![out(output), V(u64_), V(u64_), view(input)], vec![])
            }
            RtOp::RunnerGranted { output, input } => {
                (vec![out(output), V(u64_), V(u64_), take(input)], vec![])
            }
            RtOp::RunnerTransactLocal {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactServe {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactResume {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactTrigger {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactAttempt {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerFencedAttempt {
                output,
                draft,
                indexes,
                input,
            } => (
                vec![
                    out(output),
                    V(u64_),
                    V(u64_),
                    out(draft),
                    view(indexes),
                    view(input),
                ],
                vec![],
            ),
            RtOp::ByteGrant { .. } => (vec![], vec![u64_, u64_]),
            RtOp::FrontSession | RtOp::LifecycleSession | RtOp::StartupScratch => {
                (vec![], vec![u64_])
            }
            RtOp::LaunchWord | RtOp::IngressRight | RtOp::SeatRight => {
                (vec![V(u64_), V(u64_)], vec![u64_])
            }
            RtOp::SecretShare => (vec![V(u64_)], vec![u64_]),
            RtOp::FrameRecord => (vec![V(u64_)], vec![p]),
            RtOp::Transfer { x, .. } => (vec![take(x), V(p), V(u8_)], vec![bool_]),
            RtOp::Returnable(wait) => {
                let row = wait.row().signature();
                let mut params = vec![V(p)];
                params.extend(row.params);
                (params, row.results)
            }
            RtOp::LaunchTarget { view }
            | RtOp::ServingFields { view }
            | RtOp::PrepareFields { view }
            | RtOp::ClassInstallFields { view } => (vec![out(view)], vec![]),
            RtOp::DescribeEmit | RtOp::ClassInstallReply => (vec![V(p)], vec![bool_]),
            RtOp::Flow(_) => (vec![V(p), V(p), V(p)], vec![]),
            RtOp::StepRoom => (vec![V(u64_)], vec![bool_]),
            RtOp::StepPaid => (vec![V(u64_)], vec![]),
            RtOp::StepEnter => (vec![V(u64_)], vec![bool_, u64_]),
            RtOp::StepEnterClamped => (vec![V(u64_)], vec![u64_]),
            RtOp::WorkSteps => (vec![V(u64_), V(u64_), V(u64_)], vec![]),
            RtOp::StepLeave | RtOp::IsolateLeave | RtOp::Closed(_) => (vec![], vec![]),
            RtOp::StepCatch => (vec![], vec![bool_, u64_]),
            RtOp::IsolateEnter => (vec![], vec![bool_, u64_]),
            RtOp::IsolateCatch => (vec![], vec![p]),
            RtOp::CodeBind | RtOp::CodeShare => (vec![V(p)], vec![p]),
            RtOp::HeldNew { item } => (vec![take(item), V(p), V(u64_)], vec![p, u64_]),
            RtOp::HeldTake { item } => (vec![V(p), V(p), out(item)], vec![bool_]),
            RtOp::ResourceOrigin { .. } => (vec![V(p)], vec![]),
            RtOp::StaticString => (vec![V(p), V(u64_)], vec![p, u64_]),
            RtOp::StaticFrozen => (vec![V(p), V(p), V(u64_)], vec![p, p]),
            RtOp::DataDecode {
                witness,
                bytes,
                output,
            } => {
                let view = |row| Param::Address {
                    place: PlaceTy::Declared(row),
                    loan: Loan::View,
                };
                let mut params = vec![view(witness), view(bytes)];
                params.extend((0..9).map(|_| V(u64_)));
                params.push(out(output));
                (params, vec![])
            }
            RtOp::ReleaseStaticBytes => (vec![V(u64_)], vec![]),
            RtOp::DropStaticStrings => (vec![V(p), V(u64_)], vec![]),
            RtOp::ShareStaticFrozen => (vec![V(u64_)], vec![bool_]),
            RtOp::ByteCapacity { .. } => (vec![V(u64_)], vec![u64_]),
            RtOp::CodeSlotNew => (vec![V(u64_)], vec![p]),
            RtOp::CodeLoad => (
                vec![V(u64_), V(p), V(p), V(p), V(u8_), V(p), V(p), V(p)],
                vec![u8_],
            ),
            RtOp::CodeActivate => (vec![V(p), V(u64_), V(p), V(p)], vec![u8_]),
            RtOp::CodeDispatchBegin => (vec![V(p), V(p)], vec![p]),
            RtOp::CodeDispatchEnd => (vec![V(u64_)], vec![]),
            RtOp::CodeIdentity => (vec![V(p), V(p)], vec![]),
            RtOp::CodeRevision => (vec![V(p), V(p)], vec![u8_]),
            RtOp::Host(op) => op.operand_signature(),
        };
        Signature::new(params, results, None)
    }

    pub fn types(mut self) -> Vec<TypeId> {
        let mut types = Vec::new();
        self.map_types(|ty| {
            types.push(ty);
            ty
        });
        types
    }

    /// Rewrite each type argument in call order, including a parked wait's payload.
    pub fn map_types(&mut self, mut map: impl FnMut(TypeId) -> TypeId) {
        let mut rewrite = |ty: &mut TypeId| *ty = map(*ty);
        match self {
            RtOp::DataDecode {
                witness,
                bytes,
                output,
            } => {
                rewrite(witness);
                rewrite(bytes);
                rewrite(output);
            }
            RtOp::InstalledBindings { output } | RtOp::AdoptBindings { output } => rewrite(output),
            RtOp::RunnerCompute { output, input } | RtOp::RunnerGranted { output, input } => {
                rewrite(output);
                rewrite(input);
            }
            RtOp::RunnerQuery {
                output,
                declarations,
                input,
            } => {
                rewrite(output);
                rewrite(declarations);
                rewrite(input);
            }
            RtOp::RunnerTransactLocal {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactServe {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactResume {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactTrigger {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactAttempt {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerFencedAttempt {
                output,
                draft,
                indexes,
                input,
            } => {
                rewrite(output);
                rewrite(draft);
                rewrite(indexes);
                rewrite(input);
            }
            RtOp::Returnable(Wait::Host(_)) => {}
            RtOp::Returnable(Wait::Join { r }) => rewrite(r),
            RtOp::Returnable(Wait::ConnSend { item } | Wait::ConnReceive { item }) => rewrite(item),
            RtOp::Spawn { x, r } | RtOp::SpawnUnit { x, r } | RtOp::Transfer { x, r } => {
                rewrite(x);
                rewrite(r);
            }
            RtOp::Join { r } | RtOp::TryJoin { r } => rewrite(r),
            RtOp::ConnNew { item }
            | RtOp::ConnSend { item }
            | RtOp::ConnTrySend { item }
            | RtOp::ConnReceive { item }
            | RtOp::ConnTryReceive { item }
            | RtOp::ConnReceiveUntil { item }
            | RtOp::HeldNew { item }
            | RtOp::HeldTake { item }
            | RtOp::ResourceOrigin { item }
            | RtOp::ChannelNew { item }
            | RtOp::Send { item }
            | RtOp::TrySend { item }
            | RtOp::Receive { item }
            | RtOp::ReceiveRec { item }
            | RtOp::ReceiveUntil { item }
            | RtOp::TryReceive { item }
            | RtOp::LatestNew { item }
            | RtOp::SharedNew { item }
            | RtOp::SharedRelease { item } => rewrite(item),
            RtOp::ByteCapacity { carrier } => rewrite(carrier),
            RtOp::LaunchTarget { view }
            | RtOp::ServingFields { view }
            | RtOp::PrepareFields { view }
            | RtOp::ClassInstallFields { view } => rewrite(view),
            RtOp::Cancel
            | RtOp::Widen
            | RtOp::GiveBack
            | RtOp::CheckCancel
            | RtOp::ChannelSender
            | RtOp::ConnClient
            | RtOp::LatestHandle
            | RtOp::LatestPublish
            | RtOp::LatestRead
            | RtOp::SharedShare
            | RtOp::DestId
            | RtOp::CompareBytes
            | RtOp::MapHashBytes
            | RtOp::MapHashWord
            | RtOp::MapHashStart
            | RtOp::MapHashAddWord
            | RtOp::MapHashAddBytes
            | RtOp::MapHashFinish
            | RtOp::MapPlaceWord
            | RtOp::MapPlaceBytes
            | RtOp::MapStrongWord
            | RtOp::MapStrongBytes
            | RtOp::MapStrongStart
            | RtOp::Xxh3Short
            | RtOp::Xxh3Stripes
            | RtOp::Sha1Blocks
            | RtOp::Sha1Compress
            | RtOp::ZeroBytes
            | RtOp::GlueMark
            | RtOp::GluePush
            | RtOp::GluePop
            | RtOp::GlueCut
            | RtOp::Sha256Blocks
            | RtOp::Sha512Blocks
            | RtOp::Crc32c
            | RtOp::Crc64Nvme
            | RtOp::Crc32cCombine
            | RtOp::Crc64NvmeCombine
            | RtOp::TelemetryEmit
            | RtOp::TelemetryOpen
            | RtOp::TelemetryClose
            | RtOp::TelemetryAdd
            | RtOp::TelemetryDrain
            | RtOp::TelemetryCell
            | RtOp::Ed25519Verify
            | RtOp::P256Verify
            | RtOp::P256VerifyDer
            | RtOp::P384Verify
            | RtOp::P384VerifyDer
            | RtOp::Mldsa65Verify
            | RtOp::RsaVerifyPkcs1Sha256
            | RtOp::RsaVerifyPssSha256
            | RtOp::Argon2id
            | RtOp::CauseNext
            | RtOp::CauseValue
            | RtOp::ArgsLen
            | RtOp::ArgsGet
            | RtOp::ByteGrant { .. }
            | RtOp::LaunchWord
            | RtOp::IngressRight
            | RtOp::SeatRight
            | RtOp::ReleaseBindings
            | RtOp::FrontSession
            | RtOp::LifecycleSession
            | RtOp::StartupScratch
            | RtOp::SecretShare
            | RtOp::ClassInstallReply
            | RtOp::DescribeEmit
            | RtOp::Flow(_)
            | RtOp::Host(_)
            | RtOp::FrameRecord
            | RtOp::IsolateEnter
            | RtOp::IsolateLeave
            | RtOp::IsolateCatch
            | RtOp::StepRoom
            | RtOp::StepPaid
            | RtOp::StepEnter
            | RtOp::StepEnterClamped
            | RtOp::StepLeave
            | RtOp::StepCatch
            | RtOp::WorkSteps
            | RtOp::Closed(_)
            | RtOp::CodeBind
            | RtOp::CodeLoad
            | RtOp::CodeShare
            | RtOp::CodeSlotNew
            | RtOp::CodeActivate
            | RtOp::CodeDispatchBegin
            | RtOp::CodeDispatchEnd
            | RtOp::CodeIdentity
            | RtOp::CodeRevision
            | RtOp::StaticString
            | RtOp::StaticFrozen
            | RtOp::ShareStaticFrozen
            | RtOp::DropStaticStrings
            | RtOp::ReleaseStaticBytes => {}
        }
    }
}
