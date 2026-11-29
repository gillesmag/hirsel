use super::memo::Budget;
use crate::launch_settings::*;
use hirsel_cli_args::{Request, ServeOption};
use hirsel_config_schema::host_v1::ResidentSession;
use std::path::Path;
use std::time::Duration;

/// The bound server settings. A stop request only connects to the current server.
pub(crate) struct Serve(pub(super) Option<Budget>);

impl Serve {
    pub(crate) fn read(
        invocation: Request<ServeOption>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        if invocation.positional.is_some() {
            return Err("serve takes no package: one server serves every directory".into());
        }
        let mut settings = Assignments::default();
        let mut file = None;
        let stop = invocation.options.contains(&ServeOption::Stop);
        if stop
            && invocation
                .options
                .iter()
                .any(|option| *option != ServeOption::Stop)
        {
            return Err("serve --stop takes no settings".into());
        }
        if stop {
            return Ok(Self(None));
        }
        for option in invocation.options {
            match option {
                ServeOption::Setting(value) => settings.insert(&value)?,
                ServeOption::SettingsFile(path) => {
                    if file.is_some() {
                        return Err("repeated --settings for serve".into());
                    }
                    file = Some(hirsel_config_schema::read_file::<ResidentSession>(
                        Path::new(&path),
                    )?);
                }
                ServeOption::Stop => unreachable!(),
            }
        }
        let resident = file.and_then(|s| s.host.compiler).and_then(|s| s.resident);
        let r = resident.as_ref();
        let mut number = |field: Number, file_value, fallback: u64| {
            let value = merge(field.key, settings.number(field)?, file_value)?;
            field.check(value.or(field.default).unwrap_or(fallback))
        };
        let idle_exit = Duration::from_secs(number(RESIDENT_IDLE, r.and_then(|r| r.idle_exit), 0)?);
        let collect_after = Duration::from_secs(number(
            RESIDENT_COLLECT,
            r.and_then(|r| r.collect_after),
            0,
        )?);
        let limit = hirsel_guard::limit().unwrap_or(hirsel_guard::DEFAULT_LIMIT);
        let mut bytes = |field: Number, value, fallback| -> Result<u64, String> {
            let value = number(field, value, fallback)?;
            if value > limit {
                return Err(format!(
                    "{}: {value} bytes exceeds the inherited {limit} bytes",
                    field.key
                ));
            }
            Ok(value)
        };
        let budget = Budget {
            idle_exit,
            collect_after,
            retain: bytes(RESIDENT_BUDGET, r.and_then(|r| r.budget), limit / 4)?,
            pressure: bytes(RESIDENT_PRESSURE, r.and_then(|r| r.pressure), limit / 2)?,
            remembered_links: bytes(
                RESIDENT_LINKS,
                r.and_then(|r| r.remembered_links),
                limit.min(256 << 20),
            )?,
        };
        settings.finish()?;
        Ok(Self(Some(budget)))
    }
}
