//! The local Store owner interface. The Store helper inherits the owner's
//! pre-opened directory grant and uses the same Store engine as serving.
use crate::code_admission::{AdmissionLimits, NativeSemantics, ObjectKind, publication_entries};
use crate::code_store::CodeStore;
use crate::operator_cli::store_process;
use crate::{CheckProduct, ContentHash, DefPath, NativeOptions};
use hirsel_core_ir::release_recipe::{Export, Role};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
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
    store: File,
    room: u64,
    tool: PathBuf,
}

impl OwnerPublications {
    /// The Store engine checks the writer lock and the owner's directory authority.
    pub fn open(directory: &Path, room: u64) -> Result<Self, Error> {
        Ok(Self::open_with_tool(
            directory,
            room,
            crate::operator_cli::installed("store_tool")?,
        )?)
    }

    pub(crate) fn open_with_tool(directory: &Path, room: u64, tool: PathBuf) -> io::Result<Self> {
        let store = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(directory)?;
        Ok(Self { store, room, tool })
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
        drop((publication, reached));
        let entries = publication_entries(&code, root, limits, &NativeSemantics)?;
        let input = File::create(scratch.path().join("input"))?;
        let mut writer = io::BufWriter::new(input);
        write_key(&mut writer, ObjectKind::Recipe.code(), &root.0)?;
        write_count(&mut writer, entries.len())?;
        for (key, bytes) in entries {
            write_key(&mut writer, key.kind, &key.digest)?;
            write_count(&mut writer, bytes.len())?;
            writer.write_all(&bytes)?;
        }
        writer.flush()?;
        let bytes = writer.get_ref().metadata()?.len();
        drop(writer);
        let verb = if create_store {
            "publication-retain-create"
        } else {
            "publication-retain"
        };
        let hold = self.operation(verb, scratch.path(), bytes, 24)?;
        if hold.len() != 24 {
            return Err("Store publication acknowledgement has an invalid reference".into());
        }
        Ok(RetainedPublication { recipe: root, hold })
    }

    /// Acquire the full CAC-1 bundle before releasing the Store writer lock.
    pub fn resolve(
        &self,
        held: &RetainedPublication,
        limits: &AdmissionLimits,
    ) -> Result<Vec<u8>, Error> {
        let scratch = tempfile::tempdir()?;
        std::fs::write(scratch.path().join("input"), &held.hold)?;
        let max = crate::code_admission::publication_bundle_limit(limits)? as u64;
        self.operation(
            "publication-export",
            scratch.path(),
            held.hold.len() as u64,
            max,
        )
    }

    pub fn release(&self, held: &RetainedPublication) -> Result<(), Error> {
        let scratch = tempfile::tempdir()?;
        std::fs::write(scratch.path().join("input"), &held.hold)?;
        self.operation(
            "publication-release",
            scratch.path(),
            held.hold.len() as u64,
            0,
        )?;
        Ok(())
    }

    fn operation(
        &self,
        verb: &str,
        scratch: &Path,
        input_bytes: u64,
        output_limit: u64,
    ) -> Result<Vec<u8>, Error> {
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
        let scratch = File::open(scratch)?;
        let mut child = store_process::command_for(&self.tool, &store, &scratch)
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

fn write_count(writer: &mut impl Write, count: usize) -> io::Result<()> {
    let count = u32::try_from(count)
        .map_err(|_| io::Error::other("publication value exceeds codec count"))?;
    writer.write_all(&count.to_le_bytes())
}

fn write_key(writer: &mut impl Write, kind: u8, digest: &[u8; 32]) -> io::Result<()> {
    writer.write_all(&[kind])?;
    write_count(writer, digest.len())?;
    writer.write_all(digest)
}
