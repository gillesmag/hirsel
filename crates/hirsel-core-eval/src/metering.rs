//! MEM-30 accounting and the fixture entry points that observe it.
use super::*;

/// Deterministic admission refusal for native/evaluator agreement fixtures.
pub fn run_injected(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    injection: Option<(usize, bool)>,
) -> Report {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            core: Core {
                injection,
                ..Core::default()
            },
            ..WorldInput::default()
        },
    )
    .0
}
/// A host's explicit registry compiler designation in the evaluator. Its
/// callback accepts the operation's borrowed inputs and returns its reply.
pub type CompilerGrant =
    std::sync::Arc<dyn Fn(HostOp, &[u8], &[u8], u64) -> (u64, Vec<u8>) + Send + Sync>;

/// Run an entry with the root task's startup charge and teardown, as the native
/// process entry does. The limit must cover startup. May record CONC-10 events.
/// A cause's site word is `sites[item] + start` (`SourceMap::item_sites` over the
/// module's items); an empty `sites` means the module's own (`source::module_sites`).
/// With `error_text`, a returned `Error(e)` is rendered as PROG-3 says.
#[allow(clippy::too_many_arguments)]
pub fn run_entry(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    nans: Nans,
    destination: Option<&mut [u8]>,
    instructions: u64,
    revisions: &Revisions,
    events: bool,
    sites: &[u64],
    launch: Option<&hirsel_core_ids::launch::Metadata>,
    error_text: Option<ErrorText<'_>>,
) -> (Report, Checked) {
    run_entry_with_meter(
        m,
        f,
        args,
        limit,
        nans,
        destination,
        instructions,
        revisions,
        events,
        sites,
        launch,
        error_text,
        None,
    )
}

/// As [`run_entry`], stopping with `Report::timed_out` once `wall_deadline` passes.
#[allow(clippy::too_many_arguments)]
pub fn run_entry_with_deadline(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    nans: Nans,
    destination: Option<&mut [u8]>,
    instructions: u64,
    revisions: &Revisions,
    events: bool,
    sites: &[u64],
    launch: Option<&hirsel_core_ids::launch::Metadata>,
    error_text: Option<ErrorText<'_>>,
    wall_deadline: Option<std::time::Instant>,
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
                wall_deadline,
                sites,
                ..Core::default()
            },
            destination,
            revisions: Some(revisions),
            events,
            process_entry: true,
            launch,
            error_text,
            ..WorldInput::default()
        },
    )
}

/// Run an entry with the contract differential's metering observation.
#[allow(clippy::too_many_arguments)]
pub fn run_entry_with_meter(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    nans: Nans,
    destination: Option<&mut [u8]>,
    instructions: u64,
    revisions: &Revisions,
    events: bool,
    sites: &[u64],
    launch: Option<&hirsel_core_ids::launch::Metadata>,
    error_text: Option<ErrorText<'_>>,
    meter: Option<StepMeter>,
) -> (Report, Checked) {
    run_entry_with_grants(
        m,
        f,
        args,
        limit,
        nans,
        destination,
        instructions,
        revisions,
        events,
        sites,
        launch,
        error_text,
        meter,
        None,
    )
}

/// Observations retained in the entry report.
pub struct EntryObservations {
    pub events: bool,
    pub cleanup_trace: bool,
}

impl From<bool> for EntryObservations {
    fn from(events: bool) -> Self {
        Self {
            events,
            cleanup_trace: true,
        }
    }
}

/// As run_entry_with_meter, with an explicitly supplied registry check service.
#[allow(clippy::too_many_arguments)]
pub fn run_entry_with_grants(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    nans: Nans,
    destination: Option<&mut [u8]>,
    instructions: u64,
    revisions: &Revisions,
    observations: impl Into<EntryObservations>,
    sites: &[u64],
    launch: Option<&hirsel_core_ids::launch::Metadata>,
    error_text: Option<ErrorText<'_>>,
    meter: Option<StepMeter>,
    compiler: Option<CompilerGrant>,
) -> (Report, Checked) {
    let observations = observations.into();
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            compiler,
            core: Core {
                nans,
                instructions,
                sites,
                meter,
                map_hash_key: meter.map(|_| [0; 16]),
                ..Core::default()
            },
            destination,
            revisions: Some(revisions),
            events: observations.events,
            omit_cleanup_trace: !observations.cleanup_trace,
            process_entry: true,
            launch,
            error_text,
            ..WorldInput::default()
        },
    )
}

/// Observe a contract's outer step bound with a fixed map seed. A supplied
/// allowance replaces the outer bound for one run of the same program.
#[derive(Clone, Copy)]
pub struct StepMeter {
    pub allowance: Option<u64>,
}
/// A run whose `Args` table holds `argv`.
pub fn run_args(m: &Module, f: FuncId, args: &[u64], limit: u64, argv: &[&str]) -> Report {
    run_args_with_meter(m, f, args, limit, argv, None)
}

/// Run a fixture with explicit arguments and an optional step observation.
pub fn run_args_with_meter(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    argv: &[&str],
    meter: Option<StepMeter>,
) -> Report {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            core: Core {
                meter,
                map_hash_key: meter.map(|_| [0; 16]),
                ..Core::default()
            },
            argv,
            ..WorldInput::default()
        },
    )
    .0
}
impl<'m, H: Host<'m>> Machine<'m, H> {
    pub(super) fn take_work(
        &mut self,
        t: &mut Task,
        work: hirsel_core_ids::work_steps::Work,
        units: &[u64],
    ) -> X<()> {
        let before = self.steps_left(t).unwrap_or(self.steps);
        let steps = self.host.work_steps(work, units);
        self.take_steps(t, steps)?;
        if hirsel_core_ids::work_steps::Work::check_ceiling() {
            let charged = match self.steps_left(t) {
                Some(left) => before - left,
                None => self.steps - before,
            };
            work.assert_ceiling(units, charged);
        }
        Ok(())
    }
}

impl Default for Report {
    fn default() -> Self {
        Self {
            outcome: Outcome::Returned(Vec::new()),
            timed_out: false,
            steps: 0,
            step_floor: 0,
            step_refusal: None,
            used: 0,
            peak_reserved: 0,
            trace: Vec::new(),
            admissions: 0,
            stdout: Vec::new(),
            stderr: Vec::new(),
            sites: Vec::new(),
            details: Vec::new(),
            heads: Vec::new(),
            events: Vec::new(),
        }
    }
}
