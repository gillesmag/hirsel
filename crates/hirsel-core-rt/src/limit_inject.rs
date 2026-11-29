use super::{Funding, Payer};

#[derive(Clone, Copy, Debug)]
pub(crate) enum AdmissionSite {
    Block,
    Frame,
    Scope,
    #[cfg(feature = "testing")]
    Inline(u64),
}

impl Payer {
    #[inline(always)]
    pub(crate) fn injected(
        self,
        site: AdmissionSite,
        requested: Option<u64>,
        available: u64,
    ) -> bool {
        let forest = self.forest();
        forest.attempts += 1;
        if forest
            .fail
            .is_some_and(|(n, later)| forest.attempts == n || later && forest.attempts >= n)
        {
            return true;
        }
        #[cfg(feature = "testing")]
        {
            let Some(sweep) = &mut forest.sweep else {
                return false;
            };
            let task = crate::tasks::current_id();
            if !sweep.tasks.contains(&task) {
                return false;
            }
            // SAFETY: this payer is live and the unit holds its custody.
            let owner = unsafe { (*self.links()).live.owner };
            // A `bound bytes` scope that admitted its bytes holds them for its
            // body. An admission drawn from that reservation fits in every run
            // of this image, so only its entry is a refusal the opener can meet.
            // SAFETY: the running task pins its context.
            let depth = unsafe { (*crate::tasks::current_context()).bound_depth };
            let base = if task == sweep.tasks[0] {
                sweep.depth
            } else {
                0
            };
            let bounded = depth > base;
            return sweep.admit(site, task, owner, requested, available, bounded);
        }
        #[cfg(not(feature = "testing"))]
        {
            let _ = (site, requested, available);
            false
        }
    }
}

#[cfg(feature = "testing")]
pub(super) struct Sweep {
    tasks: Vec<u64>,
    ordinal: u64,
    persistent: bool,
    fitting: u64,
    /// The root task's bound depth when the sweep began.
    depth: usize,
    trace: Vec<Attempt>,
}

#[cfg(feature = "testing")]
struct Attempt {
    site: AdmissionSite,
    task: u64,
    owner: u64,
    requested: Option<u64>,
    available: u64,
    bounded: bool,
    injected: bool,
}

#[cfg(feature = "testing")]
impl Sweep {
    fn admit(
        &mut self,
        site: AdmissionSite,
        task: u64,
        owner: u64,
        requested: Option<u64>,
        available: u64,
        bounded: bool,
    ) -> bool {
        let fits = !bounded && requested.is_some_and(|bytes| bytes <= available);
        self.fitting += u64::from(fits);
        let injected = fits
            && (self.fitting == self.ordinal || self.persistent && self.fitting > self.ordinal);
        self.trace.push(Attempt {
            site,
            task,
            owner,
            requested,
            available,
            bounded,
            injected,
        });
        injected
    }
}

#[cfg(feature = "testing")]
impl Payer {
    pub(crate) fn sweep_begin(self, ordinal: u64, persistent: bool) {
        let forest = self.forest();
        assert!(forest.sweep.is_none());
        forest.sweep = Some(Sweep {
            tasks: vec![crate::tasks::current_id()],
            ordinal,
            persistent,
            fitting: 0,
            depth: running_context().bound_depth,
            trace: Vec::new(),
        });
    }

    pub(crate) fn sweep_inherit(self, child: u64) {
        if let Some(sweep) = &mut self.forest().sweep
            && sweep.tasks.contains(&crate::tasks::current_id())
        {
            sweep.tasks.push(child);
        }
    }

    pub(crate) fn sweep_end(self) -> u64 {
        let Some(sweep) = self.forest().sweep.take() else {
            panic!("no admission sweep in progress");
        };
        assert_eq!(sweep.tasks[0], crate::tasks::current_id());
        let hits = sweep.trace.iter().filter(|step| step.injected).count();
        if std::env::var_os("HIRSEL_TEST_ADMISSION_TRACE").is_some() {
            for step in sweep.trace {
                let site = match step.site {
                    AdmissionSite::Inline(site) => format!("inline:{site:x}"),
                    site => format!("{site:?}"),
                };
                eprintln!(
                    "admission {} {} {site} task={} owner={} requested={:?} available={} bounded={} hit={}",
                    sweep.ordinal,
                    sweep.persistent,
                    step.task,
                    step.owner,
                    step.requested,
                    step.available,
                    step.bounded,
                    step.injected,
                );
            }
        }
        hits as u64
    }
}

#[cfg(feature = "testing")]
fn running_context() -> &'static crate::Context {
    let context = crate::tasks::current_context();
    // SAFETY: the fixture calls each entry synchronously on the active task.
    unsafe { context.as_ref() }.expect("admission sweep requires a running task")
}

#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
extern "C" fn hirsel_core_test_sweep_begin(ordinal: u64, persistent: u64) -> u64 {
    let context = running_context();
    context.payer().sweep_begin(ordinal, persistent != 0);
    context.available()
}

#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
extern "C" fn hirsel_core_test_sweep_end() -> u64 {
    running_context().payer().sweep_end()
}

#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
extern "C" fn hirsel_core_test_sweep_room() -> u64 {
    running_context().available()
}

#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
extern "C" fn hirsel_core_test_sweep_handles() -> u64 {
    let registry = running_context().host_files;
    // SAFETY: the run pins its shared file registry across every live task.
    unsafe { (*registry).registry.owned_count() as u64 }
}

impl Funding {
    pub(crate) fn inject(&self, n: usize, later: bool) {
        let f = self.payer.get().forest();
        f.attempts = 0;
        f.fail = Some((n, later));
    }
    pub(crate) fn attempts(&self) -> usize {
        self.payer.get().forest().attempts
    }
    pub(crate) fn records(&self) -> usize {
        let f = self.payer.get().forest();
        f.slots()
            .filter(|slot| unsafe { (*slot.links.get()).occupied })
            .count()
    }
}

/// Count one emitted admission and consult the deterministic test injector.
/// This does not debit storage; the emitted path performs the usual balance test.
/// # Safety
/// Context is the current task and its local payer is exclusively borrowed.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_inline_admission(
    context: *const crate::Context,
    charge: u64,
    site: u64,
    emit_refusal: bool,
) -> bool {
    // SAFETY: the test object runs under the same task/payer discipline as alloc.
    let context = unsafe { &*context };
    let available = context.available();
    let injected = context
        .payer()
        .injected(AdmissionSite::Inline(site), Some(charge), available);
    if injected && emit_refusal {
        let _ = crate::tasks::capacity_refused(charge, available);
    }
    injected
}
