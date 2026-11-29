//! The `Compiler` service's supervisor (PACK-3).
//!
//! A pack host links this crate and no compiler. [`Service::compile`] runs one compile
//! in a worker process, the `hirsel` tool, under the service's caps, and answers with a
//! checked module or one [`Refusal`]. Whatever the worker does, the caller's process
//! only waits: it holds no worker memory and it stops waiting at the wall deadline.

use hirsel_core_ids::ContentHash;
use hirsel_core_layout::Target;
use hirsel_mod::{Backend, Module};
use std::io::{Read, Seek, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

pub mod check_library;
pub mod grant;
mod host;
mod publication;
pub mod read_source;
mod worker;
pub use publication::{PUBLICATION_WORKER, PublishRequest};

pub use hirsel_core_ids::module_build::ExportSelection;

pub use check_library::{
    AuthorityCard, AuthorityVerdict, CarriedAuthority, CheckLibraryCaps, CheckLibraryRequest,
    CheckedBinding, CheckedHeader, CheckedLibrary, HistoryRow, InterfaceItem, InterfaceModule,
    InterfaceV1, LibraryEntry, ReachedAuthority, canonical_json, parse_digest,
};

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod tests;

/// The exit status of a worker whose memory limit refused an allocation
/// (`hirsel_guard::EXIT_STATUS`).
pub(crate) const MEMORY_STATUS: i32 = 71;
/// The most of a worker's standard error a refusal carries.
const DIAGNOSTICS: usize = 64 << 10;

/// What one worker may use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Caps {
    pub cpu_seconds: u64,
    pub memory_bytes: u64,
    pub wall_ms: u64,
    pub input_bytes: u64,
    pub output_bytes: u64,
}

impl Caps {
    /// The caps of `hirsel host`.
    pub const HOST: Self = Self {
        cpu_seconds: 10,
        memory_bytes: 512 << 20,
        wall_ms: 20_000,
        input_bytes: 16 << 20,
        output_bytes: 64 << 20,
    };
}

/// One package's source files, by path relative to the package, and what to build.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub files: &'a [(&'a str, &'a [u8])],
    pub target: Target,
    pub backend: Backend,
    pub policy: u64,
}

/// A module a worker built.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Built {
    pub bytes: Vec<u8>,
    pub digest: ContentHash,
    pub key: ContentHash,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Limit {
    Input,
    Cpu,
    Memory,
    Wall,
    Output,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// The source does not check; the worker's diagnostics.
    Rejected(String),
    /// The release cannot be a module.
    Unsupported(String),
    Limit(Limit),
    /// The service's queue is full.
    Busy,
    /// The worker completed with an explicit tool refusal.
    ToolRefusal(String),
    /// The host could not run the worker, collect its reply, or complete the request.
    Unavailable(String),
    /// A started worker ended or replied outside its protocol.
    Internal(String),
}

#[derive(Default)]
struct Seats {
    running: usize,
    waiting: usize,
}

pub struct Service {
    pub(crate) worker: PathBuf,
    pub(crate) scratch: PathBuf,
    caps: Caps,
    workers: usize,
    queue: usize,
    seats: Mutex<Seats>,
    freed: Condvar,
    pub(crate) jobs: AtomicU64,
}

/// A running worker's seat, given back when it drops.
pub(crate) struct Seat<'a>(&'a Service);

impl Drop for Seat<'_> {
    fn drop(&mut self) {
        self.0.seats.lock().unwrap().running -= 1;
        self.0.freed.notify_one();
    }
}

/// A job's directory, removed when it drops.
pub(crate) struct Job(pub(crate) PathBuf);

impl Drop for Job {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn unavailable(error: impl std::fmt::Display) -> Refusal {
    Refusal::Unavailable(error.to_string())
}

fn module_reply_io(error: std::io::Error) -> Refusal {
    if error.kind() == std::io::ErrorKind::NotFound {
        Refusal::Internal("missing module worker reply".into())
    } else {
        unavailable(error)
    }
}

/// Write one checked instance selection to a PACK-3 worker request.
pub fn write_export_selection(
    mut out: impl Write,
    selection: &ExportSelection,
) -> std::io::Result<()> {
    serde_json::to_writer(&mut out, selection)?;
    out.write_all(b"\n")
}

impl Service {
    /// A service that runs the `hirsel` tool at `worker`, at most `workers` at once with
    /// at most `queue` more waiting, and keeps its files under `scratch`.
    pub fn new(
        worker: PathBuf,
        scratch: PathBuf,
        caps: Caps,
        workers: usize,
        queue: usize,
    ) -> Self {
        Self {
            worker,
            scratch,
            caps,
            workers,
            queue,
            seats: Mutex::default(),
            freed: Condvar::new(),
            jobs: AtomicU64::new(0),
        }
    }

    pub(crate) fn seat(&self) -> Result<Seat<'_>, Refusal> {
        let mut seats = self.seats.lock().unwrap();
        if seats.running >= self.workers {
            if seats.waiting >= self.queue {
                return Err(Refusal::Busy);
            }
            seats.waiting += 1;
            seats = self
                .freed
                .wait_while(seats, |seats| seats.running >= self.workers)
                .unwrap();
            seats.waiting -= 1;
        }
        seats.running += 1;
        Ok(Seat(self))
    }

    /// Run one isolated, target-independent registry library check (`registry.md` §2)
    /// using the normative [`CheckLibraryCaps::REGISTRY`] caps.
    pub fn check_library(
        &self,
        request: &CheckLibraryRequest<'_>,
    ) -> Result<CheckedLibrary, Refusal> {
        self.check_library_with_caps(request, CheckLibraryCaps::REGISTRY)
    }

    /// Run one isolated, target-independent registry library check with explicit caps.
    pub fn check_library_with_caps(
        &self,
        request: &CheckLibraryRequest<'_>,
        caps: CheckLibraryCaps,
    ) -> Result<CheckedLibrary, Refusal> {
        check_library::run(self, request, caps)
    }

    pub fn compile(&self, request: &Request<'_>) -> Result<Built, Refusal> {
        self.compile_exports(request, &[])
    }

    /// Compile the selected closed functions into a single module in the capped
    /// worker. An empty selection emits the program root.
    pub fn compile_exports(
        &self,
        request: &Request<'_>,
        exports: &[ExportSelection],
    ) -> Result<Built, Refusal> {
        let source_bytes = request.files.iter().fold(0u64, |sum, (name, bytes)| {
            sum.saturating_add(name.len() as u64)
                .saturating_add(bytes.len() as u64)
        });
        let mut selected = Vec::new();
        for export in exports {
            write_export_selection(&mut selected, export).map_err(unavailable)?;
            if source_bytes.saturating_add(selected.len() as u64) > self.caps.input_bytes {
                return Err(Refusal::Limit(Limit::Input));
            }
        }
        if source_bytes > self.caps.input_bytes {
            return Err(Refusal::Limit(Limit::Input));
        }
        for (name, _) in request.files {
            let inside = Path::new(name)
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            if name.is_empty() || !inside {
                return Err(Refusal::Rejected(format!(
                    "source path {name:?} leaves its package"
                )));
            }
        }
        if request.policy & !hirsel_mod::RECORDING != 0 {
            return Err(Refusal::Unsupported(format!(
                "policy bits {:#x}",
                request.policy
            )));
        }
        let _seat = self.seat()?;
        let job = Job(self.scratch.join(format!(
            "job-{}-{}",
            std::process::id(),
            self.jobs.fetch_add(1, Ordering::Relaxed)
        )));
        let (source, runtime, output) = (job.0.join("src"), job.0.join("run"), job.0.join("out"));
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&runtime)?;
            std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;
            for (name, bytes) in request.files {
                let path = source.join(name);
                std::fs::create_dir_all(path.parent().unwrap())?;
                std::fs::write(path, bytes)?;
            }
            Ok(())
        };
        write().map_err(unavailable)?;

        let result = job.0.join("module-result");
        let exports = if exports.is_empty() {
            Stdio::null()
        } else {
            let mut file = tempfile::tempfile_in(&job.0).map_err(unavailable)?;
            file.write_all(&selected).map_err(unavailable)?;
            file.rewind().map_err(unavailable)?;
            file.into()
        };
        let mut command = Command::new(&self.worker);
        command
            .arg(hirsel_core_ids::module_build::WORKER)
            .arg(&source);
        if request.policy & hirsel_mod::RECORDING != 0 {
            command.args(["--set", "build.recording=true"]);
        }
        command
            .args(["--target", request.target.triple(), "--backend"])
            .arg(match request.backend {
                Backend::Cranelift => "cranelift",
                Backend::Llvm => "llvm",
            })
            .args(["--emit", "module", "-o"])
            .arg(&output)
            .env_clear()
            .env("HIRSEL_MEMORY_LIMIT", self.caps.memory_bytes.to_string())
            // Compiled units are content-addressed, so every job shares them.
            .env("XDG_CACHE_HOME", self.scratch.join("cache"))
            .env("XDG_DATA_HOME", self.scratch.join("data"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("HOME", &job.0)
            .current_dir(&job.0)
            .stdin(exports)
            .stdout(std::fs::File::create(&result).map_err(unavailable)?)
            .stderr(Stdio::piped())
            .process_group(0);
        let (cpu, file) = (
            self.caps.cpu_seconds,
            self.caps.output_bytes.saturating_add(1),
        );
        // SAFETY: the closure makes async-signal-safe system calls only.
        unsafe { command.pre_exec(move || host::confine(cpu, file)) };
        let deadline = Instant::now() + Duration::from_millis(self.caps.wall_ms);
        let mut child = command.spawn().map_err(unavailable)?;
        let mut stderr = child.stderr.take().unwrap();
        let (sender, said) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut kept = Vec::new();
            let mut chunk = [0; 4096];
            // Read to the end so the worker never blocks on a full pipe.
            while let Ok(read @ 1..) = stderr.read(&mut chunk) {
                let room = DIAGNOSTICS - kept.len();
                kept.extend_from_slice(&chunk[..read.min(room)]);
            }
            let _ = sender.send(kept);
        });
        // The worker's standard error closes when it and everything it started ends.
        let said = said.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        let mut status = None;
        while said.is_ok() && status.is_none() && Instant::now() < deadline {
            status = child.try_wait().map_err(unavailable)?;
            if status.is_none() {
                std::thread::sleep(Duration::from_micros(100));
            }
        }
        let Some(status) = status else {
            // The worker leads its own process group and is not yet reaped, so the
            // group is still its own.
            // SAFETY: kill takes two integers.
            unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
            let _ = child.wait();
            let _ = reader.join();
            return Err(Refusal::Limit(Limit::Wall));
        };
        let _ = reader.join();
        let said = String::from_utf8_lossy(&said.unwrap_or_default()).into_owned();

        let written = std::fs::metadata(&output).map_or(0, |file| file.len());
        if written > self.caps.output_bytes {
            return Err(Refusal::Limit(Limit::Output));
        }
        match (status.code(), status.signal()) {
            (Some(MEMORY_STATUS), _) => return Err(Refusal::Limit(Limit::Memory)),
            (_, Some(libc::SIGXCPU)) => return Err(Refusal::Limit(Limit::Cpu)),
            (_, Some(libc::SIGXFSZ)) => return Err(Refusal::Limit(Limit::Output)),
            (Some(0..=2), _) => {}
            _ => {
                return Err(Refusal::Internal(format!("the worker ended with {status}")));
            }
        }
        use hirsel_core_ids::module_build::ModuleBuild;
        let reply = std::fs::File::open(&result).map_err(module_reply_io)?;
        if reply.metadata().map_err(unavailable)?.len() > DIAGNOSTICS as u64 {
            return Err(Refusal::Internal("oversized module worker reply".into()));
        }
        match (status.success(), serde_json::from_reader(reply)) {
            (true, Ok(ModuleBuild::Built)) => {}
            (false, Ok(ModuleBuild::ToolRefusal)) => return Err(Refusal::ToolRefusal(said)),
            (false, Ok(ModuleBuild::Rejected)) => return Err(Refusal::Rejected(said)),
            (false, Ok(ModuleBuild::Unsupported(reason))) => {
                return Err(Refusal::Unsupported(reason));
            }
            _ => {
                return Err(Refusal::Internal(if said.is_empty() {
                    format!("worker ended with {status} without a completed module")
                } else {
                    said
                }));
            }
        }
        let bytes = std::fs::read(&output).map_err(module_reply_io)?;
        let header = Module::parse(&bytes)
            .map_err(|error| Refusal::Internal(format!("the worker's module: {error:?}")))?
            .header;
        if (header.target, header.backend, header.policy, header.abi)
            != (
                request.target,
                request.backend,
                request.policy,
                hirsel_mod::abi(),
            )
        {
            return Err(Refusal::Internal(
                "the worker's module is for another request".into(),
            ));
        }
        Ok(Built {
            digest: hirsel_mod::digest(&bytes),
            key: header.key(),
            bytes,
        })
    }
}
