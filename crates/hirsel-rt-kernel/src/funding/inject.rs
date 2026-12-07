#[cfg(any(feature = "unit-check", feature = "testing"))]
use super::Funding;
use super::Payer;

#[derive(Clone, Copy, Debug)]
pub enum AdmissionSite {
    Block,
    Frame,
    Scope,
    #[cfg(any(feature = "testing", feature = "charge-observation"))]
    Inline(u64),
}

impl Payer {
    #[inline(always)]
    pub fn injected(self, site: AdmissionSite, requested: Option<u64>, available: u64) -> bool {
        #[cfg(any(feature = "unit-check", feature = "testing"))]
        if self.fixture_injected(site, requested, available) {
            return true;
        }
        #[cfg(feature = "charge-observation")]
        return crate::admission_sweep::probe(site, requested, available);
        #[cfg(not(feature = "charge-observation"))]
        false
    }

    #[cfg(any(feature = "unit-check", feature = "testing"))]
    #[inline(always)]
    fn fixture_injected(self, site: AdmissionSite, requested: Option<u64>, available: u64) -> bool {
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
            let task = crate::tasks::running::current_id();
            if !sweep.tasks.contains(&task) {
                return false;
            }
            // SAFETY: this payer is live and the unit holds its custody.
            let owner = unsafe { (*self.links()).live.owner };
            // A `bound bytes` scope that admitted its bytes holds them for its
            // body. An admission drawn from that reservation fits in every run
            // of this image, so only its entry is a refusal the opener can meet.
            // SAFETY: the running task pins its context.
            let depth = self.domain().operations.bound_depth();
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
    pub fn sweep_begin(self, ordinal: u64, persistent: bool) {
        let forest = self.forest();
        assert!(forest.sweep.is_none());
        forest.sweep = Some(Sweep {
            tasks: vec![crate::tasks::running::current_id()],
            ordinal,
            persistent,
            fitting: 0,
            depth: self.domain().operations.bound_depth(),
            trace: Vec::new(),
        });
    }

    pub fn sweep_inherit(self, child: u64) {
        if let Some(sweep) = &mut self.forest().sweep
            && sweep.tasks.contains(&crate::tasks::running::current_id())
        {
            sweep.tasks.push(child);
        }
    }

    pub fn sweep_end(self) -> u64 {
        #[expect(clippy::panic, reason = "sweep_end pairs with a sweep start")]
        let Some(sweep) = self.forest().sweep.take() else {
            panic!("no admission sweep in progress");
        };
        assert_eq!(sweep.tasks[0], crate::tasks::running::current_id());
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

#[cfg(any(feature = "unit-check", feature = "testing"))]
impl Funding {
    pub fn inject(&self, n: usize, later: bool) {
        let f = self.payer.get().forest();
        f.attempts = 0;
        f.fail = Some((n, later));
    }
    pub fn attempts(&self) -> usize {
        self.payer.get().forest().attempts
    }
    pub fn records(&self) -> usize {
        let f = self.payer.get().forest();
        f.slots()
            .filter(|slot| unsafe { (*slot.state().links.get()).occupied })
            .count()
    }
}
