//! `hirsel fix`: one run of the applier over a package's files
//! (docs/spec/diagnostics.md, "Applying fixes"). Each round is a whole check
//! request, so the recheck reads the files the round wrote.
use hirsel_core_driver::checked::{Checked, RejectedCheck};
use hirsel_core_driver::diagnostics::apply::{Admit, Reason, Report};
use hirsel_core_driver::{Diagnostic, SourceFiles};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

pub(in crate::request) struct Run {
    pub(in crate::request) admit: Admit,
    pub(in crate::request) report: Report,
    /// The last round wrote files, so the request is checked again.
    pub(in crate::request) again: bool,
    pending: Option<Pending>,
    reverted: bool,
}

struct Pending {
    diagnostics: Vec<Diagnostic>,
    writes: Vec<Write>,
}

struct Write {
    path: PathBuf,
    before: Vec<u8>,
    after: Vec<u8>,
}

impl Pending {
    fn restore(self) -> io::Result<()> {
        let mut failure = None;
        for write in self.writes.into_iter().rev() {
            let result = std::fs::read(&write.path).and_then(|current| {
                if current == write.before {
                    return Ok(());
                }
                if current != write.after {
                    return Err(io::Error::other(format!(
                        "{} changed after hirsel fix wrote it",
                        write.path.display()
                    )));
                }
                hirsel_pkg::fs::atomic_write(&write.path, &write.before)
            });
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

impl Run {
    pub(in crate::request) fn new(admit: Admit) -> Self {
        Self {
            admit,
            report: Report::default(),
            again: false,
            pending: None,
            reverted: false,
        }
    }

    pub(in crate::request) fn abort_pending(&mut self) -> io::Result<()> {
        self.pending.take().map_or(Ok(()), Pending::restore)
    }

    /// Apply one round to the request's files on disk. A file whose bytes on
    /// disk are no longer the bytes the check read is stale as a whole: an
    /// insertion has no old text of its own to compare.
    fn round<'s>(
        &mut self,
        rows: Vec<Diagnostic>,
        locate: impl Fn(&str) -> Option<(&'s Path, &'s [u8])>,
    ) -> io::Result<()> {
        self.again = false;
        if self.reverted {
            return Ok(());
        }
        if let Some(pending) = self.pending.take()
            && self.report.regressed(&pending.diagnostics, &rows)
        {
            pending.restore()?;
            self.report.record_regression();
            self.reverted = true;
            self.again = true;
            return Ok(());
        }
        let current = RefCell::new(BTreeMap::<&Path, Result<&[u8], Reason>>::new());
        let changed = self.report.round(&rows, self.admit, |module| {
            let (path, text) = locate(module).ok_or(Reason::Unavailable)?;
            let before = *current.borrow_mut().entry(path).or_insert_with(|| {
                std::fs::read(path)
                    .is_ok_and(|disk| disk == text)
                    .then_some(text)
                    .ok_or(Reason::Stale)
            });
            before.map(|text| (path, text))
        });
        if changed.is_empty() {
            return Ok(());
        }
        let current = current.into_inner();
        let mut pending = Pending {
            diagnostics: rows,
            writes: Vec::with_capacity(changed.len()),
        };
        for (path, after) in changed {
            let before = current[&path].expect("the fix resolved");
            let written = std::fs::read(path).and_then(|disk| {
                if disk != before {
                    return Err(io::Error::other(format!(
                        "{} changed since it was checked",
                        path.display()
                    )));
                }
                pending.writes.push(Write {
                    path: path.to_owned(),
                    before: before.to_vec(),
                    after,
                });
                let write = pending.writes.last().expect("the write was queued");
                hirsel_pkg::fs::atomic_write(path, &write.after)
            });
            if let Err(error) = written {
                pending.restore()?;
                return Err(error);
            }
        }
        self.pending = Some(pending);
        self.again = true;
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
        let mut rows = product.all_machine_diagnostics()?;
        rows.extend(
            product
                .authority_violations()
                .iter()
                .map(|violation| violation.to_diagnostic()),
        );
        run.round(rows, |module| sources.disk_file(module))?;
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
                Reason::Regressed => {
                    "the recheck found a new diagnostic and the round was reverted"
                }
                Reason::Rounds => "the round cap was reached",
            };
            println!("not fixed {} in {}: {reason}", row.rule, row.module);
        }
    }
}
