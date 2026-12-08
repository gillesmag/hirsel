//! `hirsel dev checkpoint NAME` and `hirsel dev restore NAME`. The supervisor stops the
//! active Place, so its Store closes at a clean cut, copies the Store's files, and opens
//! the same release again. Checkpoints live in `.hirsel-dev/checkpoints/NAME`.
use super::{CONTROL_POLL, Supervisor, stopped};
use hirsel_cli_output::{Envelope, Failure};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

/// How a copy shared its bytes. A hardlink is never used: the Store appends to and
/// rewrites its files in place, so a linked checkpoint would change with the live Store.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Copied {
    Reflink,
    Bytes,
}

impl Supervisor<'_> {
    /// Answers the checkpoint or restore request the control socket holds, if any.
    pub(super) fn run_job(&mut self) {
        let Some((job, reply)) = self.control.take_job() else {
            return;
        };
        let started = Instant::now();
        let value = match self.job(&job) {
            Ok(copied) => {
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                let verb = if job.restore {
                    "restored"
                } else {
                    "checkpoint"
                };
                eprintln!("hirsel dev: {verb} {} in {ms:.1} ms", job.name);
                json!({
                    "name": job.name,
                    "copied": match copied {
                        Copied::Reflink => "reflink",
                        Copied::Bytes => "bytes",
                    },
                    "ms": ms,
                })
            }
            Err((code, detail)) => json!({"refused": code, "detail": detail}),
        };
        // The client may have stopped waiting; its reply is then dropped.
        let _ = reply.send(value);
    }

    fn job(&mut self, job: &Job) -> Result<Copied, (&'static str, String)> {
        let checkpoints = self.directory.root.join("checkpoints");
        let saved = checkpoints.join(&job.name);
        if job.restore && !saved.is_dir() {
            return Err((
                "UnknownCheckpoint",
                format!("no checkpoint named {}", job.name),
            ));
        }
        if self.locator.pending.is_some() {
            return Err(("Pending", "a Store migration is pending".into()));
        }
        let Some(active) = &self.active else {
            return Err(("NotServing", "no Place is serving".into()));
        };
        let (store, version) = active.store();
        if version.is_none_or(|version| version == 0) {
            return Err((
                "NoStore",
                "the serving Place has no persistent Store".into(),
            ));
        }
        let image = self.active.as_ref().expect("serving Place").image.reference;
        self.stop_place().map_err(failed)?;
        // Stop the bucket, controller and Catalog before copying their durable state.
        drop(self.packed.take());
        let image = self.retained(image).map_err(failed)?;
        let fleet = self.directory.store.join("fleet");
        let copied = if job.restore {
            restore(&saved, &fleet)
        } else {
            save(&fleet, &checkpoints, &job.name)
        };
        // A restored Store is a copy of this or an earlier Store, at an earlier version.
        let expected = if job.restore { None } else { store };
        let reopened = self.try_reopen(image, expected, None).map_err(failed)?;
        let copied = copied.map_err(failed)?;
        reopened.map_err(|problem| ("Failed", format!("the Place did not reopen: {problem}")))?;
        Ok(copied)
    }
}

fn failed(error: impl std::fmt::Display) -> (&'static str, String) {
    ("Failed", error.to_string())
}

/// Copies `store` into `checkpoints/NAME`, replacing an earlier checkpoint of that name
/// only once the copy is whole.
fn save(store: &Path, checkpoints: &Path, name: &str) -> io::Result<Copied> {
    crate::launcher::private_dir(checkpoints.to_path_buf())?;
    let partial = checkpoints.join(format!(".{name}.partial"));
    remove(&partial)?;
    fs::create_dir(&partial)?;
    let copied = copy_tree(store, &partial)?;
    publish(&partial, &checkpoints.join(name))?;
    Ok(copied)
}

/// The saved Catalog and bucket state become visible together.
fn restore(saved: &Path, fleet: &Path) -> io::Result<Copied> {
    let parent = fleet.parent().expect("the Fleet state has a parent");
    let staging = tempfile::Builder::new()
        .prefix(".restore-")
        .tempdir_in(parent)?;
    let partial = staging.path().join("fleet");
    crate::launcher::private_dir(partial.clone())?;
    let copied = copy_tree(saved, &partial)?;
    publish(&partial, fleet)?;
    Ok(copied)
}

fn publish(partial: &Path, target: &Path) -> io::Result<()> {
    match hirsel_durable_publish::durable_publish(partial, target) {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists
            ) =>
        {
            #[expect(
                clippy::disallowed_methods,
                reason = "durable exchange by hand: the refused durable_publish synced the copy; both parents are synced below"
            )]
            rustix::fs::renameat_with(
                rustix::fs::CWD,
                partial,
                rustix::fs::CWD,
                target,
                rustix::fs::RenameFlags::EXCHANGE,
            )?;
            hirsel_durable_publish::sync_dir(target.parent().expect("the target has a parent"))?;
            hirsel_durable_publish::sync_dir(partial.parent().expect("the copy has a parent"))?;
            remove(partial)
        }
        Err(error) => Err(error),
    }
}

fn remove(path: &Path) -> io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Copies a stopped local Fleet. Its socket nodes have no durable state.
fn copy_tree(from: &Path, to: &Path) -> io::Result<Copied> {
    let mut copied = Copied::Reflink;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        let meta = fs::symlink_metadata(&source)?;
        let kind = if meta.is_dir() {
            crate::launcher::private_dir(target.clone())?;
            copy_tree(&source, &target)?
        } else if meta.file_type().is_socket() {
            continue;
        } else if meta.is_file() {
            copy_file(&source, &target, meta.mode())?
        } else {
            return Err(io::Error::other(format!(
                "{} is neither a file nor a directory",
                source.display()
            )));
        };
        if kind == Copied::Bytes {
            copied = Copied::Bytes;
        }
    }
    Ok(copied)
}

/// A reflink where the file system shares extents, else a byte copy.
fn copy_file(from: &Path, to: &Path, mode: u32) -> io::Result<Copied> {
    let mut source = File::open(from)?;
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode & 0o777)
        .open(to)?;
    if hirsel_host_tools::reflink(&target, &source) {
        return Ok(Copied::Reflink);
    }
    io::copy(&mut source, &mut target)?;
    Ok(Copied::Bytes)
}

/// A checkpoint or restore the control socket hands to the supervisor's loop.
pub(super) struct Job {
    pub name: String,
    pub restore: bool,
}

/// The one job the control socket holds, with the channel its reply goes back on, and
/// whether the supervisor's loop has ended and will take no more.
#[derive(Clone, Default)]
pub(super) struct Jobs {
    slot: Arc<Mutex<Option<(Job, mpsc::Sender<Value>)>>>,
    closed: Arc<AtomicBool>,
}

impl Jobs {
    pub(super) fn take(&self) -> Option<(Job, mpsc::Sender<Value>)> {
        self.slot.lock().unwrap().take()
    }

    /// Ends the loop's side: a held or later request is refused rather than waiting.
    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    fn ended(&self) -> bool {
        stopped() || self.closed.load(Ordering::Relaxed)
    }
}

fn refused(code: &str, detail: &str) -> Value {
    json!({"refused": code, "detail": detail})
}

/// A name is a single path component that never collides with a `.NAME.partial` copy.
fn valid(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Answers `checkpoint NAME` or `restore NAME` once the supervisor's loop ran it.
pub(super) fn request(jobs: &Jobs, restore: bool, name: &[u8]) -> Value {
    let Some(name) = std::str::from_utf8(name).ok().filter(|name| valid(name)) else {
        return refused(
            "InvalidName",
            "a checkpoint name is 1 to 64 of A-Z a-z 0-9 . _ -, starting with a letter or digit",
        );
    };
    if jobs.ended() {
        return refused("Stopping", "the dev session is stopping");
    }
    let (reply, answer) = mpsc::channel();
    {
        let mut slot = jobs.slot.lock().unwrap();
        if slot.is_some() {
            return refused("Busy", "another checkpoint or restore is running");
        }
        let job = Job {
            name: name.to_owned(),
            restore,
        };
        *slot = Some((job, reply));
    }
    loop {
        match answer.recv_timeout(CONTROL_POLL) {
            Ok(value) => return value,
            // A job the loop has not taken yet will never run once it stops.
            Err(mpsc::RecvTimeoutError::Timeout) if jobs.ended() => {
                if jobs.take().is_some() {
                    return refused("Stopping", "the dev session is stopping");
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return refused("Failed", "the dev session dropped the request");
            }
        }
    }
}

/// `hirsel dev checkpoint NAME` and `hirsel dev restore NAME`, against a live session.
pub(super) fn client(
    socket: &Path,
    restore: bool,
    name: Option<&str>,
    env: &mut Envelope,
) -> Result<(), Failure> {
    use hirsel_cli_output::{Effect, RefusalCode};
    let name = name.ok_or_else(|| Failure::input("name", "a checkpoint NAME is required"))?;
    let verb = if restore { "restore" } else { "checkpoint" };
    // A copy of a large Store outlasts the socket's usual wait.
    let reply = super::control::query_waiting(socket, format!("{verb} {name}").as_bytes(), None)?
        .ok_or_else(|| Failure::blocked(RefusalCode::Unavailable, "no live dev session"))?;
    if let Some(code) = reply["refused"].as_str() {
        let detail = reply["detail"].as_str().unwrap_or_default();
        return Err(match code {
            "UnknownCheckpoint" => Failure::negative(RefusalCode::UnknownCheckpoint, detail),
            "InvalidName" => Failure::negative(RefusalCode::InvalidName, detail),
            "Busy" => Failure::blocked(RefusalCode::Busy, detail),
            "Stopping" => Failure::blocked(RefusalCode::Stopping, detail),
            "Pending" => Failure::blocked(RefusalCode::Pending, detail),
            "NotServing" => Failure::blocked(RefusalCode::NotServing, detail),
            "NoStore" => Failure::negative(RefusalCode::NoStore, detail),
            _ => Failure::negative(RefusalCode::Failed, detail),
        });
    }
    env.set_result(reply);
    let kind = if restore { "Restored" } else { "Checkpointed" };
    env.set_outcome(kind, Effect::Committed);
    Ok(())
}
