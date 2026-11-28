//! Bind typed CLI assignments at the same boundaries as manifest settings.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub(crate) use hirsel_config_schema::launch::*;

#[derive(Default)]
pub(crate) struct Assignments(BTreeMap<String, String>);

impl Assignments {
    pub(crate) fn insert(&mut self, assignment: &str) -> Result<(), String> {
        let (key, value) = assignment
            .split_once('=')
            .ok_or("--set requires KEY=VALUE")?;
        if self.0.insert(key.into(), value.into()).is_some() {
            return Err(format!("{key}: repeated setting"));
        }
        Ok(())
    }

    pub(crate) fn number(&mut self, field: Number) -> Result<Option<u64>, String> {
        self.0
            .remove(field.key)
            .map(|value| field.parse(&value))
            .transpose()
    }

    pub(crate) fn take(&mut self, key: &str) -> Option<String> {
        self.0.remove(key)
    }

    pub(crate) fn recording(&mut self) -> Result<Option<bool>, String> {
        self.take(RECORDING)
            .map(|value| {
                value
                    .parse()
                    .map_err(|_| format!("{RECORDING} requires true or false"))
            })
            .transpose()
    }

    pub(crate) fn finish(self) -> Result<(), String> {
        if let Some((key, _)) = self.0.into_iter().next() {
            return Err(format!("unknown setting for this command: {key}"));
        }
        Ok(())
    }
}

pub(crate) fn merge<T>(
    key: &str,
    cli: Option<T>,
    manifest: Option<T>,
) -> Result<Option<T>, String> {
    match (cli, manifest) {
        (Some(_), Some(_)) => Err(format!("{key}: set on the command line and in hirsel.hcfg")),
        (cli, manifest) => Ok(cli.or(manifest)),
    }
}

pub(crate) fn duration(field: Number, value: u64) -> Result<Duration, String> {
    let value = Duration::from_millis(field.check(value)?);
    Instant::now()
        .checked_add(value)
        .map(|_| value)
        .ok_or_else(|| format!("{}: deadline does not fit this host's clock", field.key))
}

/// Fill omitted source settings using the group's approved recipe.
pub(crate) fn forward_approved(
    package: &std::path::Path,
    approved: &hirsel_core_ir::release_recipe::Launch,
    args: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let declared = crate::package_workspace::launch_settings(package)?;
    for (key, explicit, current) in [
        (BUILD_ROOT.key, declared.root_limit, approved.root_limit),
        (PLACE_BYTES.key, declared.n_place, approved.n_place),
    ] {
        match explicit {
            None => args.extend(["--set".into(), format!("{key}={current}")]),
            Some(value) if value == current => {}
            Some(value) => {
                return Err(format!(
                    "{key}: {value} differs from the approved allowance {current}"
                )
                .into());
            }
        }
    }
    Ok(())
}
