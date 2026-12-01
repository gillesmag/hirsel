//! A job-private file endpoint uses the HTTP cache's exact record and blob names.
//! Only the framed bundle crosses jobs. No filename is decoded from bundle input.
use super::{
    Builder, Config, Policy, Remote, Transport, blob_path, digest_copy, record_path, signed,
};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const MAGIC: &[u8; 8] = b"HBCACHE1";
type Error = Box<dyn std::error::Error>;

#[derive(Debug, Clone, Copy)]
pub enum Refusal {
    MissingBundle,
    MissingPrerequisite,
    TooLarge,
    Damaged,
    WrongBuilder,
}

impl Refusal {
    pub fn exit(self) -> i32 {
        match self {
            Self::MissingBundle => 66,
            Self::MissingPrerequisite => 78,
            Self::TooLarge => 75,
            Self::Damaged => 65,
            Self::WrongBuilder => 77,
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::MissingBundle => "cache bundle is missing",
            Self::MissingPrerequisite => "configure a file cache endpoint with a trusted builder for import or a signing key for export",
            Self::TooLarge => "cache bundle exceeds the transfer limit",
            Self::Damaged => "damaged or disallowed cache bundle",
            Self::WrongBuilder => "cache record names an untrusted builder",
        })
    }
}

impl std::error::Error for Refusal {}

pub(super) fn directory(url: &str) -> Option<&Path> {
    let path = Path::new(url.strip_prefix("file://")?);
    (path.is_absolute() && path.file_name().is_some()).then_some(path)
}

pub(super) fn open_file(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("cache entry must be a regular file"));
    }
    Ok(file)
}

pub(super) fn read_record(path: &Path, limit: u64) -> Result<Vec<u8>, Error> {
    let mut file = open_file(path)?;
    let len = file.metadata()?.len();
    if len > limit {
        return Err(Refusal::TooLarge.into());
    }
    Ok(read_exact_bytes(&mut file, len)?)
}

fn read_exact_bytes(input: &mut impl Read, len: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(len).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

pub(super) fn write_file(path: &Path, input: &mut impl Read, len: u64) -> io::Result<()> {
    let parent = path.parent().expect("cache entry directory");
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    if io::copy(&mut input.take(len), &mut tmp)? != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    tmp.persist(path)?;
    Ok(())
}

#[derive(serde::Serialize)]
pub struct Capabilities {
    pub format: &'static str,
    pub signed_record_version: u32,
    pub compiler: String,
    pub host: &'static str,
    location: Option<std::path::PathBuf>,
    pub trusted_builders: BTreeSet<String>,
    pub trusted_checkers: BTreeSet<String>,
    pub export_builder: Option<String>,
    record_kinds: [&'static str; 3],
    can_import: bool,
    can_export: bool,
    limits: Option<serde_json::Value>,
    packages: &'static str,
}

/// The location and capabilities available under the current user's trust policy.
pub fn info(compiler: CompilerIdentity, config: Option<Config>) -> Result<Capabilities, Error> {
    let location = config
        .as_ref()
        .and_then(|c| directory(&c.url))
        .map(Path::to_owned);
    let session = session(config.filter(|_| location.is_some()))?;
    let trusted_builders: BTreeSet<_> = session
        .iter()
        .flat_map(|r| &r.trusted)
        .map(|b| b.id.to_string())
        .collect();
    let trusted_checkers: BTreeSet<_> = session
        .iter()
        .flat_map(|r| &r.checkers)
        .map(|b| b.id.to_string())
        .collect();
    let export_builder = session
        .as_ref()
        .and_then(|r| r.signer.as_ref())
        .map(|s| s.builder.id.to_string());
    Ok(Capabilities {
        format: std::str::from_utf8(MAGIC).unwrap(),
        signed_record_version: crate::store::VERSION,
        compiler: compiler.0.to_string(),
        host: crate::host::HOST_TARGET.triple(),
        location,
        can_import: !trusted_builders.is_empty(),
        can_export: export_builder.is_some(),
        trusted_builders,
        trusted_checkers,
        export_builder,
        record_kinds: ["std", "object", "instance"],
        limits: session.as_ref().map(|r| {
            serde_json::json!({
                "record_bytes": r.policy.record_bytes,
                "blob_bytes": r.policy.blob_bytes,
                "work_bytes": r.policy.work_bytes,
            })
        }),
        packages: "vendor",
    })
}

fn session(config: Option<Config>) -> Result<Option<Remote>, Error> {
    Ok(match config {
        Some(c) => Remote::new(c, &Transport::online(), Default::default())?,
        None => None,
    })
}

fn endpoint(config: Option<Config>) -> Result<Remote, Error> {
    let config = config.ok_or(Refusal::MissingPrerequisite)?;
    directory(&config.url).ok_or(Refusal::MissingPrerequisite)?;
    session(Some(config))?.ok_or_else(|| Refusal::MissingPrerequisite.into())
}

fn admission(
    bytes: &[u8],
    trusted: &[Builder],
    policy: Policy,
) -> Result<(ContentHash, signed::Signed), Error> {
    let (kind, _, signer) = signed::header(bytes).ok_or(Refusal::Damaged)?;
    // A package image record does not travel in a bundle: it is admitted by
    // checker trust, which a bundle's builder list does not carry.
    if kind == signed::Kind::PackageImage {
        return Err(Refusal::Damaged.into());
    }
    if !trusted.iter().any(|b| b.id == signer) {
        return Err(Refusal::WrongBuilder.into());
    }
    let (_, key, record) = signed::admit(bytes, trusted).ok_or(Refusal::Damaged)?;
    if !policy.allows_blobs(record.blobs.iter().map(|&(_, len)| len)) {
        return Err(Refusal::TooLarge.into());
    }
    Ok((key, record))
}

fn copy_blob(
    input: &mut impl Read,
    output: &mut impl Write,
    len: u64,
    address: ContentHash,
) -> Result<(), Error> {
    if digest_copy(input, output, len).map_err(super::BlobIo::into_io)? != Some(address) {
        return Err(Refusal::Damaged.into());
    }
    Ok(())
}

fn charge(remaining: &mut u64, len: u64, refusal: Refusal) -> Result<(), Error> {
    *remaining = remaining.checked_sub(len).ok_or(refusal)?;
    Ok(())
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Export only records signed by the configured job signer and their named blobs.
pub fn export(config: Option<Config>, path: &Path, max_bytes: u64) -> Result<u64, Error> {
    let remote = endpoint(config)?;
    let builder = remote
        .signer
        .as_ref()
        .ok_or(Refusal::MissingPrerequisite)?
        .builder;
    let dir = directory(&remote.url).unwrap();
    let mut remaining = max_bytes;
    charge(&mut remaining, 16, Refusal::TooLarge)?; // Magic and terminating zero length.
    let mut out = tempfile::NamedTempFile::new_in(parent(path))?;
    out.write_all(MAGIC)?;
    let mut count = 0;
    for entry in fs::read_dir(dir.join("r").join(builder.id.to_string()))? {
        let entry = entry?;
        let bytes = read_record(&entry.path(), remaining.min(remote.policy.record_bytes))?;
        if signed::header(&bytes).is_some_and(|(kind, ..)| kind == signed::Kind::PackageImage) {
            continue;
        }
        let (key, record) = admission(&bytes, &[builder], remote.policy)?;
        if entry.file_name().to_str() != Some(&key.to_string()) {
            return Err(Refusal::Damaged.into());
        }
        let len = bytes.len() as u64;
        charge(&mut remaining, 8 + len, Refusal::TooLarge)?;
        out.write_all(&len.to_le_bytes())?;
        out.write_all(&bytes)?;
        for (address, len) in record.blobs {
            charge(&mut remaining, len, Refusal::TooLarge)?;
            let mut blob = open_file(&dir.join(blob_path(address)))?;
            if blob.metadata()?.len() != len {
                return Err(Refusal::Damaged.into());
            }
            copy_blob(&mut blob, &mut out, len, address)?;
        }
        count += 1;
    }
    if count == 0 {
        return Err("no compilation records signed by this builder".into());
    }
    out.write_all(&0u64.to_le_bytes())?;
    out.persist_noclobber(path)?;
    Ok(count)
}

/// Verify into private staging and publish the complete endpoint in one rename.
pub fn import(config: Option<Config>, path: &Path, max_bytes: u64) -> Result<u64, Error> {
    if config.as_ref().is_none_or(|c| c.trusted.is_empty()) {
        return Err(Refusal::MissingPrerequisite.into());
    }
    let remote = endpoint(config)?;
    let dir = directory(&remote.url).unwrap();
    if dir.try_exists()? {
        return Err("import requires a fresh cache endpoint".into());
    }
    let mut input = open_file(path).map_err(|e| -> Error {
        if e.kind() == io::ErrorKind::NotFound {
            Refusal::MissingBundle.into()
        } else {
            e.into()
        }
    })?;
    let len = input.metadata()?.len();
    if len > max_bytes {
        return Err(Refusal::TooLarge.into());
    }
    let mut remaining = len;
    let mut magic = [0; 8];
    charge(&mut remaining, 8, Refusal::Damaged)?;
    input.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(Refusal::Damaged.into());
    }
    let stage = tempfile::tempdir_in(parent(dir))?;
    let mut seen = BTreeSet::new();
    loop {
        let mut size = [0; 8];
        charge(&mut remaining, 8, Refusal::Damaged)?;
        input.read_exact(&mut size)?;
        let size = u64::from_le_bytes(size);
        if size == 0 {
            break;
        }
        charge(&mut remaining, size, Refusal::Damaged)?;
        if size > remote.policy.record_bytes {
            return Err(Refusal::TooLarge.into());
        }
        let bytes = read_exact_bytes(&mut input, size)?;
        let (key, record) = admission(&bytes, &remote.trusted, remote.policy)?;
        if !seen.insert((record.signer, key)) {
            return Err(Refusal::Damaged.into());
        }
        for (address, len) in record.blobs {
            charge(&mut remaining, len, Refusal::Damaged)?;
            let path = stage.path().join(blob_path(address));
            fs::create_dir_all(path.parent().unwrap())?;
            copy_blob(&mut input, &mut File::create(path)?, len, address)?;
        }
        let path = stage.path().join(record_path(record.signer, key));
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }
    if seen.is_empty() || remaining != 0 || input.read(&mut [0])? != 0 {
        return Err(Refusal::Damaged.into());
    }
    fs::rename(stage.path(), dir)?;
    Ok(seen.len() as u64)
}
