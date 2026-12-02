//! The local Store owner interface. The Store helper inherits the owner's
//! pre-opened directory grant and uses the same Store engine as serving.
use crate::operator_cli::store_process;
use hirsel_core_driver::code_admission::{
    AdmissionError, AdmissionLimits, ObjectKind, send_candidate,
};
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::{CheckProduct, NativeOptions};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::release_recipe::{Export, Role};
use hirsel_pkg::publication_closure::Key;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

type Error = Box<dyn std::error::Error>;

#[derive(Clone, Debug)]
pub struct RetainedPublication {
    pub recipe: ContentHash,
    /// The Store's opaque reference encoding. This is a name, not a grant.
    pub hold: Vec<u8>,
}

pub struct OwnerPublications {
    pub(crate) compiler: hirsel_core_ids::CompilerIdentity,
    store: File,
    room: u64,
    tool: PathBuf,
    retain_tool: PathBuf,
}

impl OwnerPublications {
    /// The Store engine checks the writer lock and the owner's directory authority.
    pub fn open(
        compiler: hirsel_core_ids::CompilerIdentity,
        directory: &Path,
        room: u64,
    ) -> Result<Self, Error> {
        Ok(Self::open_with_tool(
            compiler,
            directory,
            room,
            crate::operator_cli::installed("store_tool")?,
            crate::operator_cli::installed("store_retain")?,
        )?)
    }

    pub(crate) fn open_with_tool(
        compiler: hirsel_core_ids::CompilerIdentity,
        directory: &Path,
        room: u64,
        tool: PathBuf,
        retain_tool: PathBuf,
    ) -> io::Result<Self> {
        let store = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(directory)?;
        Ok(Self {
            compiler,
            store,
            room,
            tool,
            retain_tool,
        })
    }

    /// Publish from the ordinary compiler's checked product. The owner authorizes the
    /// exact recipe and its declared Publish rows before the Store receives anything.
    pub fn publish(
        &self,
        checked: &CheckProduct,
        entry: &DefPath,
        options: &NativeOptions,
        limits: &AdmissionLimits,
        create_store: bool,
        authorized: impl FnOnce(ContentHash, &[&Export]) -> bool,
    ) -> Result<RetainedPublication, Error> {
        let scratch = tempfile::tempdir()?;
        let code = CodeStore::new(scratch.path().join("code"));
        let reached = checked.reachable_recipe(entry, options)?;
        let publication = checked.publish_release(entry, &reached, options, &code, 0)?;
        let root = publication.root();
        let declared = publication
            .recipe()
            .exports
            .iter()
            .filter(|export| export.role == Role::Publish)
            .collect::<Vec<_>>();
        if !authorized(root, &declared) {
            return Err("Publish authority denied".into());
        }
        let key = Key {
            kind: ObjectKind::Recipe.code(),
            digest: root.0,
        };
        let hold = self.retain(key, limits, create_store, |pipe| {
            send_candidate(pipe, &code, &publication, limits)
        })?;
        Ok(RetainedPublication { recipe: root, hold })
    }

    pub(crate) fn retain(
        &self,
        root: Key,
        limits: &AdmissionLimits,
        create_store: bool,
        send: impl FnOnce(std::process::ChildStdin) -> Result<(), AdmissionError> + Send,
    ) -> Result<Vec<u8>, Error> {
        let store = self.lock_store()?;
        let mut child = store_process::retain_command(&self.retain_tool, &store)?
            .args(hirsel_core_driver::store_retain::protocol::arguments(
                self.compiler,
                root,
                self.room,
                limits,
                create_store,
            ))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("could not start Store retain: {error}"))?;
        let pipe = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let mut hold = Vec::new();
        let mut diagnostic = Vec::new();
        let (sent, read, reported) = std::thread::scope(|scope| {
            let sender = std::thread::Builder::new().spawn_scoped(scope, move || {
                block_sigpipe_for_sender()?;
                send(pipe)
            });
            // Drain diagnostics while sending. The helper writes at most one
            // 24-byte acknowledgement, which fits in stdout's pipe.
            let reported = stderr.read_to_end(&mut diagnostic);
            drop(stderr);
            let read = stdout.take(25).read_to_end(&mut hold);
            let sent = match sender {
                Ok(sender) => sender.join().expect("Store retain sender"),
                Err(error) => Err(AdmissionError::Io(error)),
            };
            (sent, read, reported)
        });
        let status = child.wait();
        if let Err(error) = &sent
            && !matches!(error, AdmissionError::Disconnected)
        {
            return Err(format!("could not send Store retain: {error}").into());
        }
        let lost = |error| format!("Store retain acknowledgement lost: {error}");
        let status = status.map_err(lost)?;
        read.map_err(lost)?;
        reported.map_err(lost)?;
        let detail = String::from_utf8_lossy(&diagnostic);
        match status.code() {
            Some(0) if sent.is_ok() && hold.len() == 24 => Ok(hold),
            Some(1 | 65 | 75 | 103) if hold.is_empty() => {
                Err(format!("Store retain refused ({status}): {}", detail.trim()).into())
            }
            _ if sent.is_err() => Err("could not send Store retain: receiver disconnected".into()),
            _ => Err(format!(
                "Store retain acknowledgement lost ({status}): {}",
                detail.trim()
            )
            .into()),
        }
    }

    /// Acquire the full CAC-1 bundle before releasing the Store writer lock.
    pub fn resolve(
        &self,
        held: &RetainedPublication,
        limits: &AdmissionLimits,
    ) -> Result<Vec<u8>, Error> {
        let max = hirsel_core_driver::code_admission::publication_bundle_limit(limits)?;
        self.export_hold(&held.hold, max)
    }

    pub fn release(&self, held: &RetainedPublication) -> Result<(), Error> {
        self.release_hold(&held.hold)
    }

    pub(super) fn export_hold(&self, hold: &[u8], max: usize) -> Result<Vec<u8>, Error> {
        let scratch = tempfile::tempdir()?;
        std::fs::write(scratch.path().join("input"), hold)?;
        self.operation(
            "publication-export",
            scratch.path(),
            hold.len() as u64,
            max as u64,
        )
    }

    pub(super) fn release_hold(&self, hold: &[u8]) -> Result<(), Error> {
        let scratch = tempfile::tempdir()?;
        std::fs::write(scratch.path().join("input"), hold)?;
        self.operation("publication-release", scratch.path(), hold.len() as u64, 0)?;
        Ok(())
    }

    fn lock_store(&self) -> io::Result<File> {
        use rustix::fs::{Mode, OFlags, openat};
        // Each operation has its own open file description for the directory lock.
        // The Store helper also takes the normal Store writer lock.
        let store = File::from(openat(
            &self.store,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        store.lock()?;
        Ok(store)
    }

    fn operation(
        &self,
        verb: &str,
        scratch: &Path,
        input_bytes: u64,
        output_limit: u64,
    ) -> Result<Vec<u8>, Error> {
        let store = self.lock_store()?;
        let scratch = File::open(scratch)?;
        let mut child = store_process::command_for(&self.tool, &store, &scratch)?
            .args([verb, &self.room.to_string(), &input_bytes.to_string()])
            .stdout(Stdio::piped())
            .spawn()?;
        let mut bytes = Vec::new();
        let read = child
            .stdout
            .take()
            .expect("piped stdout")
            .take(output_limit.saturating_add(1))
            .read_to_end(&mut bytes);
        let status = child.wait()?;
        read?;
        if bytes.len() as u64 > output_limit {
            return Err("Store publication reply exceeds its limit".into());
        }
        if status.code() == Some(66) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "RevisionUnknown").into());
        }
        if !status.success() {
            return Err(format!("Store {verb} ended with {status}").into());
        }
        Ok(bytes)
    }
}

// This thread exits after sending. Its pipe's pending SIGPIPE ends with it,
// and the process keeps the caller's original disposition and signal mask.
fn block_sigpipe_for_sender() -> io::Result<()> {
    // SAFETY: the set is initialized before use and pthread_sigmask affects
    // only this dedicated sender thread.
    let error = unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGPIPE);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut())
    };
    if error == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(error))
    }
}
