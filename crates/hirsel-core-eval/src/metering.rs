use super::*;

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
pub type CompilerGrant =
    std::sync::Arc<dyn Fn(HostOp, &[u8], &[u8], u64) -> (u64, Vec<u8>) + Send + Sync>;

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
        std::borrow::Cow::Borrowed(m),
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

#[allow(clippy::too_many_arguments)]
pub fn run_entry_with_grants(
    module: std::borrow::Cow<'_, Module>,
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
    scheduler::run_world_module(
        module,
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

#[derive(Clone, Copy)]
pub struct StepMeter {
    pub allowance: Option<u64>,
}
pub fn run_args(m: &Module, f: FuncId, args: &[u64], limit: u64, argv: &[&str]) -> Report {
    run_args_with_meter(m, f, args, limit, argv, None)
}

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
