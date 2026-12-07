//! PACK-3 settings for a host that opens a local module service and loader.
use crate::{Caps, EvaluateLimits, Service};
use hirsel_config_schema::{host_v1, launch as field, registry};
use std::path::PathBuf;

pub const DEFAULT_RETIRED_BYTES: u64 = field::MODULE_RETIRED.default.unwrap();

#[derive(Debug)]
pub struct ModulePolicy {
    caps: Caps,
    workers: usize,
    queue: usize,
    input_allowance: u64,
    retired_code_bytes: u64,
}

impl ModulePolicy {
    pub fn resolve(
        source: Option<&host_v1::ModuleSettings>,
        assignments: &[&str],
        memory: u64,
    ) -> Result<Self, String> {
        let mut cli = crate::grant_settings::Assignments::new(assignments)?;
        let mut number = |field: field::Number, value| -> Result<u64, String> {
            Ok(cli.number(field.key, value)?.or(field.default).unwrap())
        };
        let caps = Caps {
            cpu_seconds: number(field::MODULE_CPU, source.and_then(|s| s.cpu_seconds))?,
            memory_bytes: number(field::MODULE_MEMORY, source.and_then(|s| s.memory_bytes))?,
            wall_ms: number(field::MODULE_WALL, source.and_then(|s| s.wall_ms))?,
            input_bytes: number(field::MODULE_INPUT, source.and_then(|s| s.input_bytes))?,
            output_bytes: number(field::MODULE_OUTPUT, source.and_then(|s| s.output_bytes))?,
            diagnostics_bytes: number(
                field::MODULE_DIAGNOSTICS,
                source.and_then(|s| s.diagnostics_bytes),
            )? as usize,
        };
        let retired = number(
            field::MODULE_RETIRED,
            source.and_then(|s| s.retired_code_bytes),
        )?;
        let evaluate = (
            number(
                field::MODULE_EVALUATE_STEPS,
                source.and_then(|s| s.evaluate_steps),
            )?,
            number(
                field::MODULE_EVALUATE_BYTES,
                source.and_then(|s| s.evaluate_bytes),
            )?,
        );
        let workers = cli
            .number("host.compiler.workers", source.and_then(|s| s.workers))?
            .unwrap_or(registry::DEFAULT_WORKERS);
        let queue = cli
            .number("host.compiler.queue", source.and_then(|s| s.queue))?
            .unwrap_or(registry::DEFAULT_QUEUE);
        cli.finish()?;
        // A pack host serves no guest evaluation; its settings are still checked.
        EvaluateLimits::bind(evaluate.0, evaluate.1)?;
        field::check_bounds(&[
            (field::MODULE_EVALUATE_BYTES, evaluate.1),
            (field::MODULE_MEMORY, caps.memory_bytes),
        ])?;
        Self::bind(caps, workers, queue, retired, memory)
    }

    pub fn bind(
        caps: Caps,
        workers: u64,
        queue: u64,
        retired_code_bytes: u64,
        memory: u64,
    ) -> Result<Self, String> {
        for (field, value) in [
            (field::MODULE_CPU, caps.cpu_seconds),
            (field::MODULE_WALL, caps.wall_ms),
            (field::MODULE_MEMORY, caps.memory_bytes),
            (field::MODULE_INPUT, caps.input_bytes),
            (field::MODULE_OUTPUT, caps.output_bytes),
            (field::MODULE_DIAGNOSTICS, caps.diagnostics_bytes as u64),
            (field::MODULE_RETIRED, retired_code_bytes),
        ] {
            field.check(value)?;
        }
        if workers == 0 || workers > usize::MAX as u64 {
            return Err("host.compiler.workers must be a positive host count".into());
        }
        if queue > usize::MAX as u64 - workers {
            return Err(
                "host.compiler.queue and host.compiler.workers exceed the host count".into(),
            );
        }
        let retired_funded = memory
            .checked_sub(retired_code_bytes)
            .ok_or("host.compiler.retired_code_bytes exceeds the host allowance")?;
        let reserved = caps
            .memory_bytes
            .checked_add(caps.output_bytes)
            .and_then(|n| n.checked_add(caps.diagnostics_bytes as u64))
            .and_then(|n| n.checked_mul(workers));
        let input_allowance = reserved.and_then(|n| retired_funded.checked_sub(n))
            .filter(|n| *n >= caps.input_bytes)
            .ok_or("host.compiler.workers, memory_bytes, output_bytes, diagnostics_bytes, retired_code_bytes and input_bytes exceed the host allowance")?;
        Ok(Self {
            caps,
            workers: workers as usize,
            queue: queue as usize,
            retired_code_bytes,
            input_allowance,
        })
    }

    pub fn retired_code_bytes(&self) -> u64 {
        self.retired_code_bytes
    }

    pub fn service(&self, worker: PathBuf, scratch: PathBuf) -> Service {
        Service::new(
            worker,
            scratch,
            self.caps,
            self.workers,
            self.queue,
            self.input_allowance,
        )
    }
}
