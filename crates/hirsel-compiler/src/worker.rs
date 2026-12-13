//! Bounded stdin, stdout and stderr for confined Compiler capability workers.
use crate::grant::module::{
    EVALUATE_WORKER, GUEST_CACHE, GUEST_IMAGE_LIMIT, GUEST_STAGING, WORKER as MODULE_WORKER,
};
use crate::{Caps, Job, Limit, MEMORY_STATUS, Refusal, Service, host, supervise, unavailable};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) use supervise::Reply;

pub(crate) fn run(
    service: &Service,
    arg: &str,
    caps: Caps,
    diagnostics_limit: usize,
    cancelled: &AtomicBool,
    images: bool,
    write: impl FnOnce(&mut supervise::Input<'_>) -> std::io::Result<()> + Send,
) -> Result<Reply, Refusal> {
    run_with(
        service,
        arg,
        caps,
        diagnostics_limit,
        cancelled,
        write,
        true,
        0,
        images,
    )
}

/// Use the existing PACK-3 module process caps. Registry admission and, where
/// the host can confine it, guest evaluation run under OS confinement.
pub(crate) fn run_module(
    service: &Service,
    input_bytes: u64,
    cancelled: &AtomicBool,
    arg: &str,
    caps: Caps,
    diagnostics_limit: usize,
    write: impl FnOnce(&mut supervise::Input<'_>) -> std::io::Result<()> + Send,
) -> Result<Reply, Refusal> {
    run_with(
        service,
        arg,
        caps,
        diagnostics_limit,
        cancelled,
        write,
        false,
        input_bytes,
        false,
    )
}

fn run_with(
    service: &Service,
    arg: &str,
    caps: Caps,
    diagnostics_limit: usize,
    cancelled: &AtomicBool,
    write: impl FnOnce(&mut supervise::Input<'_>) -> std::io::Result<()> + Send,
    confine_registry: bool,
    input_bytes: u64,
    images: bool,
) -> Result<Reply, Refusal> {
    if cancelled.load(Ordering::Acquire) {
        return Err(unavailable("cancelled"));
    }
    let executable = service.executable(arg)?;
    let seat = service.seat(input_bytes)?;

    let name = format!(
        "worker-{}-{}",
        std::process::id(),
        service.jobs.fetch_add(1, Ordering::Relaxed)
    );
    let job = Job(service.scratch.join(&name));
    let runtime = job.0.join("run");
    let cache = job.0.join("cache");
    let data = job.0.join("data");
    let tmp = job.0.join("tmp");
    let setup = || -> std::io::Result<()> {
        for dir in [&job.0, &runtime, &cache, &data, &tmp] {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    };
    setup().map_err(unavailable)?;
    let guest = arg == EVALUATE_WORKER;
    let staging = if guest {
        service.stage_guest(&name).ok().flatten()
    } else if images {
        service.stage(&name).map_err(unavailable)?
    } else {
        None
    };

    let spec = host::ConfinementSpec {
        worker: executable,
        scratch: &job.0,
        images: staging
            .as_ref()
            .map(|staging| (staging.accepted.as_path(), staging.staged.as_path())),
        cpu_seconds: caps.cpu_seconds,
        memory_bytes: caps.memory_bytes,
        file_bytes: caps.output_bytes.saturating_add(1),
    };
    let confinement = (confine_registry || guest && host::CONFINES_GUEST)
        .then(|| host::Confinement::prepare(&spec))
        .transpose()
        .map_err(unavailable)?;

    let mut command = if let Some(confinement) = &confinement {
        confinement.command(arg)
    } else {
        let mut command = std::process::Command::new(executable);
        command.arg(arg);
        let cpu = spec.cpu_seconds;
        let file = spec.file_bytes;
        // SAFETY: these are the same async-signal-safe cap setters as PACK-3.
        unsafe { command.pre_exec(move || host::confine(cpu, file)) };
        command
    };
    caps.environ(&mut command)
        .env("XDG_CACHE_HOME", &cache)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("HOME", &job.0)
        .env("TMPDIR", &tmp)
        .current_dir(&job.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if guest && let Some(staging) = &staging {
        command
            .env(GUEST_CACHE, &staging.accepted)
            .env(GUEST_STAGING, &staging.staged)
            .env(
                GUEST_IMAGE_LIMIT,
                staging.file_limit(caps.output_bytes).to_string(),
            );
    }
    if images {
        use crate::check_library::wire::{IMAGES_ENV, STAGING_ENV};
        match &staging {
            Some(staging) => command
                .env(IMAGES_ENV, &staging.accepted)
                .env(STAGING_ENV, &staging.staged),
            None => command.env(STAGING_ENV, job.0.join("images")),
        };
    }
    if images || guest || arg == MODULE_WORKER {
        use crate::check_library::wire::{STORE_ENV, TOOLCHAIN_ENV};
        command.env(STORE_ENV, job.0.join("store"));
        let worker = std::fs::canonicalize(&service.worker).map_err(unavailable)?;
        if let Some(root) = host::installed_toolchain_root(&worker).map_err(unavailable)? {
            command.env(TOOLCHAIN_ENV, root);
        }
    }
    if confinement.is_none()
        && let Some(path) = std::env::var_os(crate::grant::module::METRICS)
    {
        command.env(crate::grant::module::METRICS, path);
    }

    let reply = supervise::run(
        &mut command,
        &seat,
        caps.wall_ms,
        caps.output_bytes as usize,
        diagnostics_limit,
        cancelled,
        write,
    )?;
    let status = reply.status;

    match (status.code(), status.signal()) {
        (Some(0), _) => {}
        (Some(MEMORY_STATUS), _) => return Err(Refusal::Limit(Limit::Memory)),
        _ if confinement
            .as_ref()
            .is_some_and(host::Confinement::memory_limit_hit) =>
        {
            return Err(Refusal::Limit(Limit::Memory));
        }
        (_, Some(libc::SIGXCPU)) => return Err(Refusal::Limit(Limit::Cpu)),
        (_, Some(libc::SIGXFSZ)) => return Err(Refusal::Limit(Limit::Output)),
        _ => {}
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(unavailable("cancelled"));
    }
    // An accepted or rejected head leaves complete images of what it checked.
    if let (Some(staging), Some(0 | 1)) = (&staging, status.code()) {
        service.promote(staging);
    }
    Ok(reply)
}
