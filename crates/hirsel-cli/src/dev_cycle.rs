//! The watch loop: the first observed change starts a cycle, and a newer
//! save supersedes a cycle that has not reached Swapping.
use super::{
    Error, Sources, Supervisor, compiler, control, fallback_sources, image_ref_json, notifications,
    source_state, sources, stopped,
};
use std::path::PathBuf;

/// How a cycle ended, before its outcome is read from the session.
pub(super) enum Cycle {
    Unchanged,
    Settled,
    Superseded,
}

pub(super) fn watch(
    dev: &mut Supervisor<'_>,
    discovery: Result<Sources, Error>,
) -> Result<(), Error> {
    use control::{Cause, Outcome};
    use hirsel_core_driver::meter::trace;
    let tracing = trace::enabled();
    let fallback = fallback_sources(&dev.options.server);
    let mut inputs = discovery.map_err(|error| error.to_string());
    let mut files = inputs
        .as_ref()
        .map_or_else(|_| fallback.clone(), |s| s.files.clone());
    let watches = |files: &[PathBuf], missing| {
        notifications::Watch::open(files.iter().chain(&fallback), missing)
    };
    let mut watcher = watches(&files, inputs.is_err())?;
    let mut seen = source_state(&files);
    let mut build = true;
    let mut event = notifications::Wake::Timeout;
    let timing = dev.options.timing;
    let mut rescan = std::time::Instant::now() + timing.rescan;
    while !stopped() {
        dev.reap()?;
        dev.run_job();
        if build {
            build = false;
            if tracing {
                trace::begin();
            }
            let edit = {
                let _phase = trace::span("capture");
                match &inputs {
                    Ok(_) => control::edit_state(&files, &seen),
                    Err(_) => control::edit(&fallback),
                }
            };
            let predecessor = dev.active.as_ref().map(|active| active.image.reference);
            let attempt = dev.control.begin(edit)?;
            if dev.options.json {
                let kind = if attempt == 1 { "snapshot" } else { "event" };
                control::record(
                    Some(&dev.options.name),
                    kind,
                    Some(attempt),
                    dev.control.snapshot(),
                )?;
            } else {
                dev.announce_build(attempt == 1);
            }
            let result = match &inputs {
                Ok(found) => dev.build(found, &|| source_state(&files) != seen),
                Err(error) => {
                    dev.broken("discovery failed", error);
                    Ok(Cycle::Settled)
                }
            };
            let current = dev.active.as_ref().map(|active| active.image.reference);
            let advanced =
                current.is_some_and(|new| predecessor.is_none_or(|old| new.number != old.number));
            let superseded = predecessor.filter(|_| advanced).map(image_ref_json);
            let outcome = if stopped() {
                Outcome::Interrupted
            } else if matches!(result, Ok(Cycle::Superseded)) {
                // The newer save starts the next cycle at once.
                seen = source_state(&files);
                build = true;
                Outcome::Superseded
            } else if matches!(result, Ok(Cycle::Unchanged)) {
                eprintln!("hirsel dev: unchanged");
                Outcome::Unchanged
            } else if result.is_ok() && advanced {
                Outcome::Activated
            } else {
                dev.control.failed(Cause::Failure {
                    summary: "edit did not activate",
                });
                Outcome::Failed
            };
            if dev.options.workspace && !dev.options.json {
                eprintln!("hirsel dev {}: {outcome:?}", dev.options.name);
            }
            if !dev.options.json && attempt == 1 && outcome == Outcome::Failed && result.is_ok() {
                eprintln!(
                    "hirsel dev {}: watching for changes. Save a fix to try again.",
                    dev.options.name
                );
            }
            let receipt = dev.control.finish(outcome, superseded);
            if tracing {
                trace::finish();
            }
            if dev.options.json {
                control::record(Some(&dev.options.name), "event", Some(attempt), receipt)?;
            }
            result?;
            if build {
                continue;
            }
        }
        let now = std::time::Instant::now();
        let periodic = now >= rescan;
        if periodic || event != notifications::Wake::Timeout {
            let mut changed = false;
            if periodic || event == notifications::Wake::Reconcile || inputs.is_err() {
                let found = sources(&dev.options.server).map_err(|e| e.to_string());
                changed = found != inputs;
                if changed || event == notifications::Wake::Reconcile {
                    if let Ok(found) = &found {
                        files.clone_from(&found.files);
                    }
                    // Keep existing watches through a discovery failure. Register
                    // replacements before observing metadata for the next receipt.
                    watcher = watches(&files, found.is_err())?;
                }
                inputs = found;
                rescan = now + timing.rescan;
            }
            let current = source_state(&files);
            event = notifications::Wake::Timeout;
            if changed || current != seen {
                // The first observed change starts a cycle; a later one supersedes it.
                seen = current;
                build = true;
                continue;
            }
        }
        let wake = rescan.min(now + timing.poll);
        event = watcher.wait(wake.saturating_duration_since(std::time::Instant::now()))?;
    }
    Ok(())
}

impl Supervisor<'_> {
    /// One cycle over `inputs`. A cycle whose sources `changed` since its
    /// capture ends before Swapping, so a newer save never waits behind it.
    fn build(&mut self, inputs: &Sources, changed: &dyn Fn() -> bool) -> Result<Cycle, Error> {
        use compiler::{RequestKind, ResultKind};
        if let Err(error) = self.directory.verify(&inputs.protected) {
            self.broken("store refused", error);
            return Ok(Cycle::Settled);
        }
        if let Some(pending) = self.locator.pending {
            self.control.generation(pending.new.number);
            self.recover(pending, None)?;
            return Ok(Cycle::Settled);
        }
        let (number, path) = self.directory.allocate()?;
        self.control.generation(number);
        // The module request selects packed or dedicated execution. A probe
        // compares an active executable using the inputs that built it.
        let args = self.options.module_args(self.directory, &path, inputs)?;
        let program_args = self.options.build_args(self.directory, &path, inputs)?;
        self.executable_args =
            self.options
                .build_args(self.directory, &self.directory.executable(number), inputs)?;
        if self.compiler.is_none() {
            self.compiler = Some(compiler::Compiler::start(self.options.timing)?);
        }
        let active = self
            .active
            .as_ref()
            .and_then(|active| active.image.reference.build);
        let mut answer = match active {
            Some(key)
                if self
                    .active
                    .as_ref()
                    .is_some_and(|s| s.image.packed.is_none()) =>
            {
                self.compile(&program_args, RequestKind::Probe(key))
            }
            _ => self.compile(&args, RequestKind::Build(active)),
        };
        if stopped() {
            return Ok(Cycle::Settled);
        }
        self.reap()?;
        if matches!(answer, Ok(ResultKind::Changed))
            || matches!(answer, Ok(ResultKind::Unchanged)) && self.active.is_none()
        {
            if changed() {
                self.directory.discard(number)?;
                return Ok(Cycle::Superseded);
            }
            // An executable probe miss reselects the serving mode. An image
            // that exited during capture can no longer answer Unchanged.
            answer = self.compile(&args, RequestKind::Build(None));
            if stopped() {
                return Ok(Cycle::Settled);
            }
        }
        if matches!(answer, Ok(ResultKind::Executable)) {
            answer = self.compile(&program_args, RequestKind::Build(None));
            if stopped() {
                return Ok(Cycle::Settled);
            }
        }
        if answer.is_ok() && changed() {
            self.directory.discard(number)?;
            return Ok(Cycle::Superseded);
        }
        match answer {
            Ok(ResultKind::Built(build)) => {
                use hirsel_core_driver::meter::trace;
                let image = {
                    let _phase = trace::span("assemble/admit");
                    let root_limit = self
                        .options
                        .build_root
                        .or(inputs.root_limit)
                        .unwrap_or(crate::launch_settings::DEV_PLACE_ROOT);
                    self.candidate(number, &path, &program_args, root_limit, build)
                };
                if stopped() {
                    return Ok(Cycle::Settled);
                }
                match image {
                    Ok(_) if changed() => {
                        self.directory.discard(number)?;
                        Ok(Cycle::Superseded)
                    }
                    Ok(candidate) => {
                        let _phase = trace::span("activate");
                        Ok(if self.activate(candidate)? {
                            Cycle::Unchanged
                        } else {
                            Cycle::Settled
                        })
                    }
                    Err(error) => {
                        self.directory.discard(number)?;
                        self.broken("identity refusal", error);
                        Ok(Cycle::Settled)
                    }
                }
            }
            Ok(ResultKind::Executable | ResultKind::Changed) => {
                self.directory.discard(number)?;
                self.broken(
                    "build failed",
                    "the program built as neither module nor executable",
                );
                Ok(Cycle::Settled)
            }
            Ok(ResultKind::Unchanged) => {
                self.directory.discard(number)?;
                self.publish_sdk()?;
                Ok(Cycle::Unchanged)
            }
            Ok(ResultKind::Failed(diagnostic)) => {
                self.directory.discard(number)?;
                if let Some(diagnostic) = diagnostic {
                    self.control
                        .failed(control::Cause::CompilerDiagnostic(diagnostic));
                }
                self.broken("build failed", "the compiler refused the package");
                Ok(Cycle::Settled)
            }
            Err(error) => {
                self.directory.discard(number)?;
                self.broken("build failed", error);
                Ok(Cycle::Settled)
            }
        }
    }
}
