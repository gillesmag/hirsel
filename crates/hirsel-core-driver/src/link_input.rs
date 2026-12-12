//! The objects a link hands the linker, as one archive of their checked
//! bytes: a sealed memory file the linker reads whole through one descriptor
//! of this process, however many objects the link has. A link that patches
//! its last executable (`incremental_link`) reads the members it changes
//! and never makes the archive.
#[cfg(any(test, feature = "native-test-fixtures"))]
use crate::native::AFTER_CHECK;
use crate::native::{NativeStop, ObjectProduct};
use hirsel_core_ir::Identity;
use hirsel_core_layout::ObjectFormat;
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::PathBuf;

/// One object a link reads: checked bytes in memory, or read in place from
/// the store or a mapped file, so a large one (an image unit) is never also
/// a heap copy counted against the data limit.
pub(crate) type Member = crate::store::Entry;

/// `member`'s bytes, owned, for a reader that keeps them (`module_link`, the
/// resident incremental link): a member read in place is copied.
pub(crate) fn shared(member: &Member) -> std::sync::Arc<[u8]> {
    match member {
        Member::Pending(bytes) => bytes.clone(),
        Member::Packed(bytes) => std::sync::Arc::from(bytes.as_ref()),
    }
}

/// A link's objects, in link order, as the members of an archive without a
/// symbol table, in a sealed memory file: a GNU archive for ELF, and for
/// Mach-O a BSD one whose `#1/N` names place each member's bytes on an
/// 8-byte boundary, as ld64 reads them. The linker reads it under
/// `--whole-archive` or `-force_load` (`native_link::direct_link`), which loads every member
/// in order as if each were named alone, so the executable is the one a link
/// of the separate objects makes. Only checked bytes are written into it, and
/// once sealed nothing changes them.
pub(crate) struct Bundle {
    file: hirsel_host_tools::SealedFile,
    /// Each member's bytes: offset and length.
    members: Vec<(u64, usize)>,
}

const MAGIC: &[u8; 8] = b"!<arch>\n";

impl Bundle {
    /// The path through which another process reads the bundle.
    pub(crate) fn path(&self) -> io::Result<PathBuf> {
        self.file.path()
    }
    /// The bundle of `members`, in order.
    pub(crate) fn of(members: &[Member], format: ObjectFormat) -> io::Result<Self> {
        let mut bundle = BundleWriter::new(format)?;
        for member in members {
            bundle.push(member)?;
        }
        bundle.finish()
    }
    /// Stream `members` into a bundle while dropping each member as it is
    /// written so the heap copies and sealed bundle never both peak together.
    pub(crate) fn from_vec(mut members: Vec<Member>, format: ObjectFormat) -> io::Result<Self> {
        let mut bundle = BundleWriter::new(format)?;
        for (index, member) in members.drain(..).enumerate() {
            bundle.push(&member)?;
            drop(member);
            if (index + 1).is_multiple_of(256) {
                crate::working_sets::release_unused_pages();
            }
        }
        drop(members);
        bundle.finish()
    }

    pub(crate) fn release_points(
        members: impl IntoIterator<Item = Member>,
        entry: &[u8],
        sources: &hirsel_core_ir::source::SourceMap,
        target: hirsel_core_layout::Target,
    ) -> Result<Self, NativeStop> {
        let mut points = crate::native_entry::release_points::Points::from_entry(entry)
            .map_err(NativeStop::Link)?;
        let mut bundle = BundleWriter::new(ObjectFormat::Elf)?;
        let mut edited = Vec::new();
        for (index, member) in members.into_iter().enumerate() {
            edited.clear();
            if let Some(header) = points
                .mark(&member, &mut edited)
                .map_err(NativeStop::Link)?
            {
                let header = object::pod::bytes_of(&header);
                bundle.push_parts(&[header, &member[header.len()..], &edited])?;
            } else {
                bundle.push(&member)?;
            }
            drop(member);
            if (index + 1).is_multiple_of(256) {
                crate::working_sets::release_unused_pages();
            }
        }
        drop(edited);
        let architecture = match target.arch() {
            hirsel_core_layout::Arch::X86_64 => object::Architecture::X86_64,
            hirsel_core_layout::Arch::Aarch64 => object::Architecture::Aarch64,
        };
        bundle.push(
            &points
                .emit(sources, architecture)
                .map_err(NativeStop::Link)?,
        )?;
        Ok(bundle.finish()?)
    }
    /// Member `n`'s bytes.
    pub(crate) fn member(&self, n: usize) -> io::Result<Vec<u8>> {
        let (at, len) = self.members[n];
        let mut bytes = vec![0; len];
        self.file.file().read_exact_at(&mut bytes, at)?;
        Ok(bytes)
    }
}

/// A link's members, bundled for the linker on first use: a link that
/// patches its last executable reads them and never makes the bundle. The
/// bundle is the link's second input, after the entry object.
pub(crate) struct Members {
    members: Vec<Member>,
    format: ObjectFormat,
    bundle: std::cell::OnceCell<Bundle>,
}

impl Members {
    pub(crate) fn new(members: Vec<Member>, format: ObjectFormat) -> Self {
        Self {
            members,
            format,
            bundle: std::cell::OnceCell::new(),
        }
    }
    pub(crate) fn bundle(&self) -> io::Result<&Bundle> {
        if self.bundle.get().is_none() {
            let _ = self.bundle.set(Bundle::of(&self.members, self.format)?);
        }
        Ok(self.bundle.get().expect("set above"))
    }
    pub(crate) fn into_bundle(mut self) -> io::Result<Bundle> {
        match self.bundle.take() {
            Some(bundle) => Ok(bundle),
            None => Bundle::from_vec(self.members, self.format),
        }
    }
    pub(crate) fn into_vec(self) -> Vec<Member> {
        self.members
    }
}

impl std::ops::Deref for Members {
    type Target = [Member];
    fn deref(&self) -> &Self::Target {
        &self.members
    }
}

/// A [`Bundle`] being written.
pub(crate) struct BundleWriter {
    sealed: hirsel_host_tools::SealedFile,
    /// A buffered writer on a second descriptor of `sealed`.
    file: io::BufWriter<File>,
    at: u64,
    members: Vec<(u64, usize)>,
    format: ObjectFormat,
}

impl BundleWriter {
    pub(crate) fn new(format: ObjectFormat) -> io::Result<Self> {
        let sealed = hirsel_host_tools::SealedFile::new(c"hirsel-link")?;
        let mut file = io::BufWriter::with_capacity(1 << 20, sealed.file().try_clone()?);
        file.write_all(MAGIC)?;
        Ok(Self {
            sealed,
            file,
            at: MAGIC.len() as u64,
            members: Vec::new(),
            format,
        })
    }
    /// Append checked `bytes` as the next member.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.push_parts(&[bytes])
    }

    fn push_parts(&mut self, parts: &[&[u8]]) -> io::Result<()> {
        let len = parts.iter().map(|bytes| bytes.len()).sum::<usize>();
        // The member's name is its index. `/` ends a GNU member name; a BSD
        // name of N bytes follows the header, NUL-padded to the alignment.
        let (name, inline) = match self.format {
            ObjectFormat::Elf => (format!("{}/", self.members.len()), Vec::new()),
            ObjectFormat::MachO => {
                let mut inline = format!("{}.o", self.members.len()).into_bytes();
                inline.resize(
                    (self.at as usize + 60 + inline.len()).next_multiple_of(8)
                        - self.at as usize
                        - 60,
                    0,
                );
                (format!("#1/{}", inline.len()), inline)
            }
        };
        let header = format!(
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            name,
            0,
            0,
            0,
            644,
            inline.len() + len
        );
        debug_assert_eq!(header.len(), 60);
        self.file.write_all(header.as_bytes())?;
        self.file.write_all(&inline)?;
        self.at += 60 + inline.len() as u64;
        self.members.push((self.at, len));
        for bytes in parts {
            self.file.write_all(bytes)?;
        }
        self.at += len as u64;
        if (inline.len() + len) % 2 == 1 {
            self.file.write_all(b"\n")?;
            self.at += 1;
        }
        Ok(())
    }
    /// The bundle, sealed against every further write.
    pub(crate) fn finish(mut self) -> io::Result<Bundle> {
        drop(
            self.file
                .into_inner()
                .map_err(io::IntoInnerError::into_error)?,
        );
        self.sealed.seal()?;
        Ok(Bundle {
            file: self.sealed,
            members: self.members,
        })
    }
}

/// The instances of `objects` whose stored bytes, stored debug rows, or stored
/// cleanup definitions fail their check, read without keeping them: a staged
/// link reads all three (the rows on every link that is not a slab script) only
/// once the instances can no longer be rebuilt. An object this build holds or
/// compiled is not read.
pub(crate) fn refused_objects(objects: &[ObjectProduct]) -> io::Result<Vec<Identity>> {
    let mut refused = Vec::new();
    let mut stores: Vec<&crate::Store> = Vec::new();
    let mut checked_defs: rustc_hash::FxHashMap<(usize, hirsel_core_ids::ContentHash, u64), bool> =
        rustc_hash::FxHashMap::default();
    for object in objects {
        if object.compiled || object.bytes.is_some() || object.range.is_some() {
            continue;
        }
        let rows_check = match (&object.debug, &object.debug_record) {
            (None, Some((store, rows))) => {
                crate::native_object::load_debug_shared(store, *rows)?.is_some()
            }
            _ => true,
        };
        if !rows_check || object.link_bytes()?.is_none() {
            refused.push(object.instance.clone());
            continue;
        }
        if object.definitions.is_empty() {
            continue;
        }
        let Some(store) = &object.store else {
            refused.push(object.instance.clone());
            continue;
        };
        let store_slot = match stores.iter().position(|s| s.same_entries(store)) {
            Some(slot) => slot,
            None => {
                stores.push(store);
                stores.len() - 1
            }
        };
        let mut defs_ok = true;
        for &(_, bare) in &object.definitions {
            let key = (store_slot, bare.address, bare.check);
            let present = if let Some(&present) = checked_defs.get(&key) {
                present
            } else {
                let present = if crate::working_sets::get_link_blob(bare).is_some() {
                    true
                } else if let Some(entry) = store.get_blob(bare)? {
                    let _ = crate::working_sets::insert_link_blob(bare, entry);
                    true
                } else {
                    false
                };
                checked_defs.insert(key, present);
                present
            };
            if !present {
                defs_ok = false;
                break;
            }
        }
        if !defs_ok {
            refused.push(object.instance.clone());
        }
    }
    Ok(refused)
}

/// Each object's checked bytes, in order: the bytes an object this request
/// read or emitted holds, or a stored object's, read in place and checked
/// here. Every stored object is checked; the instances of each that fails
/// are returned.

pub(crate) fn object_members(
    objects: &[&ObjectProduct],
    counters: &mut crate::reach::ReachCounters,
) -> Result<Result<Vec<Member>, Vec<Identity>>, NativeStop> {
    let mut refused = Vec::new();
    let mut members = Vec::with_capacity(objects.len());
    for &object in objects {
        if !object.compiled && object.bytes.is_none() && object.range.is_none() {
            counters.objects_verified += 1;
        }
        match object.link_bytes()? {
            Some(bytes) => members.push(bytes.into_member()),
            None => refused.push(object.instance.clone()),
        }
    }
    if !refused.is_empty() {
        return Ok(Err(refused));
    }
    #[cfg(any(test, feature = "native-test-fixtures"))]
    AFTER_CHECK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(objects);
        }
    });
    Ok(Ok(members))
}
