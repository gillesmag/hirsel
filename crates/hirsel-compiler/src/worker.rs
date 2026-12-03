//! Bounded stdin, stdout and stderr for confined Compiler capability workers.
use crate::grant::module::{EVALUATE_WORKER, GUEST_CACHE, GUEST_IMAGE_LIMIT, GUEST_STAGING};
use crate::{Caps, Job, Limit, MEMORY_STATUS, Refusal, Service, host, unavailable};
use std::io::{BufWriter, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{ChildStdin, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

pub(crate) struct Reply {
    pub(crate) status: ExitStatus,
    pub(crate) bytes: Vec<u8>,
    pub(crate) diagnostics: Vec<u8>,
}

pub(crate) fn run(
    service: &Service,
    arg: &str,
    caps: Caps,
    diagnostics_limit: usize,
    cancelled: &AtomicBool,
    images: bool,
    write: impl FnOnce(&mut BufWriter<&mut ChildStdin>) -> std::io::Result<()> + Send,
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

/// Use the existing PACK-3 module process caps. Registry admission has a
/// distinct confinement contract for a shared registry service.
pub(crate) fn run_module(
    service: &Service,
    input_bytes: u64,
    cancelled: &AtomicBool,
    arg: &str,
    caps: Caps,
    diagnostics_limit: usize,
    write: impl FnOnce(&mut BufWriter<&mut ChildStdin>) -> std::io::Result<()> + Send,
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
    write: impl FnOnce(&mut BufWriter<&mut ChildStdin>) -> std::io::Result<()> + Send,
    confine_registry: bool,
    input_bytes: u64,
    images: bool,
) -> Result<Reply, Refusal> {
    if cancelled.load(Ordering::Acquire) {
        return Err(unavailable("cancelled"));
    }
    let _seat = service.seat(input_bytes)?;

    // 2. Create private per-job scratch directory (removed on drop; zero bytes
    //    persist on refusal).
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
    // The checked images this worker may read and where it stages its own.
    let guest = arg == EVALUATE_WORKER;
    let staging = if guest {
        service.stage_guest(&name).ok().flatten()
    } else if images {
        service.stage(&name).map_err(unavailable)?
    } else {
        None
    };

    // 3. Prepare OS confinement before spawning; fail closed with Unavailable if
    //    confinement or resource caps cannot be enforced on this host.
    let spec = host::ConfinementSpec {
        worker: &service.worker,
        scratch: &job.0,
        images: staging
            .as_ref()
            .map(|staging| (staging.accepted.as_path(), staging.staged.as_path())),
        cpu_seconds: caps.cpu_seconds,
        memory_bytes: caps.memory_bytes,
        file_bytes: caps.output_bytes.saturating_add(1),
    };
    let confinement = confine_registry
        .then(|| host::Confinement::prepare(&spec))
        .transpose()
        .map_err(unavailable)?;

    let mut command = if let Some(confinement) = &confinement {
        confinement.command(arg)
    } else {
        let mut command = std::process::Command::new(&service.worker);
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
    if let Some(staging) = &staging {
        if guest {
            command
                .env(GUEST_CACHE, &staging.accepted)
                .env(GUEST_STAGING, &staging.staged)
                .env(
                    GUEST_IMAGE_LIMIT,
                    staging.file_limit(caps.output_bytes).to_string(),
                );
        } else {
            command
                .env(crate::check_library::wire::IMAGES_ENV, &staging.accepted)
                .env(crate::check_library::wire::STAGING_ENV, &staging.staged);
        }
    }
    if confinement.is_none()
        && let Some(path) = std::env::var_os(crate::grant::module::METRICS)
    {
        // The PACK-3 module worker's opt-in stage timings.
        command.env(crate::grant::module::METRICS, path);
    }

    let deadline = Instant::now() + Duration::from_millis(caps.wall_ms);
    let mut child = command.spawn().map_err(unavailable)?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let child_pid = child.id() as libc::pid_t;

    let output_limit = caps.output_bytes as usize;
    let diag_limit = diagnostics_limit;
    let output_overflow = Arc::new(AtomicBool::new(false));
    let overflow_flag = Arc::clone(&output_overflow);

    let (stdout_tx, stdout_rx) = mpsc::channel();
    let (stderr_tx, stderr_rx) = mpsc::channel();

    let (status, reply_bytes, stderr_bytes, overflowed) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let mut buffered = std::io::BufWriter::with_capacity(64 << 10, &mut stdin);
            let _ = write(&mut buffered).and_then(|()| buffered.flush());
            drop(buffered);
            drop(stdin);
        });
        let out_reader = scope.spawn(move || {
            let mut kept = Vec::new();
            let mut chunk = [0u8; 8192];
            let mut overflowed = false;
            while let Ok(read @ 1..) = stdout.read(&mut chunk) {
                let remaining = output_limit.saturating_sub(kept.len());
                if read > remaining {
                    overflowed = true;
                    overflow_flag.store(true, Ordering::Release);
                    drop(stdout);
                    break;
                }
                kept.extend_from_slice(&chunk[..read]);
            }
            let _ = stdout_tx.send((kept, overflowed));
        });
        let err_reader = scope.spawn(move || {
            let mut kept = Vec::new();
            let mut chunk = [0u8; 4096];
            // Always drain stderr to EOF so the worker never blocks on a full pipe.
            while let Ok(read @ 1..) = stderr.read(&mut chunk) {
                let room = diag_limit.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..read.min(room)]);
            }
            let _ = stderr_tx.send(kept);
        });

        let mut status = None;
        while Instant::now() < deadline {
            if cancelled.load(Ordering::Acquire) || output_overflow.load(Ordering::Acquire) {
                // SAFETY: child leads its own process group and is unreaped.
                unsafe { libc::kill(-child_pid, libc::SIGKILL) };
                status = child.wait().ok();
                break;
            }
            match child.try_wait() {
                Ok(Some(exited)) => {
                    status = Some(exited);
                    break;
                }
                Ok(None) => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => break,
            }
        }
        if status.is_none() {
            // SAFETY: child leads its own process group and is unreaped.
            unsafe { libc::kill(-child_pid, libc::SIGKILL) };
            let _ = child.wait();
        }
        let _ = writer.join();
        let _ = out_reader.join();
        let _ = err_reader.join();
        let (reply_bytes, overflowed) = stdout_rx.recv().unwrap_or_default();
        let stderr_bytes = stderr_rx.recv().unwrap_or_default();
        (status, reply_bytes, stderr_bytes, overflowed)
    });

    if overflowed || output_overflow.load(Ordering::Acquire) {
        return Err(Refusal::Limit(Limit::Output));
    }
    let Some(status) = status else {
        return Err(Refusal::Limit(Limit::Wall));
    };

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
    Ok(Reply {
        status,
        bytes: reply_bytes,
        diagnostics: stderr_bytes,
    })
}
