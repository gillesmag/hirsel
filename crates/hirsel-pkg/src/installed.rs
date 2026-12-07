use crate::package_content::{
    ARCHIVE_LIMIT, Content, Id, PackageArchive, archive_file, check_identity, toolchain_bindings,
};
use hirsel_config_schema::install_layout;
use hirsel_core_ids::hirsel_version::HirselVersion;
use hirsel_core_ids::sha256::Sha256Writer;
use std::{
    collections::BTreeMap,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// An installation's registration file, at its root.
pub const REGISTRATION: &str = "hirsel-core-toolchain.json";

/// The bundle's build record, `ROOT/hirsel-build.json`, beside the
/// registration. `tools/toolchain-dist/build` writes it after the bundle is
/// built; its `version` is the release version.
pub const BUILD_RECORD: &str = "hirsel-build.json";

/// The prefix of a compiler or helper in its installed helper directory.
pub fn libexec_prefix(directory: &Path) -> Option<&Path> {
    directory
        .ancestors()
        .nth(2)
        .filter(|_| directory.ends_with(install_layout::LIBEXEC))
}

/// Where the prefix holds its authenticated prepared indexes and their objects.
pub fn prepared_directory(root: &Path) -> PathBuf {
    root.join(install_layout::PACKAGES).join("prepared")
}

/// The directories that may be the installation root of a compiler in
/// `directory`: the directory itself, the prefix of a `bin`, and the prefix of
/// a helper in `libexec/hirsel`.
pub fn registration_roots(directory: &Path) -> impl Iterator<Item = &Path> {
    let prefix = directory
        .parent()
        .filter(|_| directory.file_name().is_some_and(|name| name == "bin"));
    std::iter::once(directory)
        .chain(prefix)
        .chain(libexec_prefix(directory))
}

/// The executing compiler's embedded version. Unstamped builds use their
/// registered build record when present, or `0.0.0-dev` otherwise.
pub fn running_version() -> io::Result<&'static HirselVersion> {
    static RUNNING: LazyLock<Result<HirselVersion, String>> =
        LazyLock::new(|| stamped_version().map_err(|error| error.to_string()));
    RUNNING
        .as_ref()
        .map_err(|error| io::Error::other(error.clone()))
}

// tools/toolchain-dist stamps this record after linking and optimization.
#[repr(C)]
struct ReleaseStamp {
    marker: [u8; 16],
    version: [u8; 128],
}

#[used]
static RELEASE_STAMP: ReleaseStamp = ReleaseStamp {
    marker: *b"HIRSEL-REL-TAG\0\x01",
    version: [0; 128],
};

fn embedded_version() -> io::Result<Option<HirselVersion>> {
    // SAFETY: the record is initialized, aligned, and never written in the
    // running process. A volatile load observes the packaged bytes even
    // with link-time optimization.
    let stamp = unsafe { std::ptr::read_volatile(&raw const RELEASE_STAMP) };
    parse_release_stamp(&stamp.version)
}

fn parse_release_stamp(bytes: &[u8; 128]) -> io::Result<Option<HirselVersion>> {
    let invalid = || io::Error::other("invalid embedded Hirsel release version");
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .ok_or_else(invalid)?;
    if bytes[end..].iter().any(|byte| *byte != 0) {
        return Err(invalid());
    }
    if end == 0 {
        return Ok(None);
    }
    let text = std::str::from_utf8(&bytes[..end]).map_err(|_| invalid())?;
    HirselVersion::from_release(Some(text))
        .filter(|version| version.as_str() == text)
        .map(Some)
        .ok_or_else(invalid)
}

fn stamped_version() -> io::Result<HirselVersion> {
    let embedded = embedded_version()?;
    let executable = hirsel_host_tools::compiler_executable()?;
    hirsel_host_tools::require_named_compiler(&executable)?;
    let directory = executable
        .parent()
        .ok_or_else(|| io::Error::other("compiler has no installation directory"))?;
    compiler_version_at(directory, embedded)
}

fn compiler_version_at(
    directory: &Path,
    embedded: Option<HirselVersion>,
) -> io::Result<HirselVersion> {
    for root in registration_roots(directory) {
        match std::fs::metadata(root.join(REGISTRATION)) {
            Ok(_) => {
                let Some(embedded) = embedded else {
                    return version_at(root);
                };
                let record = read_build_version(root)?;
                if embedded != record {
                    return Err(io::Error::other(format!(
                        "embedded Hirsel version {embedded} differs from {} version {record}",
                        root.join(BUILD_RECORD).display()
                    )));
                }
                return Ok(record);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(embedded
        .unwrap_or_else(|| HirselVersion::from_release(None).expect("0.0.0-dev is a version")))
}

/// The version `root`'s build record stamps; `0.0.0-dev` when it has none.
pub fn version_at(root: &Path) -> io::Result<HirselVersion> {
    match read_build_version(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(HirselVersion::from_release(None).expect("0.0.0-dev is a version"))
        }
        version => version,
    }
}

fn read_build_version(root: &Path) -> io::Result<HirselVersion> {
    #[derive(serde::Deserialize)]
    struct Stamp {
        version: String,
    }
    let path = root.join(BUILD_RECORD);
    let bytes = std::fs::read(&path)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
    let invalid = || {
        io::Error::other(format!(
            "{} does not stamp a version MAJOR.MINOR.PATCH[-PRE][+BUILD]",
            path.display()
        ))
    };
    let stamp: Stamp = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    HirselVersion::from_release(Some(&stamp.version))
        .filter(|version| version.as_str() == stamp.version)
        .ok_or_else(invalid)
}

#[cfg(test)]
#[test]
fn embedded_release_version_requires_canonical_bytes() {
    fn slot(bytes: &[u8]) -> [u8; 128] {
        let mut slot = [0; 128];
        slot[..bytes.len()].copy_from_slice(bytes);
        slot
    }

    assert_eq!(parse_release_stamp(&[0; 128]).unwrap(), None);
    assert_eq!(
        parse_release_stamp(&slot(b"0.4.4-pre+test.1"))
            .unwrap()
            .unwrap()
            .as_str(),
        "0.4.4-pre+test.1"
    );
    for malformed in [
        b"v0.4.4".as_slice(),
        b" 0.4.4",
        b"0.4.4\0x",
        b"\0x",
        b"\xff",
        &[b'x'; 128],
    ] {
        assert!(parse_release_stamp(&slot(malformed)).is_err());
    }
}

#[cfg(test)]
#[test]
fn registered_dev_stamp_requires_a_build_record() {
    let root = tempfile::tempdir().unwrap();
    let dev = HirselVersion::from_release(None).unwrap();
    assert_eq!(
        compiler_version_at(root.path(), Some(dev.clone())).unwrap(),
        dev
    );

    std::fs::write(root.path().join(REGISTRATION), "{}").unwrap();
    assert_eq!(compiler_version_at(root.path(), None).unwrap(), dev);
    assert_eq!(
        compiler_version_at(root.path(), Some(dev.clone()))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );

    std::fs::write(root.path().join(BUILD_RECORD), r#"{"version":"0.0.0-dev"}"#).unwrap();
    assert_eq!(
        compiler_version_at(root.path(), Some(dev))
            .unwrap()
            .as_str(),
        "0.0.0-dev"
    );
}

#[derive(Default)]
pub struct PackageCache(BTreeMap<Id, ([u8; 32], Content)>);

struct HashReader<'a> {
    file: std::fs::File,
    digest: &'a mut Sha256Writer,
}

impl Read for HashReader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(bytes)?;
        self.digest.write_all(&bytes[..n])?;
        Ok(n)
    }
}

/// Package lookup failures that the CLI can render with installation context.
#[derive(Debug)]
pub enum PackageRefusal {
    NoSupplier(Id),
    NoRegistration(Id),
    MissingArchive { package: Id, path: PathBuf },
}

impl std::fmt::Display for PackageRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSupplier(package) => write!(f, "no toolchain supplier for {package}"),
            Self::NoRegistration(package) => {
                write!(f, "{package} needs the toolchain registration")
            }
            Self::MissingArchive { package, path } => {
                write!(
                    f,
                    "the installed archive for {package} is missing at {}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for PackageRefusal {}

pub struct InstalledPackages(pub PathBuf);

impl InstalledPackages {
    /// A toolchain package other than std, from `core-packages/<name>-<major>.hpkg`. Its
    /// bindings must be exactly the toolchain bindings the toolchain names for it.
    pub fn read(
        id: &crate::package_content::Id,
        locate: impl FnOnce() -> io::Result<Option<Self>>,
    ) -> io::Result<crate::package_content::Content> {
        Self::read_cached(id, locate, None)
    }

    pub fn read_cached(
        id: &Id,
        locate: impl FnOnce() -> io::Result<Option<Self>>,
        cache: Option<&mut PackageCache>,
    ) -> io::Result<Content> {
        let unavailable = |refusal| io::Error::new(io::ErrorKind::Unsupported, refusal);
        let expected = toolchain_bindings(id)
            .ok_or_else(|| unavailable(PackageRefusal::NoSupplier(id.clone())))?;
        let installed =
            locate()?.ok_or_else(|| unavailable(PackageRefusal::NoRegistration(id.clone())))?;
        let path = installed.0.join(format!("{}-{}.hpkg", id.name, id.major));
        let mut file = archive_file(&path, ARCHIVE_LIMIT).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    PackageRefusal::MissingArchive {
                        package: id.clone(),
                        path: path.clone(),
                    },
                )
            } else {
                io::Error::other(format!("installed {id}: {}: {error}", path.display()))
            }
        })?;
        let error =
            |e: String| io::Error::other(format!("installed {id}: {}: {e}", path.display()));
        if let Some((prior, content)) = cache.as_deref().and_then(|c| c.0.get(id)) {
            let mut digest = Sha256Writer::default();
            let n = io::copy(&mut (&mut file).take(ARCHIVE_LIMIT as u64 + 1), &mut digest)
                .map_err(|e| error(e.to_string()))?;
            if n <= ARCHIVE_LIMIT as u64 && digest.finish() == *prior {
                return Ok(content.clone());
            }
            file.rewind().map_err(|e| error(e.to_string()))?;
        }
        let mut digest = Sha256Writer::default();
        let (mut archive, _) = if cache.is_some() {
            PackageArchive::read(
                HashReader {
                    file,
                    digest: &mut digest,
                },
                true,
            )
        } else {
            PackageArchive::read(file, true)
        }
        .map_err(error)?;
        let content = archive.entries.remove(&archive.head).unwrap().content;
        check_identity(id, archive.head, &content.id).map_err(io::Error::other)?;
        if content.edges() != expected {
            let names: Vec<String> = expected.keys().map(ToString::to_string).collect();
            return Err(io::Error::other(format!(
                "installed {id} must bind {}",
                names.join(" and ")
            )));
        }
        if let Some(cache) = cache {
            cache
                .0
                .insert(id.clone(), (digest.finish(), content.clone()));
        }
        Ok(content)
    }
}
