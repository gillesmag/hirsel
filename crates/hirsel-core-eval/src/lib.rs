mod argon2;
mod blocks;
mod chan;
mod conn;
mod convert;
use convert::convert;
mod cleanup;
mod closed;
mod crc;
mod data_decode;
mod descriptors;
mod engine;
pub mod eval_host;
mod exec_ops;
mod field_steps;
mod host_io;
pub use host_io::run_stdio;
mod instructions;
mod memory;
mod metering;
mod writer_callback;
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
use crc::crc_zero_byte;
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
mod world_cores;
pub use world_cores::run_cores;
mod world_ops;
use scheduler::{
    Condition, Link, POLLS_PER_TURN, Rec, Sched, State, TASK_STACK_BASE, TASK_STACK_ROOM, Wait,
    run_world,
};
pub use serving::PlaceProgram;
#[cfg(unix)]
pub use serving::ServingInput;
use world::{CLOSED, *};

pub use map::run_map_hash;
#[cfg(feature = "map-observation")]
pub use map::run_map_observed;

mod net;
mod tcp_options;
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
    Failed(Vec<String>),
    Stopped(S),
}

pub struct Report {
    pub outcome: Outcome,
    pub timed_out: bool,
    pub steps: u64,
    pub step_floor: u64,
    pub step_refusal: Option<Anchor>,
    pub used: u64,
    pub peak_reserved: u64,
    pub trace: Vec<u64>,
    pub admissions: usize,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub sites: Vec<Option<Anchor>>,
    pub details: Vec<Option<String>>,
    pub heads: Vec<String>,
    pub events: Vec<Event>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Checked {
    pub instructions: u64,
    pub steps: u64,
    pub loans: u64,
    pub roles: u64,
    pub copies: u64,
    pub calls: BTreeMap<CallKey, u64>,
    pub task_stack_peak: usize,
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
const CHAN_BASE: u64 = 0x30_0000;
const LATEST_BASE: u64 = 0x40_0000;
use conn::{Latest, POSTED_BASE, PostedReg};
const ENV_BASE: u64 = 0x70_0000;

mod cause_value;
use cause_value::*;

#[derive(Debug)]
enum Stop {
    Run(PureStop),
    Cause(&'static str),
    Chained,
}
type X<T> = Result<T, Stop>;

struct RunStop(&'static str);
struct TimedOut;

struct Res {
    grant: u64,
    creator: usize,
    settled: bool,
    cell_used: bool,
}
#[derive(Clone, Debug)]
struct Limit(Arc<LimitRecord>);

#[derive(Debug)]
struct LimitRecord {
    initial: u64,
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

    fn add(&self, n: u64) {
        self.0.state.lock().unwrap().used += n;
    }
}

impl Drop for LimitRecord {
    fn drop(&mut self) {
        // Drop forwarding chain iteratively to avoid recursive stack overflow.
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
struct Cell {
    limit: Limit,
    amount: u64,
    resource: bool,
}
struct Reservation {
    limit: Limit,
    stack_released: bool,
    chain: Vec<Cause>,
    cells: Vec<(Limit, u64)>,
}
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
    chain: Vec<Cause>,
    cells: Vec<(Limit, u64)>,
    obligations: Vec<Option<Cell>>,
    reserved: Vec<Reservation>,
    at: Vec<Here>,
    k: usize,
    shield: u32,
}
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
    own: Limit,
    joined: bool,
    unit_owner: Option<usize>,
    end_taken: bool,
    crossed_result: Option<conn::Item>,
    unit_limit: Option<Limit>,
    end_kept: u64,
    cells: Vec<(Limit, u64)>,
    primary: Option<Cell>,
    chain: Vec<Cause>,
    steps: Option<(u64, u64)>,
    cores_loan: Option<usize>,
}

type FieldSteps = (bool, Box<[Box<[(u64, At)]>]>);

#[derive(Clone, Copy)]
enum At {
    Decl(TypeRef),
    Box(TypeRef),
    Ptr(TypeRef),
    Counted(TypeRef),
    Node(TypeRef),
    Env(TypeRef),
    PtrVal(PtId),
    Array(usize),
    Carrier(usize),
    Storage(usize),
    StorageRegion(usize, u32),
    MapEntry(usize),
    Words,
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
    recipes: std::borrow::Cow<'m, [RecipeRow]>,
    writer_tables: HashMap<RtOp, Arc<[u8]>>,
    show_programs: HashMap<cause_value::Shown, Vec<u8>>,
    mem: Blocks,
    root: Option<Limit>,
    step_book: step_accounts::StepBook,
    peak_reserved: u64,
    regions: Vec<Vec<usize>>,
    causes: HashMap<u64, DeliveredCauses>,
    arrays: Vec<(FieldTy, u64)>,
    array_steps: Vec<(u64, At)>,
    /// Index 0 is always `Seq(u8)`.
    carriers: Vec<FieldTy>,
    carrier_regions: Vec<Vec<hirsel_core_layout::storage::StorageRegion>>,
    trace: Option<Vec<u64>>,
    dests: u64,
    glue: Vec<GlueEntry>,
    admissions: usize,
    instructions: u64,
    wall_deadline: Option<std::time::Instant>,
    owed: u64,
    steps: u64,
    step_floor: u64,
    observe_steps: bool,
    step_injection: Option<u64>,
    step_refusal: Option<Anchor>,
    root_heads: Option<Vec<String>>,
    injection: Option<(usize, bool)>,
    frozen: Vec<(usize, usize, usize)>,
    loans: u64,
    facts: Option<Arc<roles::Facts>>,
    roles: Vec<Option<Arc<[Option<roles::Role>]>>>,
    footprints: Vec<Footprint>,
    role_checks: u64,
    copy_size: Option<u64>,
    copies: u64,
    calls: Option<BTreeMap<CallKey, u64>>,
    inherits: Vec<bool>,
    sites: Arc<[u64]>,
    scrambled: Option<u64>,
    descriptors: Vec<u64>,
    maps: MapKeys,
    checks: bool,
    activations: usize,
    results: Vec<u64>,
    field_steps: Vec<std::cell::OnceCell<FieldSteps>>,
    null_guards: Vec<std::cell::OnceCell<NullGuard>>,
    words: Vec<Vec<u64>>,
    spare: Vec<Vec<u8>>,
    places: Vec<Vec<(u64, At)>>,
    host: H,
}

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

struct WorldHost<'m> {
    world: World,
    sched: Sched,
    links: Vec<Option<Link<'m>>>,
    children: Vec<Child>,
    chans: Vec<Chan>,
    conns: Vec<Conn>,
    latests: Vec<Latest>,
    posteds: Vec<PostedReg>,
    task_stack_peak: usize,
    task_call_depth: usize,
}

trait Host<'m>: Sized {
    const PURE: bool = false;
    fn constant_budget(&self) -> bool {
        false
    }
    fn admit_operation(&self, _: PureOperation) -> X<()> {
        Ok(())
    }
    fn work_steps(&self, work: hirsel_core_ids::work_steps::Work, units: &[u64]) -> u64 {
        work.steps_sum(units)
    }
    fn prepare_finalizer(_: &mut Machine<'m, Self>, _: &Task, _: FuncId) -> X<()> {
        Ok(())
    }
    fn current(&self) -> usize;
    fn event(m: &mut Machine<'m, Self>, kind: u8, object: u64, value: u64);
    fn drain_refunds(m: &mut Machine<'m, Self>);
    fn defer_refund(m: &mut Machine<'m, Self>, l: &Limit, n: u64) -> bool;
    fn hand_over(m: &mut Machine<'m, Self>, l: &Limit, parent: &Limit);
    fn withdraw_cells(_: &mut Machine<'m, Self>, _: &Limit) {}
    fn slice_end(m: &mut Machine<'m, Self>);
    fn enter_call(m: &mut Machine<'m, Self>, t: &Task, frame: usize);
    fn rt(m: &mut Machine<'m, Self>, t: &mut Task, op: RtOp, a: &[u64]) -> X<Vec<u64>>;
    fn drop_handle(m: &mut Machine<'m, Self>, t: &mut Task, at: u64, h: Handle) -> X<bool>;
    fn drop_code(m: &mut Machine<'m, Self>, t: &mut Task, at: u64) -> X<bool>;
    fn refused(_: &Machine<'m, Self>, _: &Limit) -> X<()> {
        Ok(())
    }
    fn closed(_: &mut Machine<'m, Self>, _: u8) -> X<()> {
        Ok(())
    }
    fn bodiless(_: &mut Machine<'m, Self>, _: &Task, _: FuncId) -> Stop {
        unreachable!("external functions do not run here")
    }
    fn run_stopped(_: &mut Machine<'m, Self>, _: &Task) {}
    fn failing(_: &mut Machine<'m, Self>, _: &Task) {}
}

use conn::Conn;
use event::*;
pub use hirsel_core_layout::event;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: u8,
    pub task: u64,
    pub object: u64,
    pub value: u64,
    pub source: Option<Anchor>,
}

pub fn run(m: &Module, f: FuncId, args: &[u64], limit: u64) -> Report {
    run_injected(m, f, args, limit, None)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nans {
    Canonical,
    /// Assigns distinct noncanonical quiet NaNs on float stores to catch type-punning observers.
    Scrambled,
}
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum CallKey {
    Direct(FuncId),
    Indirect { signature: SigId, callee: FuncId },
    Hook(FuncId),
}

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

pub type Revisions = std::collections::BTreeMap<ContentHash, ContentHash>;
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
#[derive(Default)]
struct WorldInput<'a> {
    startup: Option<(u64, u64, u64)>,
    serving: Option<serving::Activation>,
    compiler: Option<CompilerGrant>,
    core: Core<'a>,
    network: Option<Network>,
    network_out: Option<&'a mut Network>,
    launch: Option<&'a hirsel_core_ids::launch::Metadata>,
    cores: Option<u32>,
    revisions: Option<&'a Revisions>,
    argv: &'a [&'a str],
    env: Option<hirsel_core_net::EnvSnapshot>,
    stdin: &'a [u8],
    terminals: [bool; 3],
    destination: Option<&'a mut [u8]>,
    events: bool,
    process_entry: bool,
    omit_cleanup_trace: bool,
    error_text: Option<ErrorText<'a>>,
}
struct Core<'a> {
    map_hash_key: Option<[u8; 16]>,
    meter: Option<StepMeter>,
    #[cfg(feature = "map-observation")]
    observe_maps: bool,
    injection: Option<(usize, bool)>,
    nans: Nans,
    instructions: u64,
    wall_deadline: Option<std::time::Instant>,
    copy_size: Option<u64>,
    count_calls: bool,
    sites: &'a [u64],
    checks: bool,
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

pub fn observed(t: Ty, x: u64) -> u64 {
    if t.is_float() {
        bits(t, float(t, x))
    } else {
        x
    }
}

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
fn int(t: Ty, x: u64) -> i128 {
    match t.int() {
        Some((true, w)) => i128::from(((x << (64 - w)) as i64) >> (64 - w)),
        _ => i128::from(x),
    }
}
fn fit(t: Ty, v: i128) -> Option<u64> {
    let (signed, w) = t.int()?;
    let (lo, hi) = if signed {
        (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1)
    } else {
        (0, (1i128 << w) - 1)
    };
    (lo..=hi).contains(&v).then(|| mask(t, v as u64))
}
