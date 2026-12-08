//! The reference evaluator of core IR, split as COMPTIME-DIRECTION 3.2 puts it:
//! a pure core (values, blocks, calls, steps, charges and the activation count)
//! generic over a [`Host`], and the provider world, scheduler, threads and network
//! as one host ([`WorldHost`]) for the test runs. [`run_pure`] runs the core on
//! [`Pure`], with no world, on the flat engine by default ([`Engine`]); a world
//! operation stops it. The loan and role checks are a test-mode option
//! ([`Core::checks`]).
//!
//! The evaluator is written from the op documentation (SEM-1, SEM-2, LIR's op
//! docs; for the FORM v1 draft FAIL-8..14, MEM-19..29 and CONC-3..9) so the
//! samples' hand-derived run lines can be checked. Memory is blocks of bytes laid
//! out by the layout recipes. Limits keep exact `used` totals and hand over by
//! forwarding. A spawned child runs to its end at the spawn, so the event order is
//! the program order and nothing waits. A delivered `Causes` owns the child's used
//! cells until it is dropped. Compact data is region bytes read and written through
//! `byte` steps, as a producer lowers it. Each static is a read-only block made
//! at the start of the run: a store into one, or a `free` of one, stops the run.
//! Sequence storage is cleaned by its carrier; list and map operations are the
//! producer's code. Provider rows run against a modelled provider ([`World`]).

mod argon2;
mod blocks;
mod chan;
mod conn;
mod convert;
use convert::convert;
mod cleanup;
mod crc;
mod data_decode;
mod descriptors;
mod engine;
pub mod eval_host;
mod exec_ops;
mod field_steps;
mod host_io;
mod instructions;
mod memory;
mod metering;
pub use metering::{
    CompilerGrant, EntryObservations, StepMeter, run_args, run_args_with_meter, run_entry,
    run_entry_with_deadline, run_entry_with_grants, run_entry_with_meter, run_injected,
};
mod flat;
mod footprint;
mod frame;
mod scalar;
use blocks::Blocks;
use footprint::Footprint;
pub use scalar::int_binary;
use scalar::{bits, float, float_binary, is_f32};
mod host;
mod key_share;
mod launch;
mod map;
mod media;
mod port_slots;
mod provide;
mod pure;
mod scram;
mod secret_hse1;
mod secret_kdf;
mod secret_key;
mod secret_redact;
mod sha1;
mod sha256;
mod shared;
use chan::{Chan, End};
use crc::{crc_combine, crc_zero_byte};
use sha256::sha256_blocks;
mod scheduler;
mod serving;
mod signature;
mod simd;
mod step_accounts;
mod task_stack;
mod telemetry;
mod udp;
pub mod validate;
mod virtual_ports;
mod widen;
mod work_tally;
mod world;
mod world_ops;
use scheduler::{
    Condition, Link, POLLS_PER_TURN, Rec, Sched, State, TASK_STACK_BASE, TASK_STACK_ROOM, Wait,
    run_world,
};
pub use serving::PlaceProgram;
#[cfg(unix)]
pub use serving::ServingInput;
use world::{
    CALL_BASE, CELL_BASE, CLOSED, DENIED, DIR_BASE, DatagramState, DirKey, Due, EXISTS, EvalSecret,
    EvalSlot, FILE_BASE, HANDLE_ROOM, HOST_BYTES, LISTING_HANDLE, NET_DATAGRAM_BIND,
    NET_DATAGRAM_CONNECT, NET_DATAGRAM_OPEN, NET_DATAGRAM_RECV, NET_DATAGRAM_SEND,
    NET_DATAGRAM_SEND_TO, NET_HELLO, NET_LOCAL_ADDR, NET_PEER_ADDR, NET_PRESENT, NET_READY,
    NET_RELEASED, NET_SERVE, NET_UNIX_ACCEPT, NET_UNIX_CONNECT, NET_UNIX_LISTEN, NET_VERIFY,
    NOT_FOUND, Node, OTHER, PORT_DATAGRAM, PORT_GRANT, PORT_HANDLE, PORT_KEYS, PORT_PIPE_READ,
    PORT_PIPE_WRITE, PORT_PROC, PORT_SOCKET, PORT_UNIX_LISTENER, PORT_UNIX_SOCKET, PortCall,
    PortHandle, PortState, Queued, SCRAM_BASE, SERVED_BASE, VirtualCell, Vocab, World, is_notice,
};

pub use map::run_map_hash;
#[cfg(feature = "map-observation")]
pub use map::run_map_observed;

mod net;
pub use net::{Network, run_network_into};
#[cfg(test)]
mod net_tests;
#[cfg(test)]
mod tests;
pub use pure::{
    EnclosingRefusal, Engine, PureInput, PureModule, PureOperation, PureRun, PureScope, PureStop,
    PureWorkspace, WorkspaceCapacity, run_pure, run_pure_scoped,
};

#[cfg(test)]
hirsel_guard::install!();

use hirsel_core_ids::ContentHash;
use hirsel_core_ids::dir_port::{DirOp, reply};
use hirsel_core_ids::host_op::{DIR_READ_ONLY, needs_writable_dir};
use hirsel_core_ids::host_op::{DIRECT_ALIGNMENT, MODE_DIRECT, MODE_DURABLE};
use hirsel_core_ir::null_guard::NullGuard;
use hirsel_core_ir::*;
use provide::{port_closed, port_outcome, zero_at_error};
mod fs;
use fs::{FileLock, ModelFile, OpenFile};
use hirsel_core_layout::{
    Body as Shaped, Cleanup, FieldTy, Handle, Layout, RecipeRow, Repr, TypeRef, charge,
    cleanup_class, compute, field_size, map_entry,
};
use hirsel_core_net::{
    Name, SecretGrant, SecretPolicy, SecretUse, random_stream::RandomStream,
    secret_aead::SecretBytes,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

#[derive(Debug, PartialEq)]
pub enum Outcome<S = &'static str> {
    Returned(Vec<u64>),
    /// The run failed with this cause chain, primary cause first.
    Failed(Vec<String>),
    /// FAIL-15: the run ends every task without cleanup or a cause chain.
    Stopped(S),
}

pub struct Report {
    pub outcome: Outcome,
    /// The run reached its host wall-clock deadline (`--test-timeout`).
    pub timed_out: bool,
    /// Successful step charges across every task in the run.
    pub steps: u64,
    /// Loop iterations and recursive entries observed while a bound was current.
    pub step_floor: u64,
    /// First step refusal in a metering run, including a refusal caught by its bound.
    pub step_refusal: Option<Anchor>,
    /// The root limit's `used` at the observation boundary (MEM-19).
    /// A host call observes the live task. An entry run retires the root task.
    pub used: u64,
    /// Root peak reservation (MEM-19), including bound/task/grant reservations.
    pub peak_reserved: u64,
    /// Cleanup order for resource markers and file handles supplied by the host fixture.
    pub trace: Vec<u64>,
    pub admissions: usize,
    /// Bytes the program wrote to its `Stdout` and `Stderr`.
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The site of each cause of a failed run, parallel to its chain (SITES.md):
    /// the anchor of the raising operation, or of the call that reached it when
    /// that operation is core's or unanchored; `None` when no such anchor exists.
    pub sites: Vec<Option<Anchor>>,
    /// Captured diagnostic text, parallel to the causes of a failed run.
    pub details: Vec<Option<String>>,
    /// Each cause's PROG-3 head, parallel to its chain: its kind, `Fail("TEXT")`
    /// with the message as Rust's `{:?}` shows it, or `Capacity(requested: N,
    /// available: A)`; what a native failure prints before ` at SITE`.
    pub heads: Vec<String>,
    /// The run's CONC-10 event list, in the native recorder's kinds and ids. Empty
    /// unless the run asked for events: a long run makes millions of them.
    pub events: Vec<Event>,
}

/// What the run's oracle checks covered (crate docs, "Loans").
#[derive(Debug, Default, PartialEq)]
pub struct Checked {
    /// Executed instructions and terminators, shared by every task of the run.
    pub instructions: u64,
    /// Executed source step charges.
    pub steps: u64,
    /// Lent places: each `view` and `take` place frozen for its call, each `mut`
    /// place and destination checked against the call's other places.
    pub loans: u64,
    /// Accesses through an address with a storage role, each checked against the
    /// bytes the activation's other roles touched (crate docs, "Roles").
    pub roles: u64,
    /// Executed copies of the size selected by [run_counting_copies].
    pub copies: u64,
    /// The calls of a [run_counting_calls] run, by how each entered its callee.
    pub calls: BTreeMap<CallKey, u64>,
    /// Spawned tasks' native stack high-water mark at evaluator call entry.
    /// Helper frames below that boundary use the reserved headroom.
    pub task_stack_peak: usize,
    /// Largest active evaluator activation chain in a spawned task.
    pub task_call_depth: usize,
    #[cfg(feature = "map-observation")]
    pub maps: Option<MapObservation>,
}

#[cfg(feature = "map-observation")]
#[derive(Debug, Default, PartialEq)]
pub struct MapObservation {
    pub fast_peak: u64,
    pub strong_peak: u64,
    pub strong_searches: u64,
    pub strong_groups: u64,
    pub promotions: u64,
    pub rebuilds: u64,
    pub rebuild_promotions: u64,
    pub resumed_installs: u64,
    pub last_word_strong: bool,
    groups: u64,
    rebuilding: bool,
    promoted_in_rebuild: bool,
}

use hirsel_core_net::exec::served as exec;

const FN_BASE: u64 = 0x1000;
const REGION_BASE: u64 = 0x10_0000;
const TASK_BASE: u64 = 0x20_0000;
/// Sender of channel `i` is `CHAN_BASE + 2i`, its receiver `CHAN_BASE + 2i + 1`.
const CHAN_BASE: u64 = 0x30_0000;
/// Handle of `Latest` root `i` (CONC-13).
const LATEST_BASE: u64 = 0x40_0000;
/// Word 0 of an `own fn` environment whose captures are row `t`: the model's
/// name for that row's fixed descriptor.
const ENV_BASE: u64 = 0x70_0000;

mod cause_value;
use cause_value::*;

/// Why an instruction stopped: a new cause, or a callee's failure already chained.
#[derive(Debug)]
enum Stop {
    Run(PureStop),
    Cause(&'static str),
    Chained,
}
type X<T> = Result<T, Stop>;

struct RunStop(&'static str);
/// Unwind marker for a host wall-clock execution deadline (`--test-timeout`).
struct TimedOut;

struct Res {
    grant: u64,
    creator: usize,
    settled: bool,
    cell_used: bool,
}
/// A pin held by each scope, funded object and queued refund. Only the
/// evaluator baton changes the balance or links, but pins can be dropped by
/// different task threads when the scheduler tears down a run.
#[derive(Clone, Debug)]
struct Limit(Arc<LimitRecord>);

#[derive(Debug)]
struct LimitRecord {
    /// The cap it was made with: `runtime.root_limit()` for a task's own limit,
    /// which `task.widen` and `task.give_back` leave as it was (MEM-19).
    initial: u64,
    /// Scheduler index of the task whose admissions this limit serves.
    owner: usize,
    state: Mutex<LimitState>,
}

#[derive(Debug)]
struct LimitState {
    cap: u64,
    used: u64,
    parent: Option<Limit>,
    ended: bool,
}

impl Limit {
    fn new(cap: u64, parent: Option<Self>, owner: usize) -> Self {
        Self(Arc::new(LimitRecord {
            initial: cap,
            owner,
            state: Mutex::new(LimitState {
                cap,
                used: 0,
                parent,
                ended: false,
            }),
        }))
    }

    fn find(&self) -> Self {
        let mut limit = self.clone();
        loop {
            let forward = {
                let state = limit.0.state.lock().unwrap();
                if !state.ended {
                    break;
                }
                state.parent.clone().unwrap()
            };
            limit = forward;
        }
        limit
    }

    fn used(&self) -> u64 {
        self.0.state.lock().unwrap().used
    }

    fn subtract(&self, n: u64) {
        self.0.state.lock().unwrap().used -= n;
    }

    /// Charge what a crossing brings in, already checked against the cap.
    fn add(&self, n: u64) {
        self.0.state.lock().unwrap().used += n;
    }
}

impl Drop for LimitRecord {
    fn drop(&mut self) {
        // Release a uniquely owned forwarding chain without recursive drops.
        let mut parent = self
            .state
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .parent
            .take();
        while let Some(Limit(link)) = parent {
            let Some(mut record) = Arc::into_inner(link) else {
                break;
            };
            parent = record
                .state
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .parent
                .take();
        }
    }
}
/// A cause cell an obligation holds unused (FAIL-10): the limit and amount it
/// refunds to, and whether it is a resource's own cell, which its block's free
/// refunds.
struct Cell {
    limit: Limit,
    amount: u64,
    resource: bool,
}
/// A running `isolate`'s reservation (crate docs, "Isolation"): its cell's limit,
/// and the active chain it set aside, with that chain's cells.
struct Reservation {
    limit: Limit,
    /// Whether the FAIL-17 cleanup margin was released when it was entered.
    stack_released: bool,
    chain: Vec<Cause>,
    cells: Vec<(Limit, u64)>,
}
/// A participation in a MEM-30 step account (`step_accounts`).
#[derive(Clone, Copy)]
struct StepBound {
    id: u64,
}
struct Task {
    frame_bytes: u64,
    stack_released: bool,
    step_bounds: Vec<StepBound>,
    slice_steps: u64,
    limits: Vec<Limit>,
    /// The active chain: the causes of the failure in progress, primary first.
    chain: Vec<Cause>,
    /// The active chain's cells, with the limit and amount each refunds to.
    cells: Vec<(Limit, u64)>,
    /// The obligations that can take a cause: the task's primary first, then one
    /// per running finalizer, the innermost last. A cause goes into the last
    /// one's cell; `None` once it is used.
    obligations: Vec<Option<Cell>>,
    /// The running `isolate`s' reservations, the innermost last.
    reserved: Vec<Reservation>,
    /// The anchor each running activation of the task is at, innermost last, and
    /// whether its function inherits its caller's site (SITES.md 6(b)).
    at: Vec<Here>,
    /// Its scheduler record: 0 for the root, `i + 1` for child `i`.
    k: usize,
    /// Cleanups running with cancellation shielded (CONC-8, CONC-9).
    shield: u32,
}
/// Where an activation of `f` is, for its sites (SITES.md): the instruction it
/// runs or the block that raises, and whether `f` inherits its caller's site.
#[derive(Clone, Copy)]
struct Here {
    f: FuncId,
    at: Pos,
    inherits: bool,
}
#[derive(Clone, Copy)]
enum Pos {
    Entry,
    Inst(u32),
    Block(u32),
}

struct Child {
    status: u8,
    result: u64,
    r: TypeRef,
    charge: u64,
    n: u64,
    limit: Option<Limit>,
    /// The child's own limit, which `task.widen` grows.
    own: Limit,
    joined: bool,
    unit_owner: Option<usize>,
    end_taken: bool,
    crossed_result: Option<conn::Item>,
    /// A helper's own limit from its end until its owner's end take.
    unit_limit: Option<Limit>,
    /// What a helper's end take kept of the spawn's charge for its join:
    /// `size(R)` and the result's content.
    end_kept: u64,
    /// The child's used cells: those of the chain it failed with.
    cells: Vec<(Limit, u64)>,
    /// Its primary cell when unused at its end, refunded when it is joined.
    primary: Option<Cell>,
    /// Its causes, primary first, while no `Causes` holds them.
    chain: Vec<Cause>,
    /// A helper's step grant: its donor account and private root, settled
    /// when the handle is consumed or abandoned (`step_accounts`).
    steps: Option<(u64, u64)>,
}

/// A `Latest[T]` root: the current `Arc[T]` node, admitted at `LATEST_ROOT`.
struct Latest {
    id: u64,
    /// `Arc[T]`, whose drop releases the root's share at the last handle.
    item: TypeRef,
    root: u64,
    handles: u64,
    limit: Option<Limit>,
}

type FieldSteps = (bool, Box<[Box<[(u64, At)]>]>);

#[derive(Clone, Copy)]
enum At {
    Decl(TypeRef),
    /// A `box T` holder word (deref yields `at_of(T)`).
    Box(TypeRef),
    /// A resource or region holder word (deref yields `Decl(T)`).
    Ptr(TypeRef),
    /// Holds an Rc/Arc/Shared node pointer; the payload is at node + 8.
    Counted(TypeRef),
    /// Headed counted node (field 0 = count, field 1 = payload at +8).
    Node(TypeRef),
    /// Heap closure environment block (field 1 = captures row at +8).
    Env(TypeRef),
    /// A `Ty::Ptr(pt)` value place (deref follows `Pointee`).
    PtrVal(PtId),
    /// An inline array: its element type and length are `Machine::arrays[i]`.
    Array(usize),
    /// A `seq` field, by its element's logical size (MEM-24's charge unit).
    Seq(u64),
    /// A word of a `seq` field whose element has this logical size (FORM #113).
    Word(SeqWord, u64),
    Other,
}

#[derive(Clone)]
struct GlueEntry {
    hash: [u8; 32],
    bytes: Vec<u8>,
}

struct Machine<'m, H = WorldHost<'m>> {
    m: &'m Module,
    /// The module's layouts; a pure run borrows its [`PureModule`]'s.
    recipes: std::borrow::Cow<'m, [RecipeRow]>,
    show_programs: HashMap<cause_value::Shown, Vec<u8>>,
    mem: Blocks,
    root: Option<Limit>,
    step_book: step_accounts::StepBook,
    peak_reserved: u64,
    regions: Vec<Vec<usize>>,
    /// Each live delivered `Causes`, by its head cell: the charged cells it owns.
    causes: HashMap<u64, Vec<(Limit, u64)>>,
    /// Every inline array field type of the module: element and length.
    arrays: Vec<(FieldTy, u64)>,
    /// By inline array, its element's stride and what an element holds.
    array_steps: Vec<(u64, At)>,
    trace: Option<Vec<u64>>,
    /// The last destination identity handed out (`rt.dest_id`).
    dests: u64,
    /// FAIL-17's typed glue worklist (`rt.glue_push` / `rt.glue_pop`).
    glue: Vec<GlueEntry>,
    admissions: usize,
    instructions: u64,
    wall_deadline: Option<std::time::Instant>,
    /// What a flat run that outran `instructions` still owes ([`flat`]).
    owed: u64,
    steps: u64,
    step_floor: u64,
    observe_steps: bool,
    step_injection: Option<u64>,
    step_refusal: Option<Anchor>,
    /// The root's PROG-3 cause heads, rendered before an entry run frees their
    /// `Fail` messages (FAIL-10); None until the root retires.
    root_heads: Option<Vec<String>>,
    injection: Option<(usize, bool)>,
    /// The `view` places of the calls running now, as (block, offset, size).
    frozen: Vec<(usize, usize, usize)>,
    loans: u64,
    /// The module's derived parameter facts, and each function's roles, filled on
    /// its first call.
    facts: Option<Arc<roles::Facts>>,
    roles: Vec<Option<Arc<[Option<roles::Role>]>>>,
    /// Per running activation, the bytes each role touched ([`Footprint`]).
    footprints: Vec<Footprint>,
    role_checks: u64,
    copy_size: Option<u64>,
    copies: u64,
    calls: Option<BTreeMap<CallKey, u64>>,
    /// Whether each function inherits its caller's site (`source::inherits_site`).
    inherits: Vec<bool>,
    /// By item, its first site word (`SourceMap::item_sites`), by default the
    /// module's own (`source::module_sites`).
    sites: Arc<[u64]>,
    /// [`Nans::Scrambled`]: the count of NaNs stored so far, which picks the next one's
    /// pattern; None in the canonical placement.
    scrambled: Option<u64>,
    /// By function, the address of its static descriptor (`Inst::DescriptorRef`),
    /// 0 for a function no body describes. Functions of one code identity share one.
    descriptors: Vec<u64>,
    /// The run's map hashing keys, and what the map-observation harness records.
    maps: MapKeys,
    /// [`Core::checks`] and [`Core::activations`].
    checks: bool,
    activations: usize,
    /// The results of the call that returned last, read by its caller at once.
    results: Vec<u64>,
    /// By type, whether it is a variant and, by case (0 for a record), each
    /// field's offset and what it holds; made on the type's first field step.
    field_steps: Vec<std::cell::OnceCell<FieldSteps>>,
    /// By function, its null guard, made on its first `address`.
    null_guards: Vec<std::cell::OnceCell<NullGuard>>,
    /// Word and place buffers of ended frames, reused by the next.
    words: Vec<Vec<u64>>,
    /// Byte buffers of ended slot blocks, reused by the next block.
    spare: Vec<Vec<u8>>,
    places: Vec<Vec<(u64, At)>>,
    /// What the run sits on: the provider world and its scheduler, or [`Pure`].
    host: H,
}

/// The map hashing keys of a run (derived from one 16-byte key).
struct MapKeys {
    hash_key: [u8; 16],
    fast_salt: [u64; 2],
    strong_key: [u8; 16],
    #[cfg(feature = "map-observation")]
    observed: Option<MapObservation>,
}

impl MapKeys {
    fn new(hash_key: [u8; 16]) -> Self {
        let (s0, s1, strong_key) = hirsel_core_layout::map_index::derive(&hash_key);
        Self {
            hash_key,
            fast_salt: [s0, s1],
            strong_key,
            #[cfg(feature = "map-observation")]
            observed: None,
        }
    }
}

/// The provider world under a run: the modelled providers, the tasks and their
/// scheduler, and the task objects (children, channels, connections, latests).
struct WorldHost<'m> {
    world: World,
    sched: Sched,
    /// Each task's fiber link, held here only while that task runs.
    links: Vec<Option<Link<'m>>>,
    children: Vec<Child>,
    chans: Vec<Chan>,
    conns: Vec<Conn>,
    latests: Vec<Latest>,
    task_stack_peak: usize,
    task_call_depth: usize,
}

/// What the pure core asks of the run it sits on. The provider world answers
/// with its scheduler, tasks and resources ([`WorldHost`]); a pure run has one
/// task and no world ([`Pure`]).
trait Host<'m>: Sized {
    const PURE: bool = false;
    fn constant_budget(&self) -> bool {
        false
    }
    fn admit_operation(&self, _: PureOperation) -> X<()> {
        Ok(())
    }
    /// The steps a work charge takes: MEM-30's quantized row, or one per unit
    /// under a validation hook's price schedule (docs/spec/hcfg.md).
    fn work_steps(&self, work: hirsel_core_ids::work_steps::Work, units: &[u64]) -> u64 {
        work.steps_sum(units)
    }
    fn prepare_finalizer(_: &mut Machine<'m, Self>, _: &Task, _: FuncId) -> X<()> {
        Ok(())
    }
    /// The running task's index, which a new limit records as its owner.
    fn current(&self) -> usize;
    /// Record an event of the running task (`hirsel_core_layout::event`).
    fn event(m: &mut Machine<'m, Self>, kind: u8, object: u64, value: u64);
    /// Apply the running task's pending refunds.
    fn drain_refunds(m: &mut Machine<'m, Self>);
    /// MEM-20: hold a refund for the task that owns `l`; false when it applies now.
    fn defer_refund(m: &mut Machine<'m, Self>, l: &Limit, n: u64) -> bool;
    /// MEM-20: fold an ended limit's unused reservation into `parent`, which
    /// another task owns or another task created the limit for.
    fn hand_over(m: &mut Machine<'m, Self>, l: &Limit, parent: &Limit);
    /// MEM-24: free the provide cells charged to `l`, which ends.
    fn withdraw_cells(_: &mut Machine<'m, Self>, _: &Limit) {}
    /// The running task used up its step slice.
    fn slice_end(m: &mut Machine<'m, Self>);
    /// A call enters with its host frame at `frame`.
    fn enter_call(m: &mut Machine<'m, Self>, t: &Task, frame: usize);
    /// An engine operation the core does not define.
    fn rt(m: &mut Machine<'m, Self>, t: &mut Task, op: RtOp, a: &[u64]) -> X<Vec<u64>>;
    /// Clean up a handle the core does not define.
    fn drop_handle(m: &mut Machine<'m, Self>, t: &mut Task, at: u64, h: Handle) -> X<bool>;
    /// Clean up a `Code[F]` handle.
    fn drop_code(m: &mut Machine<'m, Self>, t: &mut Task, at: u64) -> X<bool>;
    /// An admission against `l` was refused (MEM-34: a constant's root stops).
    fn refused(_: &Machine<'m, Self>, _: &Limit) -> X<()> {
        Ok(())
    }
    /// A function on LANG-20's closed list is reached ([`RtOp::Closed`]).
    fn closed(_: &mut Machine<'m, Self>, _: u8) -> X<()> {
        Ok(())
    }
    /// A call reached bodiless function `f`. Pure runs refuse it as a closed-list
    /// or foreign call (LANG-20, FFI-2).
    fn bodiless(_: &mut Machine<'m, Self>, _: &Task, _: FuncId) -> Stop {
        unreachable!("external functions do not run here")
    }
    fn run_stopped(_: &mut Machine<'m, Self>, _: &Task) {}
    /// A cause is about to be recorded on `t`'s chain.
    fn failing(_: &mut Machine<'m, Self>, _: &Task) {}
}

use conn::Conn;
use event::*;
/// The CONC-10 event kinds: the one table native and the evaluator share.
pub use hirsel_core_layout::event;
/// One CONC-10 event: its kind, the task that performed it, its object and value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: u8,
    pub task: u64,
    pub object: u64,
    pub value: u64,
    /// Caller anchor for a TRY_SEND, used to distinguish bodies from transport.
    pub source: Option<Anchor>,
}

pub fn run(m: &Module, f: FuncId, args: &[u64], limit: u64) -> Report {
    run_injected(m, f, args, limit, None)
}
/// Where a run's NaNs take their one observable pattern (FORM #97: only a `reinterpret`
/// from a float observes the pattern, and it gives the canonical one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nans {
    /// Every operation's NaN result is canonical: the placement most runs use.
    Canonical,
    /// For conformance harnesses only. Scalar and packet stores assign a different
    /// noncanonical quiet NaN to each stored NaN lane.
    /// A producer that reads float-holding bytes at another type, or any observer other
    /// than `reinterpret`, then sees a pattern that a run in the canonical placement
    /// does not, so a hand-derived run line catches it.
    Scrambled,
}
/// A run whose NaNs follow `nans`, with what its oracle checks covered.
pub fn run_nans(m: &Module, f: FuncId, args: &[u64], limit: u64, nans: Nans) -> (Report, Checked) {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            core: Core {
                nans,
                ..Core::default()
            },
            ..WorldInput::default()
        },
    )
}
/// Run a work-count case, counting executed explicit copies of `bytes` bytes.
pub fn run_counting_copies(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    nans: Nans,
    bytes: u64,
) -> (Report, Checked) {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            core: Core {
                nans,
                copy_size: Some(bytes),
                ..Core::default()
            },
            ..WorldInput::default()
        },
    )
}

/// How a counted call entered its callee.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum CallKey {
    Direct(FuncId),
    /// Through a code pointer, at a call site of `signature`.
    Indirect {
        signature: SigId,
        callee: FuncId,
    },
    /// A finalizer the cleanup worklist entered.
    Hook(FuncId),
}

/// A run that counts every call into a function body by [`CallKey`]; engine
/// operations are not counted.
pub fn run_counting_calls(m: &Module, f: FuncId, args: &[u64], limit: u64) -> (Report, Checked) {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            core: Core {
                count_calls: true,
                ..Core::default()
            },
            ..WorldInput::default()
        },
    )
}

/// Each described instance's code revision, supplied by the program's reach.
pub type Revisions = std::collections::BTreeMap<ContentHash, ContentHash>;
/// A run whose descriptors' revision carriers hold the supplied revisions.
pub fn run_revisions(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    revisions: &Revisions,
) -> Report {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            revisions: Some(revisions),
            ..WorldInput::default()
        },
    )
    .0
}
/// A host caller's return place and explicit instruction allowance. The place is
/// frame memory outside logical admission, just as a native caller's stack place.
/// Its pointer is supplied before `args`; its bytes are copied back after the run.
/// Its descriptors' revision carriers hold `revisions`.
#[allow(clippy::too_many_arguments)]
pub fn run_nans_into(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    nans: Nans,
    destination: Option<&mut [u8]>,
    instructions: u64,
    revisions: &Revisions,
) -> (Report, Checked) {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            core: Core {
                nans,
                instructions,
                ..Core::default()
            },
            destination,
            revisions: Some(revisions),
            ..WorldInput::default()
        },
    )
}

/// Launch an evaluator with an artifact or embedder identity captured before entry.
pub fn run_launch(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    argv: &[&str],
    launch: &hirsel_core_ids::launch::Metadata,
) -> Report {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            argv,
            launch: Some(launch),
            ..WorldInput::default()
        },
    )
    .0
}
/// Run against supplied input bytes and environment. The evaluator reads no host
/// process state. An environment supplied here has designation zero.
pub fn run_stdio(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    stdin: &[u8],
    env: Option<hirsel_core_net::EnvSnapshot>,
) -> Report {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            stdin,
            env,
            ..WorldInput::default()
        },
    )
    .0
}

#[derive(Default)]
struct WorldInput<'a> {
    startup: Option<(u64, u64, u64)>,
    serving: Option<serving::Activation>,
    compiler: Option<CompilerGrant>,
    core: Core<'a>,
    network: Option<Network>,
    network_out: Option<&'a mut Network>,
    launch: Option<&'a hirsel_core_ids::launch::Metadata>,
    revisions: Option<&'a Revisions>,
    argv: &'a [&'a str],
    env: Option<hirsel_core_net::EnvSnapshot>,
    stdin: &'a [u8],
    terminals: [bool; 3],
    destination: Option<&'a mut [u8]>,
    events: bool,
    process_entry: bool,
    omit_cleanup_trace: bool,
    /// PROG-3: render `main`'s `Error(e)` with this program, before the run's
    /// memory is released, into the slot.
    error_text: Option<ErrorText<'a>>,
}
/// What a run of the pure core is set up with, whatever host it sits on.
struct Core<'a> {
    map_hash_key: Option<[u8; 16]>,
    meter: Option<StepMeter>,
    #[cfg(feature = "map-observation")]
    observe_maps: bool,
    injection: Option<(usize, bool)>,
    nans: Nans,
    /// The executed-instruction budget.
    instructions: u64,
    /// Optional wall-clock execution deadline (`hirsel test --test-timeout`).
    wall_deadline: Option<std::time::Instant>,
    copy_size: Option<u64>,
    count_calls: bool,
    sites: &'a [u64],
    /// Test mode: check each call's loans and each activation's role footprints
    /// (crate docs, "Loans" and "Roles"). A pure run for a constant leaves it off.
    checks: bool,
    /// The deepest the activation stack may go; one more call stops the run.
    activations: usize,
}
impl Default for Core<'_> {
    fn default() -> Self {
        Self {
            map_hash_key: None,
            meter: None,
            #[cfg(feature = "map-observation")]
            observe_maps: false,
            injection: None,
            nans: Nans::Canonical,
            instructions: u64::MAX,
            wall_deadline: None,
            copy_size: None,
            count_calls: false,
            sites: &[],
            checks: true,
            activations: usize::MAX,
        }
    }
}
/// The entry's text program for `Error(e)` and where its text goes (PROG-3).
pub type ErrorText<'a> = (&'a hirsel_core_layout::show::Show, &'a mut Option<String>);

fn ptr(blk: usize, off: u64) -> u64 {
    ((blk as u64 + 1) << 32) | off
}
fn split(p: u64) -> (usize, usize) {
    assert!(p >> 32 != 0, "{p:#x} is not a memory pointer");
    (((p >> 32) - 1) as usize, (p & 0xffff_ffff) as usize)
}
fn bytes_of(t: Ty) -> usize {
    (width(t) / 8) as usize
}
fn cause(r: RaiseCause) -> &'static str {
    match r {
        RaiseCause::Unwrap(_) => "Unwrap",
        RaiseCause::Bounds => "Bounds",
        RaiseCause::Fail(_) | RaiseCause::Assert { .. } => "Fail",
        RaiseCause::Capacity { .. } => "Capacity",
    }
}

fn range(t: Ty) -> (i128, i128) {
    let (signed, w) = t.int().unwrap();
    if signed {
        (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1)
    } else {
        (0, (1i128 << w) - 1)
    }
}

/// What a harness reading `x` as a result of type `t` observes: a float as
/// `reinterpret` gives its bits (a NaN as the canonical one, FORM #97), else `x`.
pub fn observed(t: Ty, x: u64) -> u64 {
    if t.is_float() {
        bits(t, float(t, x))
    } else {
        x
    }
}

/// A run-line literal of type `t`: decimal floats or the constant syntax.
pub fn scalar(t: Ty, s: &str) -> u64 {
    if t.is_float() && !s.starts_with("0x") {
        return if is_f32(t) {
            let f: f32 = s.parse().unwrap_or_else(|_| panic!("bad float `{s}`"));
            u64::from(f.to_bits())
        } else {
            let f: f64 = s.parse().unwrap_or_else(|_| panic!("bad float `{s}`"));
            f.to_bits()
        };
    }
    hirsel_core_ir::text::parse_constant(t, s).unwrap_or_else(|e| panic!("{e}"))
}

fn width(t: Ty) -> u32 {
    match t {
        Ty::Scalar(s) => s.size() as u32 * 8,
        Ty::Ptr(_) => 64,
        Ty::Vector(v) => v.size() as u32 * 8,
    }
}
fn mask(t: Ty, x: u64) -> u64 {
    let w = width(t);
    if w == 64 { x } else { x & ((1 << w) - 1) }
}
/// The integer value of `x` read at `t`.
fn int(t: Ty, x: u64) -> i128 {
    match t.int() {
        Some((true, w)) => i128::from(((x << (64 - w)) as i64) >> (64 - w)),
        _ => i128::from(x),
    }
}
/// `v` as bits of `t`, or None when it does not fit.
fn fit(t: Ty, v: i128) -> Option<u64> {
    let (signed, w) = t.int()?;
    let (lo, hi) = if signed {
        (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1)
    } else {
        (0, (1i128 << w) - 1)
    };
    (lo..=hi).contains(&v).then(|| mask(t, v as u64))
}
