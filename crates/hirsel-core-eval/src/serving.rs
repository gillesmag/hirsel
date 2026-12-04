//! An evaluator Place keeps its registration in the World that ran it.
use super::*;
use hirsel_core_ids::binding::{BindingOperation, RegistrationKind};

/// The verified Place projection and its closed PACK-15 entry points.
pub struct PlaceProgram {
    release: ContentHash,
    module: Module,
    activation: FuncId,
    factory: FuncId,
    accessors: [FuncId; 3],
    revisions: Revisions,
    handoff: Option<FuncId>,
}

/// Host-owned resources for one evaluator serving run. The scratch designation
/// belongs to this run's modeled directory namespace.
#[cfg(unix)]
pub struct ServingInput<'a> {
    pub front: std::os::unix::net::UnixStream,
    pub control: std::os::unix::net::UnixStream,
    pub scratch: std::num::NonZeroU64,
    pub metadata: &'a hirsel_core_ids::launch::Metadata,
    pub argv: &'a [&'a str],
}

#[derive(Default)]
pub(super) struct Startup {
    pub(super) front: u64,
    pub(super) control: u64,
    pub(super) scratch: u64,
    pub(super) fields: (u64, u64),
}

/// What Runner calls reach in this World: the hosted Place's registration, and
/// the tables of the Places the Program started itself, by handle (PACK-17).
#[derive(Default)]
pub(super) struct Bindings {
    pub(super) place: Option<Activation>,
    adopted: BTreeMap<u64, Vec<InstalledRow>>,
    adoptions: u64,
}

pub(super) struct Activation {
    activate: FuncId,
    accessors: [FuncId; 3],
    n_place: u64,
    candidates: Vec<Candidate>,
    table: Option<u64>,
    rows: Vec<InstalledRow>,
    handoff: Option<(FuncId, ContentHash)>,
    handoff_started: bool,
    ready: bool,
}

struct Candidate {
    function: FuncId,
    operation: BindingOperation,
    capture_type: ContentHash,
}

/// A handle with this bit names an adopted table, as in the native runtime.
const ADOPTED: u64 = 1 << 63;

struct InstalledRow {
    capture: u64,
    declarations: u64,
    functions: Vec<(BindingOperation, FuncId)>,
}

impl PlaceProgram {
    /// Construct the evaluator projection of the admitted Serve closure.
    ///
    /// # Safety
    /// The module must consist of exactly the verified bodies at `release`.
    /// The supplied indices must select the typed activation, serving factory,
    /// accessors and optional handoff derived by admission. A mismatched
    /// projection can execute a body with another function's calling convention.
    pub unsafe fn from_verified(
        release: ContentHash,
        module: Module,
        activation: FuncId,
        factory: FuncId,
        accessors: [FuncId; 3],
        revisions: Revisions,
        handoff: Option<FuncId>,
    ) -> Self {
        Self {
            release,
            module,
            activation,
            factory,
            accessors,
            revisions,
            handoff,
        }
    }

    #[cfg(unix)]
    pub fn run(
        &self,
        installed: &hirsel_code::ServingInstallation,
        args: &[u64],
        limit: u64,
        input: ServingInput<'_>,
        destination: &mut [u8],
    ) -> Result<(Report, Checked), hirsel_code::Refusal> {
        use hirsel_code::Refusal;
        if installed.release() != self.release {
            return Err(Refusal::Mismatch("release recipe"));
        }
        let functions: BTreeMap<_, _> = self
            .module
            .functions
            .iter()
            .enumerate()
            .filter(|(_, function)| function.pack_export && function.body.is_some())
            .map(|(i, _)| {
                let f = FuncId(i as u32);
                (self.module.code_identity(f), f)
            })
            .collect();
        let mut candidates = Vec::new();
        for row in installed.bindings().candidates() {
            let &function = functions.get(&row.identity).ok_or(Refusal::NoEntry)?;
            if hirsel_core_ir::normal::signature(&self.module, function) != row.signature {
                return Err(Refusal::Mismatch("Runner adapter signature"));
            }
            candidates.push(Candidate {
                function,
                operation: row.operation,
                capture_type: row.capture_type,
            });
        }
        let handoff = match (self.handoff, installed.bindings().handoff()) {
            (Some(function), Some(transfer)) => {
                if self.module.code_identity(function) != transfer.identity {
                    return Err(Refusal::Mismatch("Runner handoff identity"));
                }
                let hash = transfer.output;
                let signature = &self.module.signatures
                    [self.module.functions[function.index()].signature.index()];
                let output = signature.dest.ok_or(Refusal::NoEntry)?;
                if self.module.abi_closure(output).hash != hash {
                    return Err(Refusal::Mismatch("Runner handoff result"));
                }
                Some((function, hash))
            }
            (None, None) => None,
            _ => return Err(Refusal::Mismatch("Runner handoff")),
        };
        let mut network = Network::default();
        let mut adopt = |stream: std::os::unix::net::UnixStream| {
            stream
                .peer_addr()
                .and_then(|_| stream.set_nonblocking(true))
                .map_err(|_| Refusal::Mismatch("disconnected serving stream"))?;
            network
                .sockets
                .insert(stream.into())
                .ok_or(Refusal::Capacity)
        };
        let front = adopt(input.front)?;
        let control = adopt(input.control)?;
        let serving = Activation {
            activate: self.activation,
            accessors: self.accessors,
            n_place: input.metadata.n_place(),
            candidates,
            table: None,
            rows: Vec::new(),
            handoff,
            handoff_started: false,
            ready: false,
        };
        Ok(run_world(
            &self.module,
            self.factory,
            args,
            limit,
            WorldInput {
                serving: Some(serving),
                startup: Some((front, control, input.scratch.get())),
                network: Some(network),
                launch: Some(input.metadata),
                argv: input.argv,
                destination: Some(destination),
                revisions: Some(&self.revisions),
                ..Default::default()
            },
        ))
    }
}

impl Machine<'_> {
    /// Lend the serving startup words and the launch metadata fields to the root.
    pub(super) fn install_startup(&mut self, startup: Option<(u64, u64, u64)>) {
        let Some((front, control, scratch)) = startup else {
            return;
        };
        let fields = self
            .host
            .world
            .launch
            .as_ref()
            .expect("serving metadata")
            .serving_fields();
        let carrier = self.host_view(&fields);
        self.host.world.startup = Startup {
            front,
            control,
            scratch,
            fields: (self.load(carrier, 8), fields.len() as u64),
        };
    }

    pub(super) fn run_root(&mut self, task: &mut Task, entry: FuncId, args: &[u64]) -> X<Vec<u64>> {
        let Some(mut activation) = self.host.world.serving.place.take() else {
            self.call(task, entry, args)?;
            return Ok(self.take_host_results(entry));
        };
        let table = self
            .destination(activation.activate, None)
            .ok_or(Stop::Cause("NoEntry"))?;
        if let Err(error) = self.call(task, activation.activate, &[table, activation.n_place]) {
            self.free(table);
            return Err(error);
        }
        activation.table = Some(table);
        let [fact, _, release] = activation.accessors;
        let result = self.read_registration(task, &mut activation, fact, table);
        self.host.world.serving.place = Some(activation);
        let outcome = result.and_then(|()| {
            self.call(task, entry, args)?;
            Ok(self.take_host_results(entry))
        });
        // The checked factory may have returned while a helper still lends a
        // capture. Wait under the same World scheduler as that helper.
        let mut helper = 1;
        while helper < self.host.sched.tasks.len() {
            while self.host.sched.tasks[helper].state != State::Ended {
                self.park_task(task, Condition::Join(helper - 1));
            }
            helper += 1;
        }
        let released = self.call(task, release, &[table]);
        self.host.world.serving.place = None;
        self.free(table);
        released?;
        outcome
    }

    fn read_registration(
        &mut self,
        task: &mut Task,
        activation: &mut Activation,
        fact: FuncId,
        table: u64,
    ) -> X<()> {
        let candidates = &activation.candidates;
        activation.rows =
            self.read_rows(task, fact, table, "Registration", |cx, operation, at| {
                candidates
                    .iter()
                    .find(|c| c.operation == operation && cx.descriptors[c.function.index()] == at)
                    .map(|c| (c.function, Some(c.capture_type)))
            })?;
        Ok(())
    }

    /// Read a registered table's rows through its `fact` function. `resolve`
    /// names the function a row's descriptor selects for one operation.
    fn read_rows(
        &mut self,
        task: &mut Task,
        fact: FuncId,
        table: u64,
        refused: &'static str,
        resolve: impl Fn(&Self, BindingOperation, u64) -> Option<(FuncId, Option<ContentHash>)>,
    ) -> X<Vec<InstalledRow>> {
        let out = self.destination(fact, None).ok_or(Stop::Cause("NoEntry"))?;
        let result = (|| {
            let mut word = |cx: &mut Self, row, field| -> X<u64> {
                cx.call(task, fact, &[out, table, row, field])?;
                Ok(cx.load(out, 8))
            };
            if word(self, 0, 0)? != 0 {
                return Err(Stop::Cause(refused));
            }
            let count = word(self, 0, 1)?;
            let mut rows = Vec::new();
            for row in 0..count {
                let tag = word(self, row, 2)?;
                let kind = RegistrationKind::ALL
                    .iter()
                    .copied()
                    .find(|kind| *kind as u64 == tag)
                    .ok_or(Stop::Cause("NoEntry"))?;
                let mut functions = Vec::new();
                let mut capture_type = None;
                for &operation in kind.operations() {
                    let field = match operation {
                        BindingOperation::TransactServe => 10,
                        BindingOperation::TransactResume => 11,
                        BindingOperation::TransactTrigger => 12,
                        BindingOperation::TransactAttempt => 13,
                        _ => 3,
                    };
                    let descriptor = word(self, row, field)?;
                    let (function, capture) =
                        resolve(self, operation, descriptor).ok_or(Stop::Cause("NoEntry"))?;
                    if let Some(capture) = capture
                        && capture_type
                            .replace(capture)
                            .is_some_and(|ty| ty != capture)
                    {
                        return Err(Stop::Cause("NoEntry"));
                    }
                    functions.push((operation, function));
                }
                rows.push(InstalledRow {
                    capture: word(self, row, 4)?,
                    declarations: word(self, row, 8)?,
                    functions,
                });
            }
            Ok(rows)
        })();
        self.free(out);
        result
    }

    fn described(&self, descriptor: u64) -> Option<FuncId> {
        let at = self
            .descriptors
            .iter()
            .position(|&at| at != 0 && at == descriptor)?;
        Some(FuncId(at as u32))
    }

    /// Adopt the registered table of a Place this Program starts. The handle is
    /// local to this World and never reused.
    pub(super) fn adopt_bindings(
        &mut self,
        task: &mut Task,
        out: u64,
        table: u64,
        fact: u64,
    ) -> X<()> {
        let fact = self.described(fact).ok_or(Stop::Cause("NoEntry"))?;
        let rows = self.read_rows(task, fact, table, "NoEntry", |cx, _, at| {
            Some((cx.described(at)?, None))
        })?;
        let bindings = &mut self.host.world.serving;
        bindings.adoptions += 1;
        let handle = ADOPTED | bindings.adoptions;
        bindings.adopted.insert(handle, rows);
        self.store(out, 8, handle);
        Ok(())
    }

    pub(super) fn release_bindings(&mut self, handle: u64) {
        self.host.world.serving.adopted.remove(&handle);
    }

    pub(super) fn take_installed(
        &mut self,
        task: &mut Task,
        output: TypeId,
        out: u64,
        descriptor: u64,
    ) -> X<()> {
        let active = self
            .host
            .world
            .serving
            .place
            .as_mut()
            .ok_or(Stop::Cause("NoEntry"))?;
        let (handoff, checked) = active.handoff.ok_or(Stop::Cause("NoEntry"))?;
        if active.handoff_started
            || self.descriptors[handoff.index()] != descriptor
            || self.m.abi_closure(output).hash != checked
        {
            return Err(Stop::Cause("NoEntry"));
        }
        let table = active.table.ok_or(Stop::Cause("NoEntry"))?;
        active.handoff_started = true;
        // The token is local to this World. The table address stays inside
        // the checked handoff and is never the guest's binding handle.
        self.call(task, handoff, &[out, table, 1])?;
        self.host
            .world
            .serving
            .place
            .as_mut()
            .ok_or(Stop::Cause("NoEntry"))?
            .ready = true;
        Ok(())
    }

    pub(super) fn invoke_installed(
        &mut self,
        task: &mut Task,
        operation: BindingOperation,
        handle: u64,
        slot: u64,
        out: u64,
        operands: &[u64],
    ) -> X<()> {
        let bindings = &self.host.world.serving;
        let rows = if handle & ADOPTED != 0 {
            bindings.adopted.get(&handle)
        } else {
            bindings
                .place
                .as_ref()
                .filter(|active| active.ready && handle == 1)
                .map(|active| &active.rows)
        };
        let row = rows
            .and_then(|rows| rows.get(usize::try_from(slot).ok()?))
            .ok_or(Stop::Cause("NoEntry"))?;
        let &(_, f) = row
            .functions
            .iter()
            .find(|(member, _)| *member == operation)
            .ok_or(Stop::Cause("NoEntry"))?;
        let mut args = vec![out, row.capture];
        if operation == BindingOperation::Query && operands.first() != Some(&row.declarations) {
            return Err(Stop::Cause("NoEntry"));
        }
        args.extend_from_slice(operands);
        self.call(task, f, &args)
    }
}
