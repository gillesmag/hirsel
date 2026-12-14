use hirsel_core_driver::checked::Checked;
use hirsel_core_driver::diagnostics::apply::{Admit, Candidate, Reason, Report};
use hirsel_core_driver::diagnostics::verify::{self, Budget, Pass};
use hirsel_core_driver::{CheckRequest, Diagnostic, Driver, Meter, SourceFiles, working_sets};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// Keep the base check's content-keyed parses and resolutions available to
/// the probes and subsequent rounds, even when the fix command runs locally.
pub(in crate::request) fn warm_check(
    driver: &mut Driver,
    request: CheckRequest,
    meter: &mut Meter,
) -> io::Result<Checked> {
    working_sets::serve(|| driver.check_recorded(request, meter, None))
}

pub(in crate::request) struct Run {
    pub(in crate::request) admit: Admit,
    pub(in crate::request) report: Report,
    pub(in crate::request) again: bool,
    pending: Option<Pending>,
    reverted: bool,
    terminal: Vec<Diagnostic>,
}

struct Pending {
    diagnostics: Vec<Diagnostic>,
    writes: Vec<Write>,
}

struct Write {
    module: String,
    path: PathBuf,
    before: Vec<u8>,
    after: Vec<u8>,
}

impl Pending {
    fn sources(&self) -> Vec<Candidate> {
        use sha2::{Digest, Sha256};
        self.writes
            .iter()
            .map(|write| Candidate {
                module: write.module.clone(),
                sha256: Sha256::digest(&write.after)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            })
            .collect()
    }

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
            terminal: Vec::new(),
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
            self.terminal = rows;
            return Ok(());
        }
        if let Some(pending) = self.pending.take()
            && let Some(introduced) = self.report.regressed(&pending.diagnostics, &rows)
        {
            let sources = pending.sources();
            pending.restore()?;
            self.report.record_regression(introduced, sources);
            self.reverted = true;
            self.again = true;
            return Ok(());
        }
        let current = RefCell::new(BTreeMap::<&Path, Result<&[u8], Reason>>::new());
        let modules = RefCell::new(BTreeMap::<&Path, String>::new());
        let changed = self.report.round(&rows, self.admit, |module| {
            let (path, text) = locate(module).ok_or(Reason::Unavailable)?;
            modules
                .borrow_mut()
                .entry(path)
                .or_insert_with(|| module.to_owned());
            let before = *current.borrow_mut().entry(path).or_insert_with(|| {
                std::fs::read(path)
                    .is_ok_and(|disk| disk == text)
                    .then_some(text)
                    .ok_or(Reason::Stale)
            });
            before.map(|text| (path, text))
        });
        if changed.is_empty() {
            self.terminal = rows;
            return Ok(());
        }
        let current = current.into_inner();
        let mut modules = modules.into_inner();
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
                    module: modules.remove(path).expect("the fix located its file"),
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

    pub(in crate::request) fn capture(
        &self,
        request: &io::Result<CheckRequest>,
    ) -> Option<CheckRequest> {
        request.as_ref().ok().filter(|_| self.admit.maybe).cloned()
    }

    pub(in crate::request) fn after(
        &mut self,
        checked: &std::io::Result<Checked>,
        sources: &SourceFiles,
        json: bool,
        (driver, verification): (&mut Driver, Option<CheckRequest>),
    ) -> std::io::Result<bool> {
        let Some(product) = verify::product(checked) else {
            return Ok(false);
        };
        let mut rows = verify::rows(product)?;
        if let Some(request) = verification {
            driver.verify(
                &request,
                product,
                &mut rows,
                None,
                &mut Budget {
                    probes: 64,
                    obsolete: &|| false,
                    pass: Pass::All,
                },
            )?;
        }
        self.round(rows, |module| sources.disk_file(module))?;
        if !self.again && !json {
            self.print();
        }
        Ok(self.again)
    }

    pub(in crate::request) fn decorate(&self, diagnostics: &mut [Diagnostic]) {
        for row in diagnostics {
            if row.fixes.is_empty() {
                continue;
            }
            if let Some(verified) = self.terminal.iter().find(|candidate| {
                candidate.rule == row.rule
                    && candidate.code == row.code
                    && candidate.primary == row.primary
                    && candidate.message == row.message
                    && candidate.declared == row.declared
                    && candidate.required == row.required
                    && candidate.fixes.len() == row.fixes.len()
                    && candidate
                        .fixes
                        .iter()
                        .zip(&row.fixes)
                        .all(|(a, b)| a.applicability == b.applicability && a.edits == b.edits)
            }) {
                for (fix, verified) in row.fixes.iter_mut().zip(&verified.fixes) {
                    fix.verified = verified.verified.clone();
                }
            }
        }
    }

    fn print(&self) {
        print!("{}", self.text());
    }

    fn text(&self) -> String {
        let mut out = String::new();
        for row in &self.report.applied {
            out += &format!(
                "fixed {} in {} (round {})\n",
                row.rule, row.module, row.round
            );
        }
        if let Some(reverted) = &self.report.reverted {
            let first = &reverted.introduced;
            let mut site = first.module.clone().unwrap_or_default();
            if let Some(span) = first.span {
                site += &format!(" {}..{}", span.start, span.end);
            }
            out += &format!(
                "reverted round {}: the recheck first introduced {} at {site}: {}\n",
                reverted.round,
                first.rule.as_deref().unwrap_or("a diagnostic"),
                first.message
            );
            for fix in &reverted.fixes {
                let edits = fix
                    .edits
                    .iter()
                    .map(|edit| format!("{} {}..{}", edit.module, edit.span.start, edit.span.end))
                    .collect::<Vec<_>>()
                    .join(", ");
                out += &format!("  tried {} in {}: {edits}\n", fix.rule, fix.module);
            }
            for source in &reverted.sources {
                out += &format!("  candidate {} sha256 {}\n", source.module, source.sha256);
            }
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
            out += &format!("not fixed {} in {}: {reason}\n", row.rule, row.module);
        }
        out
    }
}
