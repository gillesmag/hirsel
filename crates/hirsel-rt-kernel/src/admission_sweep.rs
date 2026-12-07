//! One launch's ordered admission prefix, enabled only by the test runner.
use crate::{Context, cause::CAPACITY, funding::AdmissionSite, limit::Capacity};
use hirsel_core_ids::launch::{TEST_ADMISSION_ORDINAL_ENV, TEST_ADMISSION_REPORT_ENV};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

struct Sweep {
    ordinal: usize,
    prefix: Vec<[u64; 4]>,
    refused: Option<Capacity>,
}

static ACTIVE: OnceLock<Mutex<Option<Sweep>>> = OnceLock::new();

pub struct Run(PathBuf);

impl Run {
    pub fn start() -> Option<Self> {
        let path = std::env::var_os(TEST_ADMISSION_REPORT_ENV)?;
        let ordinal = std::env::var(TEST_ADMISSION_ORDINAL_ENV)
            .ok()?
            .parse()
            .ok()?;
        let mut active = ACTIVE
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(active.is_none(), "one admission sweep per process");
        *active = Some(Sweep {
            ordinal,
            prefix: Vec::new(),
            refused: None,
        });
        Some(Self(path.into()))
    }

    pub fn escaped(&self, context: &Context, failed: u8) -> bool {
        #[expect(clippy::unwrap_used, reason = "a live Run has its sweep")]
        let Some(refused) = ACTIVE
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|s| s.refused)
        else {
            return false;
        };
        let mut causes = context.causes.iter_cells();
        failed != 0
            && causes.next().is_some_and(|cell| {
                let cause = cell.cause();
                cause.kind() == CAPACITY
                    && cause.message.data as u64 == refused.requested
                    && cause.message.len == refused.available
            })
            && causes.next().is_none()
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "sweep result the parent reads after the child exits; publishes nothing a reader trusts after a crash"
    )]
    pub fn finish(self, available: u64, handles: usize, escaped: bool) -> io::Result<()> {
        #[expect(clippy::unwrap_used, reason = "a live Run has its sweep")]
        let active = ACTIVE
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[expect(clippy::unwrap_used, reason = "a live Run has its sweep")]
        let sweep = active.as_ref().unwrap();
        let pending = self.0.with_extension("tmp");
        let mut file = io::BufWriter::new(std::fs::File::create(&pending)?);
        for word in [
            available,
            handles as u64,
            u64::from(escaped),
            u64::from(sweep.refused.is_some()),
        ]
        .into_iter()
        .chain(sweep.prefix.iter().flatten().copied())
        {
            file.write_all(&word.to_le_bytes())?;
        }
        file.flush()?;
        std::fs::rename(pending, &self.0)
    }
}

impl Drop for Run {
    #[expect(clippy::unwrap_used, reason = "a live Run has its sweep")]
    fn drop(&mut self) {
        ACTIVE
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

pub(crate) fn probe(site: AdmissionSite, requested: Option<u64>, available: u64) -> bool {
    let Some(requested) = requested.filter(|&bytes| bytes != 0 && bytes <= available) else {
        return false;
    };
    let Some(active) = ACTIVE.get() else {
        return false;
    };
    let mut active = active
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(sweep) = &mut *active else {
        return false;
    };
    if sweep.refused.is_some() {
        return false;
    }
    // The test can meet refusal at the scope entry. Once admitted, the
    // reservation already covers each fitting admission inside its body.
    // SAFETY: a non-null current context belongs to this task's turn.
    let context = crate::tasks::current_context();
    if context.is_null() || unsafe { (*context).bound_depth != 0 || (*context).finalizing != 0 } {
        return false;
    }
    let (kind, site) = match site {
        AdmissionSite::Block => (0, 0),
        AdmissionSite::Frame => (1, 0),
        AdmissionSite::Scope => (2, 0),
        AdmissionSite::Inline(site) => (3, site),
    };
    sweep.prefix.push([kind, site, requested, available]);
    if sweep.prefix.len() != sweep.ordinal {
        return false;
    }
    sweep.refused = Some(Capacity {
        requested,
        available,
    });
    true
}
