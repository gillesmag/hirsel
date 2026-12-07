//! The operator binds one compiler designation before admitting its first call.
use crate::{CheckLibraryCaps, EvaluateLimits, ImageCache};
use hirsel_config_schema::{launch, registry};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct GrantSettings {
    pub check: CheckLibraryCaps,
    pub images: ImageCache,
    pub workers: usize,
    pub queue: usize,
    pub input_allowance: u64,
    pub evaluate: EvaluateLimits,
}

impl GrantSettings {
    pub fn read(file: Option<&Path>, assignments: &[&str], memory: u64) -> Result<Self, String> {
        let file = file
            .map(hirsel_config_schema::read_file::<registry::Settings>)
            .transpose()
            .map_err(|e| e.to_string())?;
        let check = file
            .as_ref()
            .and_then(|s| s.host.registry.as_ref())
            .and_then(|r| r.check.as_ref());
        let file_check = check;
        let pool = file.as_ref().and_then(|s| s.host.compiler.as_ref());
        let mut cli = Assignments::new(assignments)?;
        let mut value =
            |key: &str, from_file: Option<u64>, default, min, max| -> Result<u64, String> {
                let n = cli.number(key, from_file)?.unwrap_or(default);
                if !(min..=max).contains(&n) {
                    return Err(format!("{key}: {n} is outside {min} through {max}"));
                }
                Ok(n)
            };
        let workers = value(
            "host.compiler.workers",
            pool.and_then(|p| p.workers),
            registry::DEFAULT_WORKERS,
            1,
            usize::MAX as u64,
        )?;
        let queue = value(
            "host.compiler.queue",
            pool.and_then(|p| p.queue),
            registry::DEFAULT_QUEUE,
            0,
            usize::MAX as u64 - workers,
        )?;
        let d = CheckLibraryCaps::REGISTRY;
        let check = CheckLibraryCaps {
            cpu_seconds: value(
                "host.registry.check.cpu_seconds",
                check.and_then(|c| c.cpu_seconds),
                d.cpu_seconds,
                1,
                i64::MAX as u64 - 1,
            )?,
            wall_ms: value(
                "host.registry.check.wall_ms",
                check.and_then(|c| c.wall_ms),
                d.wall_ms,
                1,
                u64::MAX / 1_000_000,
            )?,
            memory_bytes: value(
                "host.registry.check.memory_bytes",
                check.and_then(|c| c.memory_bytes),
                d.memory_bytes,
                1,
                memory,
            )?,
            max_raw_content_bytes: value(
                "host.registry.check.raw_bytes",
                check.and_then(|c| c.raw_bytes),
                d.max_raw_content_bytes,
                1,
                64 << 20,
            )?,
            max_total_content_bytes: value(
                "host.registry.check.total_bytes",
                check.and_then(|c| c.total_bytes),
                d.max_total_content_bytes,
                1,
                isize::MAX as u64,
            )?,
            max_packages: value(
                "host.registry.check.packages",
                check.and_then(|c| c.packages),
                d.max_packages as u64,
                1,
                u32::MAX.into(),
            )? as usize,
            max_history_metadata_bytes: value(
                "host.registry.check.history_bytes",
                check.and_then(|c| c.history_bytes),
                d.max_history_metadata_bytes,
                4,
                isize::MAX as u64,
            )?,
            output_bytes: value(
                "host.registry.check.output_bytes",
                check.and_then(|c| c.output_bytes),
                d.output_bytes,
                1,
                isize::MAX as u64,
            )?,
            diagnostics_bytes: value(
                "host.registry.check.diagnostics_bytes",
                check.and_then(|c| c.diagnostics_bytes),
                d.diagnostics_bytes as u64,
                1,
                (isize::MAX as u64) - 128,
            )? as usize,
        };
        let byte_limit = value(
            "host.registry.check.image_bytes",
            file_check.and_then(|c| c.image_bytes),
            registry::DEFAULT_CHECK_IMAGE_BYTES,
            0,
            u64::MAX,
        )?;
        let directory = cli
            .text(
                "host.registry.check.images",
                file_check.and_then(|c| c.images.as_deref()),
            )?
            .map(PathBuf::from);
        if directory.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err("host.registry.check.images: expected an absolute directory path".into());
        }
        let images = ImageCache {
            directory,
            byte_limit,
        };
        let evaluate_steps = cli.number(launch::MODULE_EVALUATE_STEPS.key, None)?;
        let evaluate_bytes = cli.number(launch::MODULE_EVALUATE_BYTES.key, None)?;
        cli.finish()?;
        let evaluate = EvaluateLimits::bind(
            evaluate_steps.unwrap_or(EvaluateLimits::DEFAULT.steps),
            evaluate_bytes.unwrap_or(EvaluateLimits::DEFAULT.bytes),
        )?;
        if evaluate.bytes > check.memory_bytes {
            return Err(format!(
                "{} exceeds host.registry.check.memory_bytes",
                launch::MODULE_EVALUATE_BYTES.key
            ));
        }
        if check.max_raw_content_bytes > check.max_total_content_bytes {
            return Err(
                "host.registry.check.raw_bytes exceeds host.registry.check.total_bytes".into(),
            );
        }
        let reserved = check
            .memory_bytes
            .checked_add(check.output_bytes)
            .and_then(|n| n.checked_add(check.diagnostics_bytes as u64))
            .and_then(|n| n.checked_mul(workers));
        // A single head has a digest, two length words and two empty counts.
        // Hold its reply reservation until the caller collects or cancels it.
        let one_call = check.max_raw_content_bytes
            + 96
            + check.output_bytes.max(check.diagnostics_bytes as u64);
        let input_allowance = reserved
            .and_then(|bytes| memory.checked_sub(bytes))
            .filter(|bytes| *bytes >= one_call)
            .ok_or("host.compiler.workers cannot fund host.registry.check.memory_bytes, output_bytes, diagnostics_bytes and one raw_bytes input and reply")?;
        Ok(Self {
            check,
            images,
            workers: workers as usize,
            queue: queue as usize,
            input_allowance,
            evaluate,
        })
    }
}

pub(super) struct Assignments<'a>(BTreeMap<&'a str, &'a str>);

impl<'a> Assignments<'a> {
    pub(super) fn new(assignments: &[&'a str]) -> Result<Self, String> {
        let mut fields = BTreeMap::new();
        for assignment in assignments {
            let (key, value) = assignment
                .split_once('=')
                .ok_or("expected a qualified setting=value")?;
            if fields.insert(key, value).is_some() {
                return Err(format!("{key}: repeated compiler setting"));
            }
        }
        Ok(Self(fields))
    }

    pub(super) fn number(&mut self, key: &str, file: Option<u64>) -> Result<Option<u64>, String> {
        match (self.0.remove(key), file) {
            (Some(_), Some(_)) => Err(format!(
                "{key}: assigned on the command line and in the settings file"
            )),
            (Some(text), None) => text
                .parse()
                .map(Some)
                .map_err(|_| format!("{key}: expected u64")),
            (None, value) => Ok(value),
        }
    }

    pub(super) fn text(
        &mut self,
        key: &str,
        file: Option<&'a str>,
    ) -> Result<Option<&'a str>, String> {
        match (self.0.remove(key), file) {
            (Some(_), Some(_)) => Err(format!(
                "{key}: assigned on the command line and in the settings file"
            )),
            (Some(text), None) => Ok(Some(text)),
            (None, value) => Ok(value),
        }
    }

    pub(super) fn finish(self) -> Result<(), String> {
        if let Some((key, _)) = self.0.first_key_value() {
            return Err(format!("unknown compiler setting {key}"));
        }
        Ok(())
    }
}
