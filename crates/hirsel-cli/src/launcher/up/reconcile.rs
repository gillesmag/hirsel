use super::{Error, FLEET_CONTROL_UNIT, fs, install_file, is_hirsel_managed_unit};
use std::io::{self, Write};
use std::path::Path;

const HOST_UNIT: &str = "hirsel.service";
const PENDING_RESTARTS: &str = ".hirsel-up-pending-restarts";
const OPTIONAL_UNITS: &[&str] = &[
    "hirsel-https.socket",
    "hirsel-quic.socket",
    FLEET_CONTROL_UNIT,
];

#[derive(Debug, Default)]
pub(super) struct UnitChanges {
    pub(super) changed: Vec<String>,
    pub(super) removed: Vec<String>,
}

pub(super) fn unit_changes(dir: &Path, desired: &[(String, String)]) -> Result<UnitChanges, Error> {
    let mut changes = UnitChanges::default();
    for (name, body) in desired {
        match fs::read(dir.join(name)) {
            Ok(existing) if existing == body.as_bytes() => (),
            Ok(existing) if is_hirsel_managed_unit(name, &existing) => {
                changes.changed.push(name.clone());
            }
            Ok(_) => {
                return Err(format!(
                    "{name} contains a different unit; inspect it before installing"
                )
                .into());
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => changes.changed.push(name.clone()),
            Err(e) => return Err(e.into()),
        }
    }
    for &name in OPTIONAL_UNITS {
        if desired.iter().any(|(unit, _)| unit == name) {
            continue;
        }
        match fs::read(dir.join(name)) {
            Ok(existing) if is_hirsel_managed_unit(name, &existing) => {
                changes.removed.push(name.to_owned());
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(changes)
}

pub(super) fn apply_units(
    dir: &Path,
    desired: &[(String, String)],
    changes: &UnitChanges,
) -> Result<(), Error> {
    for (name, body) in desired {
        install_file(dir, name, body)?;
    }
    for name in &changes.removed {
        fs::remove_file(dir.join(name))?;
    }
    if !changes.removed.is_empty() {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

fn record_restarts<'a>(
    dir: &Path,
    desired: &'a [(String, String)],
    changes: &UnitChanges,
) -> Result<Vec<&'a str>, Error> {
    let path = dir.join(PENDING_RESTARTS);
    let previous = match fs::read_to_string(&path) {
        Ok(previous) => previous,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let restarts: Vec<&str> = desired
        .iter()
        .filter_map(|(name, _)| {
            (changes.changed.contains(name)
                || previous.lines().any(|pending| pending == name)
                || (name == HOST_UNIT && !changes.removed.is_empty()))
            .then_some(name.as_str())
        })
        .collect();
    let pending = restarts.join("\n");
    if pending != previous {
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(pending.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(restarts)
}

pub(super) fn reconcile_units(
    dir: &Path,
    desired: &[(String, String)],
    changes: UnitChanges,
    mut systemctl: impl FnMut(&[&str]) -> Result<(), Error>,
) -> Result<(), Error> {
    // Record the restart before changing the files. A retry can see matching
    // files while systemd still has an old socket or service process.
    let restarts = record_restarts(dir, desired, &changes)?;
    for removed in &changes.removed {
        systemctl(&["stop", removed])?;
        systemctl(&["disable", removed])?;
    }
    apply_units(dir, desired, &changes)?;
    systemctl(&["daemon-reload"])?;

    let mut stop_args = vec!["stop", HOST_UNIT];
    stop_args.extend(
        restarts
            .iter()
            .copied()
            .filter(|unit| unit.ends_with(".socket")),
    );
    let sockets_changed = stop_args.len() > 2;
    if sockets_changed {
        systemctl(&stop_args)?;
    }
    if restarts.contains(&FLEET_CONTROL_UNIT) {
        systemctl(&["restart", FLEET_CONTROL_UNIT])?;
    }
    let host_action = if sockets_changed || restarts.is_empty() {
        "start"
    } else {
        "restart"
    };
    systemctl(&[host_action, HOST_UNIT]).map_err(|error| {
        format!("{error}; inspect journalctl -u hirsel.service and the hirsel socket units")
    })?;
    if desired.iter().any(|(name, _)| name == FLEET_CONTROL_UNIT) {
        systemctl(&["enable", FLEET_CONTROL_UNIT])?;
    }
    systemctl(&["enable", HOST_UNIT])?;
    match fs::remove_file(dir.join(PENDING_RESTARTS)) {
        Ok(()) => fs::File::open(dir)?.sync_all()?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
