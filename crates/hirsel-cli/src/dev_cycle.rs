//! The watch loop: the first observed change starts a cycle, and a newer
//! save supersedes a cycle that has not reached Swapping.
use super::{
    Error, Sources, Supervisor, control, fallback_sources, image_ref_json, notifications,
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
                "Interrupted"
            } else if matches!(result, Ok(Cycle::Superseded)) {
                // The newer save starts the next cycle at once.
                seen = source_state(&files);
                build = true;
                "Superseded"
            } else if matches!(result, Ok(Cycle::Unchanged)) {
                eprintln!("hirsel dev: unchanged");
                "Unchanged"
            } else if result.is_ok() && advanced {
                "Activated"
            } else {
                "Failed"
            };
            if dev.options.workspace && !dev.options.json {
                eprintln!("hirsel dev {}: {outcome}", dev.options.name);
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
