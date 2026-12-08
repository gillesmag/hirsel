//! A pure run (COMPTIME-DIRECTION 3.2): one call on the pure core with nothing
//! under it, on the calling thread, the way a constant's initializer runs.
use super::*;

/// A pure run ends here without taking a guest failure edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PureStop {
    /// The enclosing task retains its own failure or host stop.
    Enclosing,
    OutOfTime,
    Capacity,
    Activations,
    HostMemory,
    /// An address formed through a null pointer (FAIL-15).
    Null,
    /// A worklist frame mismatch or malformed runtime code invariant (`Code`).
    Code,
    Closed,
    Foreign,
    WorldOperation,
    WorldHandle,
}

/// Admission requests made by a pure run embedded in another task.
#[derive(Clone, Copy, Debug)]
pub enum PureOperation {
    Enter(FuncId),
    Instruction(FuncId),
    Steps(u64),
    Bytes(u64),
    Cleanup,
}

/// The enclosing task keeps its own refusal in its ordinary failure channel.
/// A frame reservation covers the function's registers, slots, return
/// continuation and scratch. The caller supplies its price for the prepared
/// function. Standalone computed constants use MEM-34 and have no enclosing task.
pub trait PureScope {
    /// Check the enclosing task before this operation. The task retains its
    /// own step and capacity accounts. Frame storage is leased separately.
    fn admit(&self, operation: PureOperation) -> Result<(), EnclosingRefusal>;
    fn reserve(&self, workspace: PureWorkspace) -> Result<(), WorkspaceCapacity>;
    fn release(&self, workspace: PureWorkspace);
}

/// Logical evaluator workspace, priced by the enclosing caller independently
/// of MEM-34 heap charges. A cleanup slot holds one pending traversal item.
#[derive(Clone, Copy, Debug)]
pub enum PureWorkspace {
    Frame(FuncId),
    CleanupSlots(usize),
}

#[derive(Clone, Copy, Debug)]
pub struct EnclosingRefusal;

#[derive(Clone, Copy, Debug)]
pub struct WorkspaceCapacity;

pub(super) struct FrameReservation<'a> {
    function: FuncId,
    scope: &'a dyn PureScope,
}

impl Drop for FrameReservation<'_> {
    fn drop(&mut self) {
        self.scope.release(PureWorkspace::Frame(self.function));
    }
}

/// What a pure run ended with.
#[derive(Debug)]
pub struct PureRun {
    pub outcome: Outcome<PureStop>,
    /// The destination's bytes, when the result is an aggregate.
    pub destination: Option<Vec<u8>>,
    /// The bytes a returned `String` or `FrozenBytes` holds (LANG-20's static
    /// computed constants), read through its carrier before the run's storage ends.
    pub held_bytes: Option<Vec<u8>>,
    /// The bytes charged to the run's limit when it ended.
    pub used: u64,
    pub peak_reserved: u64,
    pub steps: u64,
    /// Executed IR instructions.
    pub instructions: u64,
    /// The failure's chain, primary first: each cause's kind, message words,
    /// site and PROG-3 detail.
    pub chain: Vec<String>,
    /// The closed-list function ([`hirsel_core_ir::CLOSED`]) whose reach stopped
    /// the run (`Outcome::Stopped(PureStop::Closed)`).
    pub reached: Option<&'static str>,
    /// The bodiless (foreign) function whose call stopped the run
    /// (`Outcome::Stopped(PureStop::Foreign)`).
    pub foreign: Option<FuncId>,
    /// The calls from the entry to where the run stopped, or to the site of its
    /// failure's primary cause, innermost first; empty when it returned.
    pub calls: Vec<FuncId>,
    /// The host instructions retired on the caller during the run (G1).
    #[cfg(feature = "host-instructions")]
    pub host: u64,
}

impl PureRun {
    fn refused(stop: PureStop, steps: u64) -> Self {
        Self {
            outcome: Outcome::Stopped(stop),
            destination: None,
            held_bytes: None,
            used: 0,
            peak_reserved: 0,
            steps,
            instructions: 0,
            chain: Vec::new(),
            reached: None,
            foreign: None,
            calls: Vec::new(),
            #[cfg(feature = "host-instructions")]
            host: 0,
        }
    }
}

/// What a pure run executes on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Engine {
    /// The flat engine (E3, COMPTIME-DIRECTION 3.2): what a pure run, and so a
    /// constant's initializer, runs on.
    Flat,
    /// The tree walker: the flat engine's differential oracle, for tests.
    #[cfg(any(test, feature = "map-observation"))]
    Tree,
}

/// How a pure run runs.
#[derive(Clone, Copy, Debug)]
pub struct PureInput {
    /// The run's byte limit.
    pub limit: u64,
    /// The run's call-depth bound.
    pub activations: usize,
    /// The test-mode loan and role checks.
    pub checks: bool,
    /// The run's executed-instruction budget; exhaustion stops the run with OutOfTime.
    pub instructions: u64,
    pub engine: Engine,
    /// The run's map hash key; a fresh one when `None`.
    pub map_hash_key: Option<[u8; 16]>,
    /// MEM-34: the run's root step bound. With one, the run is a constant's:
    /// entering it takes a step, and a step past the root bound, a reservation
    /// from it larger than it has left, or a refused admission against the root
    /// limit stops the run (`OutOfTime`, `Capacity`), which nothing in it sees.
    pub steps: Option<u64>,
    /// Price work at one step per unit, as a validation hook's schedule does,
    /// instead of MEM-30's quanta.
    pub unit_work: bool,
}

impl PureInput {
    /// MEM-34's constant budget: 2^24 steps, 64 MiB and 4,096 activations.
    pub fn constant() -> Self {
        Self {
            limit: 64 << 20,
            activations: 4096,
            steps: Some(1 << 24),
            ..Self::default()
        }
    }
}

impl Default for PureInput {
    fn default() -> Self {
        Self {
            limit: u64::MAX,
            activations: usize::MAX,
            checks: false,
            instructions: u64::MAX,
            engine: Engine::Flat,
            map_hash_key: None,
            steps: None,
            unit_work: false,
        }
    }
}

/// A module ready for pure runs: its layouts, its layout constants resolved to
/// them (`native_layout::resolve`) and its items' sites. A compiler evaluating
/// constants prepares its module once and runs each initializer against it.
pub struct PureModule<'a> {
    module: std::borrow::Cow<'a, Module>,
    recipes: Vec<RecipeRow>,
    sites: Vec<u64>,
    lowered: flat::Cache,
}

impl PureModule<'static> {
    /// Prepare a module the run owns.
    pub fn owned(m: Module) -> Self {
        let recipes = compute(&m.types).expect("layouts");
        let module = hirsel_core_ir::native_layout::resolve(std::borrow::Cow::Owned(m), &recipes);
        let sites = hirsel_core_ir::source::module_sites(&module);
        Self {
            lowered: flat::cache(&module),
            module,
            recipes,
            sites,
        }
    }
}

impl<'a> PureModule<'a> {
    pub fn new(m: &'a Module) -> Self {
        let recipes = compute(&m.types).expect("layouts");
        let module =
            hirsel_core_ir::native_layout::resolve(std::borrow::Cow::Borrowed(m), &recipes);
        let sites = hirsel_core_ir::source::module_sites(&module);
        Self {
            lowered: flat::cache(&module),
            module,
            recipes,
            sites,
        }
    }
}

/// Run `f` on the pure core alone: no scheduler, threads, network or provider,
/// so a world operation or handle stops the run.
pub fn run_pure(m: &PureModule<'_>, f: FuncId, args: &[u64], input: PureInput) -> PureRun {
    pure_root(m, f, args, &input, None, None, None)
}

/// Execute inside an enclosing task. An enclosing refusal is terminal and
/// bypasses guest failure edges just as it does in the standalone executor.
pub fn run_pure_scoped(
    m: &PureModule<'_>,
    f: FuncId,
    args: &[u64],
    input: PureInput,
    scope: &dyn PureScope,
) -> PureRun {
    let input = PureInput {
        engine: Engine::Flat,
        ..input
    };
    pure_root(m, f, args, &input, Some(scope), None, None)
}

/// A run embedded in a host reader (HCFG-VALIDATE-1): it installs its own
/// arguments, its heap, frames and cleanup share one byte account, and it
/// reads the run's memory once the run ends.
pub(super) trait Embed<'m> {
    /// The one account the run's storage and workspace are charged to.
    fn root(&self) -> Limit;
    /// Place the arguments in the run's memory and return its argument words.
    fn install(&mut self, m: &mut Machine<'m, Pure<'m>>) -> Vec<u64>;
    /// Read the run's memory after it returned, failed or stopped, with the
    /// entry's result destination, if it has one.
    fn finish(&mut self, m: &Machine<'m, Pure<'m>>, destination: Option<u64>);
    fn cause_text<'a>(
        &self,
        _machine: &'a Machine<'m, Pure<'m>>,
        cause: &Cause,
    ) -> std::borrow::Cow<'a, str> {
        cause.kind.into()
    }
}

/// Each function's HCFG-VALIDATE-1 activation price, `64 + 8 × values + 16 ×
/// addresses + slots`; `None` for a function without a body.
pub(super) fn frame_prices(prepared: &PureModule<'_>) -> Vec<Option<u64>> {
    let core = Core::default();
    let m = prepared.module.as_ref();
    let recipes = std::borrow::Cow::Borrowed(prepared.recipes.as_slice());
    let host = Pure {
        lowered: &prepared.lowered,
        scope: None,
        pending: None,
        budget: false,
        unit_work: false,
        embedded: true,
        eval_host: None,
        reached: None,
        foreign: None,
        calls: Vec::new(),
        stopped_calls: None,
    };
    let mach = Machine::with_host(m, recipes, 0, &core, host);
    m.functions
        .iter()
        .map(|f| {
            let b = f.body.as_ref()?;
            let slots = b.slots.iter().map(|&p| mach.place_size(p)).sum::<u64>();
            Some(64 + 8 * b.values.len() as u64 + 16 * b.addresses.len() as u64 + slots)
        })
        .collect()
}

pub(super) fn run_embedded<'m>(
    m: &'m PureModule<'_>,
    f: FuncId,
    input: PureInput,
    scope: &'m dyn PureScope,
    embed: &mut dyn Embed<'m>,
) -> PureRun {
    pure_root(m, f, &[], &input, Some(scope), Some(embed), None)
}

pub(super) fn run_with_eval_host<'m>(
    m: &'m PureModule<'_>,
    f: FuncId,
    input: &PureInput,
    scope: &'m dyn PureScope,
    host: &'m mut dyn crate::eval_host::EvalHost,
) -> PureRun {
    pure_root(m, f, &[], input, Some(scope), None, Some(host as *mut _))
}

fn pure_root<'m>(
    prepared: &'m PureModule<'_>,
    f: FuncId,
    args: &[u64],
    input: &PureInput,
    scope: Option<&'m dyn PureScope>,
    mut embed: Option<&mut dyn Embed<'m>>,
    eval_host: Option<*mut (dyn crate::eval_host::EvalHost + 'm)>,
) -> PureRun {
    #[cfg(feature = "host-instructions")]
    let (counter, before) = {
        let counter = hirsel_intern::instructions::InstructionCounter::open().unwrap();
        let before = counter.read().unwrap();
        (counter, before)
    };
    // An entry refused by the parent must not allocate a machine, install
    // module data or copy the caller's arguments.
    let mut entry_steps = 0;
    let entry = (|| {
        check_enclosing(scope, PureOperation::Enter(f))?;
        if let Some(left) = input.steps {
            check_enclosing(scope, PureOperation::Steps(1))?;
            if left == 0 {
                return Err(PureStop::OutOfTime);
            }
            entry_steps = 1;
        }
        admit_frame(
            scope,
            f,
            input.instructions,
            prepared.module.functions[f.index()].body.is_some(),
            0,
            input.activations,
        )
    })();
    let pending = match entry {
        Ok(lease) => lease,
        Err(stop) => return PureRun::refused(stop, entry_steps),
    };
    let core = Core {
        checks: input.checks,
        instructions: input.instructions,
        activations: input.activations,
        map_hash_key: input.map_hash_key,
        sites: &prepared.sites,
        ..Core::default()
    };
    let m = prepared.module.as_ref();
    let recipes = std::borrow::Cow::Borrowed(prepared.recipes.as_slice());
    let host = Pure {
        lowered: &prepared.lowered,
        scope,
        pending,
        budget: input.steps.is_some(),
        unit_work: input.unit_work,
        embedded: embed.is_some(),
        eval_host,
        reached: None,
        foreign: None,
        calls: Vec::new(),
        stopped_calls: None,
    };
    let mut mach = Machine::with_host(m, recipes, input.limit, &core, host);
    if let Some(embed) = &embed {
        mach.root = Some(embed.root());
    }
    let mut t = mach.root_task(0);
    if let Some(left) = input.steps {
        let id = mach.open_steps(Some(ROOT_STEPS), left - entry_steps, None);
        mach.steps = entry_steps;
        t.slice_steps = entry_steps;
        t.step_bounds.push(StepBound { id });
    }
    let mut destination = None;
    let run = (|| {
        mach.install_statics();
        mach.install_descriptors(None);
        destination = mach.destination(f, None);
        let installed = match &mut embed {
            Some(embed) => embed.install(&mut mach),
            None => args.to_vec(),
        };
        let arguments: Vec<u64> = destination.into_iter().chain(installed).collect();
        match input.engine {
            Engine::Flat => mach.execute(&mut t, f, &arguments),
            #[cfg(any(test, feature = "map-observation"))]
            Engine::Tree => mach.call(&mut t, f, &arguments),
        }
    })();
    if let Some(embed) = &mut embed {
        embed.finish(&mach, destination);
    }
    let outcome = match run {
        Ok(()) => Outcome::Returned(std::mem::take(&mut mach.results)),
        Err(Stop::Run(reason)) => Outcome::Stopped(reason),
        Err(_) => Outcome::Failed(
            t.chain
                .iter()
                .map(|cause| match &embed {
                    Some(embed) => embed.cause_text(&mach, cause).into_owned(),
                    None => cause.kind.into(),
                })
                .collect(),
        ),
    };
    if !matches!(outcome, Outcome::Returned(_)) {
        destination = None;
    }
    let calls = match outcome {
        Outcome::Returned(_) => Vec::new(),
        Outcome::Stopped(_) => mach.host.stopped_calls.take().unwrap_or_default(),
        _ => std::mem::take(&mut mach.host.calls),
    };
    #[cfg(feature = "host-instructions")]
    let host = counter.read().unwrap() - before;
    let held_bytes = match (&outcome, destination) {
        (Outcome::Returned(_), Some(at)) => mach.held_bytes(f, at),
        _ => None,
    };
    PureRun {
        #[cfg(feature = "host-instructions")]
        host,
        outcome,
        held_bytes,
        destination: destination.map(|at| std::mem::take(&mut mach.mem[split(at).0].bytes)),
        used: mach.root().used(),
        peak_reserved: mach.peak_reserved,
        steps: mach.steps,
        instructions: core.instructions - mach.instructions,
        chain: t
            .chain
            .iter()
            .map(|c| {
                format!(
                    "{} {:?} {:?} {:?}",
                    c.kind,
                    c.message,
                    c.site,
                    c.detail.as_str()
                )
            })
            .collect(),
        reached: mach
            .host
            .reached
            .map(|i| hirsel_core_ir::CLOSED[usize::from(i)]),
        foreign: mach.host.foreign,
        calls,
    }
}

impl<'m, H: Host<'m>> Machine<'m, H> {
    /// The bytes the carrier at `at`, `f`'s result, holds when that result is a
    /// `String` (`{data, length, capacity}`) or a `FrozenBytes` (`{data,
    /// metadata, capacity}`, its length in the capacity word when the metadata's
    /// low bit marks static storage, else the metadata halved).
    fn held_bytes(&self, f: FuncId, at: u64) -> Option<Vec<u8>> {
        let signature = &self.m.signatures[self.m.functions[f.index()].signature.index()];
        let ty = signature.dest?;
        let frozen = match &self.m.types[ty.index()].held {
            Some(FieldTy::Seq(item))
                if **item == FieldTy::Scalar(hirsel_core_layout::Scalar::U8) =>
            {
                false
            }
            Some(FieldTy::FrozenBytes) => true,
            _ => return None,
        };
        let data = self.load(at, 8);
        let word = self.load(at + 8, 8);
        let len = match frozen {
            false => word,
            true if word & 1 != 0 => self.load(at + 16, 8),
            true => word >> 1,
        };
        if len == 0 {
            return Some(Vec::new());
        }
        Some(self.get(data, len as usize).to_vec())
    }
}

/// The id of a constant's root step bound (MEM-34), which no `bound steps`
/// scope's id reaches.
pub(super) const ROOT_STEPS: u64 = u64::MAX;

/// The host of a pure run: one task, no scheduler, threads, network or
/// provider. A world operation or handle stops the run.
pub(super) struct Pure<'m> {
    pub(super) lowered: &'m flat::Cache,
    pub(super) scope: Option<&'m dyn PureScope>,
    pub(super) pending: Option<FrameReservation<'m>>,
    /// The run is a constant's (MEM-34): a refused root admission stops it.
    budget: bool,
    /// Work takes one step per unit (`PureInput::unit_work`).
    unit_work: bool,
    /// The run is a validation hook's or an evaluated guest's: `code.revision`
    /// reads its descriptor (HCFG-VALIDATE-1), where a constant's run stops at
    /// it as at every closed-list function (LANG-20).
    embedded: bool,
    /// Optional host-call table for `hirsel eval`; always `None` on pure runs.
    pub(super) eval_host: Option<*mut (dyn crate::eval_host::EvalHost + 'm)>,
    /// The closed-list function that stopped the run.
    reached: Option<u8>,
    /// The foreign function that stopped the run.
    foreign: Option<FuncId>,
    /// The activations, innermost first, when the primary cause was recorded.
    calls: Vec<FuncId>,
    stopped_calls: Option<Vec<FuncId>>,
}

fn check_enclosing(scope: Option<&dyn PureScope>, op: PureOperation) -> Result<(), PureStop> {
    if let Some(scope) = scope {
        scope.admit(op).map_err(|_| PureStop::Enclosing)?;
    }
    Ok(())
}

fn admit_frame(
    scope: Option<&dyn PureScope>,
    function: FuncId,
    instructions: u64,
    has_body: bool,
    depth: usize,
    activations: usize,
) -> Result<Option<FrameReservation<'_>>, PureStop> {
    if instructions == 0 && has_body {
        return Err(PureStop::OutOfTime);
    }
    let lease = if let Some(scope) = scope {
        scope
            .reserve(PureWorkspace::Frame(function))
            .map_err(|_| PureStop::Capacity)?;
        Some(FrameReservation { function, scope })
    } else {
        None
    };
    if depth >= activations {
        return Err(PureStop::Activations);
    }
    Ok(lease)
}

impl Pure<'_> {
    fn stop_closed(&mut self, index: usize) -> Stop {
        self.reached = Some(index as u8);
        Stop::Run(PureStop::Closed)
    }

    pub(super) fn admit(&self, op: PureOperation) -> X<()> {
        check_enclosing(self.scope, op).map_err(Stop::Run)
    }
}

impl<'m> Machine<'m, Pure<'m>> {
    pub(super) fn reserve_frame(&mut self, t: &Task, f: FuncId) -> X<()> {
        self.host.pending = admit_frame(
            self.host.scope,
            f,
            self.instructions,
            self.m.functions[f.index()].body.is_some(),
            t.at.len(),
            self.activations,
        )
        .map_err(Stop::Run)?;
        Ok(())
    }
}

impl<'m> Host<'m> for Pure<'m> {
    const PURE: bool = true;
    fn constant_budget(&self) -> bool {
        self.budget
    }
    fn admit_operation(&self, operation: PureOperation) -> X<()> {
        self.admit(operation)
    }
    fn work_steps(&self, work: hirsel_core_ids::work_steps::Work, units: &[u64]) -> u64 {
        if self.unit_work {
            units.iter().fold(0, |sum: u64, &n| sum.saturating_add(n))
        } else {
            work.steps_sum(units)
        }
    }
    fn prepare_finalizer(m: &mut Machine<'m, Self>, t: &Task, f: FuncId) -> X<()> {
        m.reserve_frame(t, f)
    }
    fn current(&self) -> usize {
        0
    }
    fn event(_: &mut Machine<'m, Self>, _: u8, _: u64, _: u64) {}
    fn drain_refunds(_: &mut Machine<'m, Self>) {}
    fn defer_refund(_: &mut Machine<'m, Self>, _: &Limit, _: u64) -> bool {
        false
    }
    fn hand_over(_: &mut Machine<'m, Self>, _: &Limit, _: &Limit) {
        unreachable!("a pure run has one task")
    }
    fn slice_end(_: &mut Machine<'m, Self>) {}
    fn enter_call(_: &mut Machine<'m, Self>, _: &Task, _: usize) {}
    fn rt(m: &mut Machine<'m, Self>, _: &mut Task, op: RtOp, a: &[u64]) -> X<Vec<u64>> {
        match op {
            RtOp::CodeBind => Ok(vec![a[0] | 1]),
            RtOp::CodeRevision if m.host.embedded => Ok(vec![m.code_revision(a[0], a[1])]),
            RtOp::CodeRevision => {
                let index = hirsel_core_ir::CLOSED
                    .iter()
                    .position(|&name| name == "code.revision")
                    .expect("LANG-20 includes code.revision");
                Err(m.host.stop_closed(index))
            }
            RtOp::StaticString => Ok(vec![a[0], 0]),
            RtOp::DropStaticStrings => Ok(vec![]),
            RtOp::ShareStaticFrozen => Ok(vec![u64::from(
                a[0] == hirsel_core_layout::FROZEN_STATIC_UNCHARGED,
            )]),
            RtOp::ByteCapacity { .. } => Ok(vec![a[0]]),
            RtOp::StaticFrozen => Ok(vec![a[0], a[1]]),
            RtOp::ReleaseStaticBytes => Ok(vec![]),
            _ => Err(Stop::Run(PureStop::WorldOperation)),
        }
    }
    fn drop_handle(_: &mut Machine<'m, Self>, _: &mut Task, _: u64, _: Handle) -> X<bool> {
        Err(Stop::Run(PureStop::WorldHandle))
    }
    fn drop_code(_: &mut Machine<'m, Self>, _: &mut Task, _: u64) -> X<bool> {
        Err(Stop::Run(PureStop::WorldHandle))
    }
    fn refused(m: &Machine<'m, Self>, l: &Limit) -> X<()> {
        if m.host.budget && Arc::ptr_eq(&l.0, &m.root().0) {
            return Err(Stop::Run(PureStop::Capacity));
        }
        Ok(())
    }
    fn closed(m: &mut Machine<'m, Self>, i: u8) -> X<()> {
        if m.host.embedded && hirsel_core_ir::CLOSED.get(usize::from(i)) == Some(&"code.revision") {
            return Ok(());
        }
        Err(m.host.stop_closed(usize::from(i)))
    }
    fn bodiless(m: &mut Machine<'m, Self>, _: &Task, f: FuncId) -> Stop {
        let function = &m.m.functions[f.index()];
        let definition = &m.m.instances[function.instance.index()].definition;
        if let Some(index) = hirsel_core_ir::CLOSED
            .iter()
            .position(|entry| definition.is_core(entry))
        {
            return m.host.stop_closed(index);
        }
        m.host.foreign = Some(f);
        Stop::Run(PureStop::Foreign)
    }
    fn run_stopped(m: &mut Machine<'m, Self>, t: &Task) {
        if m.host.stopped_calls.is_none() {
            m.host.stopped_calls = Some(t.at.iter().rev().map(|here| here.f).collect());
        }
    }
    fn failing(m: &mut Machine<'m, Self>, t: &Task) {
        if t.chain.is_empty() {
            m.host.calls = t.at.iter().rev().map(|h| h.f).collect();
        }
    }
}
