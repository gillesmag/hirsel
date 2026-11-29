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
        (Some(_), Some(_)) => Err(format!(
            "{key}: set on the command line and in the configuration file"
        )),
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
    let declared = hirsel_pkg::package_workspace::launch_settings(package)?;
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

#[derive(Clone, Copy, Debug)]
pub(crate) struct HostPolicy {
    pub admission_ms: u64,
    pub cutover_pause_ms: u64,
    pub source_bytes: u64,
    pub manifest_bytes: u64,
    pub diagnostics_bytes: u64,
    pub reply_bytes: u64,
    pub backoff_first: u64,
    pub max: u64,
    pub healthy_reset: u64,
    pub interval: u64,
    pub publication_grace: u64,
}
impl HostPolicy {
    pub fn resolve(
        cli: &mut Assignments,
        file: Option<&hirsel_config_schema::host_v1::Host>,
    ) -> Result<Self, String> {
        let mut number = |field: Number, from_file: Option<u64>| -> Result<u64, String> {
            let value = merge(field.key, cli.number(field)?, from_file)?
                .or(field.default)
                .unwrap();
            field.check(value)
        };
        let operator = file.and_then(|f| f.operator.as_ref());
        let restart = file.and_then(|f| f.restart.as_ref());
        let gc = file.and_then(|f| f.gc.as_ref());
        let policy = Self {
            admission_ms: number(ADMISSION_MS, operator.and_then(|s| s.admission_ms))?,
            cutover_pause_ms: number(CUTOVER_PAUSE_MS, operator.and_then(|s| s.cutover_pause_ms))?,
            source_bytes: number(SOURCE_BYTES, operator.and_then(|s| s.source_bytes))?,
            manifest_bytes: number(MANIFEST_BYTES, operator.and_then(|s| s.manifest_bytes))?,
            diagnostics_bytes: number(
                DIAGNOSTICS_BYTES,
                operator.and_then(|s| s.diagnostics_bytes),
            )?,
            reply_bytes: number(REPLY_BYTES, operator.and_then(|s| s.reply_bytes))?,
            backoff_first: number(BACKOFF_FIRST, restart.and_then(|s| s.backoff_first))?,
            max: number(MAX, restart.and_then(|s| s.max))?,
            healthy_reset: number(HEALTHY_RESET, restart.and_then(|s| s.healthy_reset))?,
            interval: number(INTERVAL, gc.and_then(|s| s.interval))?,
            publication_grace: number(PUBLICATION_GRACE, gc.and_then(|s| s.publication_grace))?,
        };
        if policy.backoff_first > policy.max {
            return Err("host.restart.backoff_first exceeds host.restart.max".into());
        }
        if policy.source_bytes + policy.manifest_bytes
            > crate::launcher::admit::protocol::MAX_FRAME as u64
        {
            return Err("host.operator.source_bytes plus host.operator.manifest_bytes exceeds launcher frame".into());
        }
        Ok(policy)
    }

    pub fn bootstrap_arguments(self) -> [u64; 11] {
        [
            self.admission_ms,
            self.cutover_pause_ms,
            self.source_bytes,
            self.manifest_bytes,
            self.diagnostics_bytes,
            self.reply_bytes,
            self.backoff_first,
            self.max,
            self.healthy_reset,
            self.interval,
            self.publication_grace,
        ]
    }
}
#[cfg(test)]
impl Default for HostPolicy {
    fn default() -> Self {
        Self::resolve(&mut Assignments::default(), None).unwrap()
    }
}
