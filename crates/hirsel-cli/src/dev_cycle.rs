//! The watch loop: the first observed change starts a cycle, and a newer
//! save supersedes a cycle that has not reached Swapping.
use super::{
    Error, Sources, Supervisor, compiler, control, fallback_sources, image_ref_json, notifications,
    source_state, sources, stopped, web_assets,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Instant,
};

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
    use hirsel_meter::trace;
    let tracing = trace::enabled();
    let fallback = fallback_sources(&dev.options.server);
    let mut inputs = discovery.map_err(|error| error.to_string());
    let mut files = inputs
        .as_ref()
        .map_or_else(|_| fallback.clone(), |s| s.files.clone());
    let sdk_dirs: Vec<PathBuf> = dev
        .options
        .sdk
        .iter()
        .map(|output| output.path().to_path_buf())
        .collect();
    let no_reload = dev.options.no_reload;
    let mut web_files = if no_reload {
        Vec::new()
    } else {
        web_assets(&dev.options.server, &sdk_dirs)
    };
    let mut seen_web = if no_reload {
        BTreeMap::new()
    } else {
        web_state(&web_files)
    };
    let watches = |files: &[PathBuf], web: &[PathBuf], missing| {
        notifications::Watch::open(files.iter().chain(web).chain(&fallback), missing)
    };
    let mut watcher = (!no_reload)
        .then(|| watches(&files, &web_files, inputs.is_err()))
        .transpose()?;
    let mut seen = source_state(&files);
    let mut build = true;
    let mut event = notifications::Wake::Timeout;
    let timing = dev.options.timing;
    let mut rescan = Instant::now() + timing.rescan;
    while !stopped() {
        dev.reap()?;
        dev.run_job();
        if build {
            build = false;
            dev.cycle_started = Some(Instant::now());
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
                let kind = if attempt == 1 {
                    hirsel_envelope::StreamKind::Snapshot
                } else {
                    hirsel_envelope::StreamKind::Event
                };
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
                Ok(found) => dev.build(found, &|| !no_reload && source_state(&files) != seen),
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
            if !dev.options.json
                && !no_reload
                && attempt == 1
                && outcome == Outcome::Failed
                && result.is_ok()
            {
                eprintln!(
                    "hirsel dev {}: watching for changes. Save a fix to try again.",
                    dev.options.name
                );
            }
            let (receipt, refusal) = dev.control.finish(outcome, superseded);
            if tracing {
                trace::finish();
            }
            if dev.options.json {
                control::record(
                    Some(&dev.options.name),
                    hirsel_envelope::StreamKind::Event,
                    Some(attempt),
                    receipt,
                )?;
                if let Some(refusal) = refusal {
                    control::record(
                        Some(&dev.options.name),
                        hirsel_envelope::StreamKind::Refusal,
                        Some(attempt),
                        serde_json::to_value(refusal)?,
                    )?;
                }
            }
            result?;
            if build {
                continue;
            }
            if !no_reload {
                // Refresh web asset baseline after a build (e.g. SDK regen).
                let next_web = web_assets(&dev.options.server, &sdk_dirs);
                if next_web != web_files {
                    web_files = next_web;
                    watcher = Some(watches(&files, &web_files, inputs.is_err())?);
                }
                seen_web = web_state(&web_files);
            }
            dev.finish_build_cycle();
        }
        if no_reload {
            std::thread::sleep(timing.poll);
            continue;
        }
        let now = Instant::now();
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
                    web_files = web_assets(&dev.options.server, &sdk_dirs);
                    // Keep existing watches through a discovery failure. Register
                    // replacements before observing metadata for the next receipt.
                    watcher = Some(watches(&files, &web_files, found.is_err())?);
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
        if check_web_changes(dev, &sdk_dirs, &mut web_files, &mut seen_web) {
            watcher = Some(watches(&files, &web_files, inputs.is_err())?);
        }
        let wake = rescan.min(now + timing.poll);
        event = watcher
            .as_mut()
            .expect("watcher active when reload is enabled")
            .wait(wake.saturating_duration_since(Instant::now()))?;
    }
    Ok(())
}

fn web_state(paths: &[PathBuf]) -> BTreeMap<PathBuf, super::directory::SourceStamp> {
    paths.iter().cloned().zip(source_state(paths)).collect()
}

fn check_web_changes(
    dev: &Supervisor<'_>,
    sdk_dirs: &[PathBuf],
    web_files: &mut Vec<PathBuf>,
    seen_web: &mut BTreeMap<PathBuf, super::directory::SourceStamp>,
) -> bool {
    let next_files = web_assets(&dev.options.server, sdk_dirs);
    let list_changed = next_files != *web_files;
    let next_state = web_state(&next_files);
    if next_state == *seen_web {
        if list_changed {
            *web_files = next_files;
        }
        return list_changed;
    }
    let mut changed_paths = Vec::new();
    for (path, stamp) in &next_state {
        if seen_web.get(path) != Some(stamp) {
            changed_paths.push(path.clone());
        }
    }
    for path in seen_web.keys() {
        if !next_state.contains_key(path) {
            changed_paths.push(path.clone());
        }
    }
    *web_files = next_files;
    *seen_web = next_state;
    if changed_paths.is_empty() || dev.active.is_none() {
        return list_changed;
    }
    let all_css = changed_paths.iter().all(|path| {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("css"))
    });
    if all_css {
        let web_root = dev.options.server.join("web");
        let dist_root = web_root.join("dist");
        let rel: Vec<String> = changed_paths
            .iter()
            .map(|path| web_url_path(path, &dist_root, &web_root))
            .collect();
        dev.channel.emit_css(&rel);
    } else {
        let generation = dev.active.as_ref().map(|a| a.image.reference.number);
        dev.channel.emit_reload("asset", generation);
    }
    list_changed
}

fn web_url_path(path: &Path, dist_root: &Path, web_root: &Path) -> String {
    let rel = path
        .strip_prefix(dist_root)
        .or_else(|_| path.strip_prefix(web_root))
        .unwrap_or(path);
    format!("/{}", rel.to_string_lossy().replace('\\', "/"))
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
        let generation = self.directory.allocate()?;
        let number = generation.number();
        let path = generation.path().to_path_buf();
        self.control.generation(number);
        // The module request selects packed or dedicated execution. A probe
        // compares an active executable using the inputs that built it.
        let args = self.options.module_args(self.directory, &path, inputs)?;
        let program_args = self.options.build_args(self.directory, &path, inputs)?;
        self.executable_args =
            self.options
                .build_args(self.directory, &self.directory.executable(number), inputs)?;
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
        if matches!(answer, Ok((ResultKind::Changed, _)))
            || matches!(answer, Ok((ResultKind::Unchanged, _))) && self.active.is_none()
        {
            if changed() {
                return Ok(Cycle::Superseded);
            }
            // An executable probe miss reselects the serving mode. An image
            // that exited during capture can no longer answer Unchanged.
            answer = self.compile(&args, RequestKind::Build(None));
            if stopped() {
                return Ok(Cycle::Settled);
            }
        }
        if matches!(answer, Ok((ResultKind::Executable, _))) {
            answer = self.compile(&program_args, RequestKind::Build(None));
            if stopped() {
                return Ok(Cycle::Settled);
            }
        }
        if answer.is_ok() && changed() {
            return Ok(Cycle::Superseded);
        }
        match answer {
            Ok((ResultKind::Built(build), admission)) => {
                use hirsel_meter::trace;
                let image = {
                    let _phase = trace::span("assemble/admit");
                    let root_limit = self
                        .options
                        .build_root
                        .or(inputs.root_limit)
                        .unwrap_or(crate::launch_settings::DEV_PLACE_ROOT);
                    self.candidate(
                        number,
                        &path,
                        &program_args,
                        root_limit,
                        (build, admission),
                        self.options.exec_args(inputs),
                    )
                };
                if stopped() {
                    return Ok(Cycle::Settled);
                }
                match image {
                    Ok(_) if changed() => Ok(Cycle::Superseded),
                    Ok(candidate) => {
                        let _phase = trace::span("activate");
                        Ok(if self.activate(candidate, generation)? {
                            Cycle::Unchanged
                        } else {
                            Cycle::Settled
                        })
                    }
                    Err(error) => {
                        self.broken("identity refusal", error);
                        Ok(Cycle::Settled)
                    }
                }
            }
            Ok((ResultKind::Executable | ResultKind::Changed | ResultKind::Evaluated(_), _)) => {
                self.broken(
                    "build failed",
                    "the program built as neither module nor executable",
                );
                Ok(Cycle::Settled)
            }
            Ok((ResultKind::Unchanged, _)) => {
                self.channel.clear_error();
                self.publish_sdk()?;
                Ok(Cycle::Unchanged)
            }
            Ok((ResultKind::Failed(diagnostic), _)) => {
                if let Some(diagnostic) = diagnostic {
                    self.compiler_refused(diagnostic);
                } else {
                    self.channel.emit_error(
                        None,
                        "the compiler refused the package",
                        None,
                        None,
                        None,
                    );
                }
                self.broken("build failed", "the compiler refused the package");
                Ok(Cycle::Settled)
            }
            Err(error) => {
                self.broken("build failed", error);
                Ok(Cycle::Settled)
            }
        }
    }
}
