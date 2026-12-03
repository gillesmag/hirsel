//! `hirsel fix`: one run of the applier over a package's files
//! (docs/spec/diagnostics.md, "Applying fixes"). Each round is a whole check
//! request, so the recheck reads the files the round wrote.
use hirsel_core_driver::checked::{Checked, RejectedCheck};
use hirsel_core_driver::diagnostics::apply::{Admit, Reason, Report};
use hirsel_core_driver::{CheckProduct, SourceFiles};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;

#[cfg(test)]
mod tests;

pub(in crate::request) struct Run {
    pub(in crate::request) admit: Admit,
    pub(in crate::request) report: Report,
    /// The last round wrote files, so the request is checked again.
    pub(in crate::request) again: bool,
}

impl Run {
    pub(in crate::request) fn new(admit: Admit) -> Self {
        Self {
            admit,
            report: Report::default(),
            again: false,
        }
    }

    /// Apply one round to the request's files on disk. A file whose bytes on
    /// disk are no longer the bytes the check read is stale as a whole: an
    /// insertion has no old text of its own to compare.
    fn round(&mut self, product: &CheckProduct, sources: &SourceFiles) -> std::io::Result<()> {
        let rows = product.machine_diagnostics()?;
        let current = RefCell::new(BTreeMap::<&Path, bool>::new());
        let changed = self.report.round(&rows, self.admit, |module| {
            let (path, text) = sources.disk_file(module).ok_or(Reason::Unavailable)?;
            let current = *current
                .borrow_mut()
                .entry(path)
                .or_insert_with(|| std::fs::read(path).is_ok_and(|disk| disk == text));
            if current {
                Ok((path, text))
            } else {
                Err(Reason::Stale)
            }
        });
        self.again = !changed.is_empty();
        for (path, text) in changed {
            hirsel_pkg::fs::atomic_write(path, &text)?;
        }
        Ok(())
    }

    /// Apply one round of `run`, when the request is a fix, to the files
    /// `checked` read and say whether it wrote any, in which case the request
    /// ends and the caller checks them again. The round that writes nothing
    /// prints the run's summary.
    pub(in crate::request) fn after(
        run: Option<&mut Self>,
        checked: &std::io::Result<Checked>,
        sources: &SourceFiles,
        json: bool,
    ) -> std::io::Result<bool> {
        let Some(run) = run else {
            return Ok(false);
        };
        let product = match checked {
            Ok(Checked::Product(product, _)) => product,
            Err(error) => match error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<RejectedCheck>())
            {
                Some(refusal) => &refusal.product,
                None => return Ok(false),
            },
            _ => return Ok(false),
        };
        run.round(product, sources)?;
        if !run.again && !json {
            run.print();
        }
        Ok(run.again)
    }

    /// The terminal summary of the run.
    fn print(&self) {
        for row in &self.report.applied {
            println!("fixed {} in {} (round {})", row.rule, row.module, row.round);
        }
        for row in &self.report.refused {
            let reason = match row.reason {
                Reason::Applicability => "needs --maybe or --placeholder",
                Reason::Candidates => "several candidate fixes",
                Reason::Unavailable => "edits a file outside the workspace",
                Reason::Stale => "the file changed since it was checked",
                Reason::Overlap => "overlaps another edit",
                Reason::Rounds => "the round cap was reached",
            };
            println!("not fixed {} in {}: {reason}", row.rule, row.module);
        }
    }
}
