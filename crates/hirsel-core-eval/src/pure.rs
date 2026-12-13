use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PureStop {
    Enclosing,
    OutOfTime,
    Capacity,
    Activations,
    HostMemory,
    Instructions,
    Null,
    Code,
    Closed,
    Foreign,
    WorldOperation,
    WorldHandle,
}

#[derive(Clone, Copy, Debug)]
pub enum PureOperation {
    Enter(FuncId),
    Instruction(FuncId),
    Steps(u64),
    Bytes(u64),
    Cleanup,
}

pub trait PureScope {
    fn admit(&self, operation: PureOperation) -> Result<(), EnclosingRefusal>;
    fn reserve(&self, workspace: PureWorkspace) -> Result<(), WorkspaceCapacity>;
    fn release(&self, workspace: PureWorkspace);
}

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

#[derive(Debug)]
pub struct PureRun {
    pub outcome: Outcome<PureStop>,
    pub destination: Option<Vec<u8>>,
    pub held_bytes: Option<Vec<u8>>,
    pub used: u64,
    pub peak_reserved: u64,
    pub steps: u64,
    pub instructions: u64,
    pub chain: Vec<String>,
    pub reached: Option<&'static str>,
    pub foreign: Option<FuncId>,
    pub calls: Vec<FuncId>,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Engine {
    Flat,
    #[cfg(any(test, feature = "map-observation"))]
    Tree,
}

#[derive(Clone, Copy, Debug)]
pub struct PureInput {
    pub limit: u64,
    pub activations: usize,
    pub checks: bool,
    pub instructions: u64,
    pub engine: Engine,
    pub map_hash_key: Option<[u8; 16]>,
    pub steps: Option<u64>,
    pub unit_work: bool,
}

impl PureInput {
    pub fn constant(policy: hirsel_core_ids::ComptimeEnvelope) -> Self {
        Self {
            limit: policy.bytes,
            activations: policy.activations as usize,
            steps: Some(policy.steps),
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

pub struct PureModule<'a> {
    module: std::borrow::Cow<'a, Module>,
    recipes: Vec<RecipeRow>,
    sites: Vec<u64>,
    lowered: flat::Cache,
}

impl PureModule<'static> {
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

pub fn run_pure(m: &PureModule<'_>, f: FuncId, args: &[u64], input: PureInput) -> PureRun {
    pure_root(m, f, args, &input, None, None, None)
}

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

pub(super) trait Embed<'m> {
    fn root(&self) -> Limit;
    fn install(&mut self, m: &mut Machine<'m, Pure<'m>>) -> Vec<u64>;
    fn finish(&mut self, m: &Machine<'m, Pure<'m>>, destination: Option<u64>);
    fn cause_text<'a>(
        &self,
        _machine: &'a Machine<'m, Pure<'m>>,
        cause: &Cause,
    ) -> std::borrow::Cow<'a, str> {
        cause.kind.into()
    }
}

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
    // Refuse before allocating a machine or copying arguments if parent admission fails.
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
        mach.install_statics()?;
        mach.install_descriptors(None)?;
        destination = mach.destination(f, None)?;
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
    let mut outcome = match run {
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
        (Outcome::Returned(_), Some(at)) => match mach.held_bytes(f, at) {
            Ok(bytes) => bytes,
            Err(stop) => {
                outcome = Outcome::Stopped(stop);
                destination = None;
                None
            }
        },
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
    fn held_bytes(&self, f: FuncId, at: u64) -> Result<Option<Vec<u8>>, PureStop> {
        let signature = &self.m.signatures[self.m.functions[f.index()].signature.index()];
        let Some(ty) = signature.dest else {
            return Ok(None);
        };
        let frozen = match &self.m.types[ty.index()].held {
            Some(FieldTy::Seq(item))
                if **item == FieldTy::Scalar(hirsel_core_layout::Scalar::U8) =>
            {
                false
            }
            Some(FieldTy::FrozenBytes) => true,
            _ => return Ok(None),
        };
        let data = self.load(at, 8);
        let word = self.load(at + 8, 8);
        let len = match frozen {
            false => word,
            true if word & 1 != 0 => self.load(at + 16, 8),
            true => word >> 1,
        };
        if len == 0 {
            return Ok(Some(Vec::new()));
        }
        let len = usize::try_from(len).map_err(|_| PureStop::HostMemory)?;
        let (block, offset) = split(data);
        let bytes = self.mem[block]
            .bytes
            .get(offset..)
            .and_then(|tail| tail.get(..len))
            .ok_or(PureStop::Code)?;
        let mut result = Vec::new();
        result
            .try_reserve_exact(len)
            .map_err(|_| PureStop::HostMemory)?;
        result.extend_from_slice(bytes);
        Ok(Some(result))
    }
}

pub(super) const ROOT_STEPS: u64 = u64::MAX;

pub(super) struct Pure<'m> {
    pub(super) lowered: &'m flat::Cache,
    pub(super) scope: Option<&'m dyn PureScope>,
    pub(super) pending: Option<FrameReservation<'m>>,
    budget: bool,
    unit_work: bool,
    embedded: bool,
    pub(super) eval_host: Option<*mut (dyn crate::eval_host::EvalHost + 'm)>,
    reached: Option<u8>,
    foreign: Option<FuncId>,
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
        return Err(PureStop::Instructions);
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
            RtOp::ShareStaticFrozen => Ok(vec![0]),
            RtOp::ByteCapacity { .. } => Ok(vec![a[0]]),
            RtOp::StaticFrozen => Ok(vec![a[0], hirsel_core_layout::FROZEN_STATIC_UNCHARGED]),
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
