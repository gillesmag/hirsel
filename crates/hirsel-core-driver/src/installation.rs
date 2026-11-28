//! An installation is a self-contained prefix: the compiler, every native
//! tool and library a request loads, the runtimes and the core/std images,
//! found relative to the installed executable. Its selection is a small
//! relocatable configuration, published last. Package bytes retain the
//! ordinary image/store format and cache-miss rules.
//!
//! ```text
//! ROOT/hirsel                       the compiler, RPATH $ORIGIN/lib
//! ROOT/lib/libLLVM.so.23.1 ...      the LLVM engine and the libraries it loads
//! ROOT/bin/ld.lld                   the link editor
//! ROOT/bin/llvm-ar, llvm-objcopy    the archive tools
//! ROOT/link/<target>.json           the bundle-relative link recipe
//! ROOT/link/kit/                   the startup objects and link-only libraries
//! ROOT/runtime/<target>/<hash>/     runtime archives
//! ROOT/runtime/<target>/<hash>/hirsel-exec-helper   embedded Exec helper
//! ROOT/core-packages/               core and std images
//! ROOT/core-packages/<name>-1.hpkg  toolchain package sources: store, runner, the
//!                                   WebRTC stack, sframe, media_container,
//!                                   media_record, platform, search, mcp
//!                                   and cli
//!                                   (package_content::TOOLCHAIN)
//! ROOT/hirsel-core-toolchain.json   this selection
//! ```
//!
//! A request finds all of it from the executable alone: no environment
//! variable, no C driver and no checkout. Libraries the system provides
//! (glibc, libstdc++, libgcc_s) stay the system's.
use crate::{CoreImage, Meter, PackageProduct};
use hirsel_core_ids::ContentHash;
use hirsel_core_layout::Target;
pub(crate) use hirsel_llvm_lazy::compiler_executable;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

mod exec_helper;

const FILE: &str = "hirsel-core-toolchain.json";
const VERSION: u32 = 7;
/// The installed compiler's name in its prefix.
const EXECUTABLE: &str = "hirsel";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    None,
    Prof,
    Observed,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Flavour {
    pub observation: Observation,
    pub record: bool,
    pub embedded: bool,
}

impl Flavour {
    pub const PLAIN: Self = Self {
        observation: Observation::None,
        record: false,
        embedded: false,
    };

    pub const EMBEDDED: Self = Self {
        embedded: true,
        ..Self::PLAIN
    };

    pub const RECORDING: Self = Self {
        record: true,
        ..Self::PLAIN
    };

    pub const PROF: Self = Self {
        observation: Observation::Prof,
        record: false,
        embedded: false,
    };

    pub const PROF_RECORDING: Self = Self {
        record: true,
        ..Self::PROF
    };

    pub const OBSERVED: Self = Self {
        observation: Observation::Observed,
        record: false,
        embedded: false,
    };

    pub const OBSERVED_RECORDING: Self = Self {
        record: true,
        ..Self::OBSERVED
    };

    fn label(self) -> &'static str {
        if self.embedded {
            return "embed runtime";
        }
        match (self.observation, self.record) {
            (Observation::None, false) => "runtime",
            (Observation::None, true) => "recording runtime",
            (Observation::Prof, false) => "profiling runtime",
            (Observation::Prof, true) => "profiling recording runtime",
            (Observation::Observed, false) => "charge observation runtime",
            (Observation::Observed, true) => "charge observation recording runtime",
        }
    }
}

#[derive(Default)]
struct Registration {
    products: BTreeMap<String, PathBuf>,
    runtimes: BTreeMap<(Flavour, String), PathBuf>,
    exec_helpers: BTreeMap<String, PathBuf>,
    /// Each linked target's recipe, relative to the root.
    links: BTreeMap<String, PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct RegistrationFile {
    version: u32,
    products: BTreeMap<String, PathBuf>,
    runtimes: Vec<RuntimeRow>,
    exec_helpers: BTreeMap<String, PathBuf>,
    links: BTreeMap<String, PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct RuntimeRow {
    target: String,
    #[serde(flatten)]
    flavour: Flavour,
    path: PathBuf,
}

impl Registration {
    fn read(root: &Path) -> io::Result<Option<Self>> {
        let path = root.join(FILE);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        #[derive(Deserialize)]
        struct Header {
            version: u32,
        }
        let header: Header = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if header.version != VERSION {
            return Err(io::Error::other(format!(
                "unsupported core toolchain registration version {} in {}; reinstall the toolchain in a fresh prefix",
                header.version,
                path.display(),
            )));
        }
        let file: RegistrationFile = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        let mut runtimes = BTreeMap::new();
        for row in file.runtimes {
            check_runtime_slot(&row.target, row.flavour)?;
            if runtimes
                .insert((row.flavour, row.target), row.path)
                .is_some()
            {
                return Err(io::Error::other(
                    "duplicate runtime in core toolchain registration",
                ));
            }
        }
        Ok(Some(Self {
            products: file.products,
            runtimes,
            exec_helpers: file.exec_helpers,
            links: file.links,
        }))
    }

    fn write(self, root: &Path) -> io::Result<()> {
        let file = RegistrationFile {
            version: VERSION,
            products: self.products,
            runtimes: self
                .runtimes
                .into_iter()
                .map(|((flavour, target), path)| RuntimeRow {
                    target,
                    flavour,
                    path,
                })
                .collect(),
            exec_helpers: self.exec_helpers,
            links: self.links,
        };
        let mut temp = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer_pretty(&mut temp, &file).map_err(io::Error::other)?;
        temp.write_all(b"\n")?;
        temp.persist(root.join(FILE))?;
        Ok(())
    }
}

pub struct Installed {
    pub root: PathBuf,
    registration: Registration,
}
impl Installed {
    fn at(root: &Path) -> io::Result<Option<Self>> {
        Ok(Registration::read(root)?.map(|registration| Self {
            root: root.to_owned(),
            registration,
        }))
    }
    pub fn discover(executable: &Path) -> io::Result<Option<Self>> {
        let directory = executable
            .parent()
            .ok_or_else(|| io::Error::other("compiler has no installation directory"))?;
        let installed = Self::at(directory)?;
        if installed.is_none()
            && directory.file_name().is_some_and(|name| name == "bin")
            && let Some(prefix) = directory.parent()
        {
            return Self::at(prefix);
        }
        Ok(installed)
    }
    /// An installed helper program under `libexec/hirsel`.
    pub(crate) fn libexec(&self, name: &str) -> PathBuf {
        self.root.join("libexec/hirsel").join(name)
    }
    pub fn cache(&self) -> PathBuf {
        self.root.join("core-packages")
    }

    /// A toolchain package other than std, from `core-packages/<name>-<major>.hpkg`. Its
    /// bindings must be exactly the toolchain bindings the toolchain names for it.
    pub(crate) fn toolchain_package(
        id: &crate::package_content::Id,
    ) -> io::Result<crate::package_content::Content> {
        use crate::package_content::{PackageArchive, check_identity, toolchain_bindings};

        let expected = toolchain_bindings(id)
            .ok_or_else(|| io::Error::other(format!("the toolchain supplies no {id}")))?;
        let executable = compiler_executable()?;
        let installed = Self::discover(&executable)?
            .ok_or_else(|| io::Error::other(format!("{id} requires an installed toolchain")))?;
        let path = installed
            .cache()
            .join(format!("{}-{}.hpkg", id.name, id.major));
        let mut archive = PackageArchive::open(&path, true)
            .map_err(|error| io::Error::other(format!("installed {id}: {error}")))?;
        let content = archive.entries.remove(&archive.head).unwrap().content;
        check_identity(id, archive.head, &content.id).map_err(io::Error::other)?;
        if content.edges() != expected {
            let names: Vec<String> = expected.keys().map(ToString::to_string).collect();
            return Err(io::Error::other(format!(
                "installed {id} must bind {}",
                names.join(" and ")
            )));
        }
        Ok(content)
    }
    pub fn runtime(&self, target: &str, flavour: Flavour) -> Option<PathBuf> {
        self.registration
            .runtimes
            .get(&(flavour, target.to_owned()))
            .map(|path| self.root.join(path))
    }
    /// The link recipe this installation provides for `target`. Every
    /// installed runtime's target has one, whatever host the compiler runs on.
    pub fn link(&self, target: &str) -> Option<PathBuf> {
        self.registration
            .links
            .get(target)
            .map(|path| self.root.join(path))
    }
    /// Resolve the registered desktop Exec helper for an embedded launch.
    pub fn exec_helper(&self, target: &str) -> Option<PathBuf> {
        self.registration
            .exec_helpers
            .get(target)
            .map(|path| self.root.join(path))
    }
    /// Open a registered library product by its package identity. A registered
    /// path that is missing or damaged is an installation error; callers must
    /// not silently fall back to source for a named installed product.
    pub fn product(&self, name: &str) -> io::Result<Option<std::sync::Arc<CoreImage>>> {
        let Some(path) = self.registration.products.get(name) else {
            return Ok(None);
        };
        let directory = self.root.join(path);
        let image = CoreImage::open(&directory)?.ok_or_else(|| {
            io::Error::other(format!(
                "installed {name} product is missing or damaged: {}",
                directory.display()
            ))
        })?;
        let has_package = image
            .directory()?
            .inputs
            .packages
            .iter()
            .any(|package| package.package == crate::package(name));
        if !has_package {
            return Err(io::Error::other(format!(
                "installed {name} product has the wrong package identity"
            )));
        }
        Ok(Some(image))
    }
}
/// Publish the produced image and optional runtime selection, not a second
/// representation of the image. A failed publication leaves the old selection.
pub fn register<'a>(
    root: &Path,
    name: &str,
    image: &CoreImage,
    runtimes: impl IntoIterator<Item = (Flavour, (&'a [u8], &'a str))>,
    link: Option<(&str, &Path)>,
) -> io::Result<()> {
    register_product(root, name, image, runtimes, link, None)
}

fn register_product<'a>(
    root: &Path,
    name: &str,
    image: &CoreImage,
    runtimes: impl IntoIterator<Item = (Flavour, (&'a [u8], &'a str))>,
    link: Option<(&str, &Path)>,
    exec_helper: Option<(&[u8], &str)>,
) -> io::Result<()> {
    let root = crate::product::normalized(root);
    std::fs::create_dir_all(&root)?;
    let mut registration = Registration::read(&root)?.unwrap_or_default();
    let image_path = crate::product::normalized(&image.store_root());
    registration.products.insert(
        name.to_owned(),
        image_path
            .strip_prefix(&root)
            .map_err(io::Error::other)?
            .to_owned(),
    );
    for (flavour, (bytes, target)) in runtimes {
        let hash = ContentHash::of_bytes(bytes).to_string();
        let relative = Path::new("runtime")
            .join(target)
            .join(hash)
            .join("libhirsel_core_rt.a");
        let path = root.join(&relative);
        let parent = path.parent().expect("runtime path has a parent");
        std::fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(bytes)?;
        file.persist(path)?;
        registration
            .runtimes
            .insert((flavour, target.to_owned()), relative);
        if flavour == Flavour::EMBEDDED {
            registration.exec_helpers.remove(target);
        }
    }
    if let Some((bytes, target)) = exec_helper {
        let path = exec_helper::install(&root, bytes, target)?;
        registration.exec_helpers.insert(target.to_owned(), path);
    }
    if let Some((target, recipe)) = link {
        registration
            .links
            .insert(target.to_owned(), recipe.to_owned());
    }
    registration.write(&root)
}
pub const DOCS_URL: &str = "https://hirsel.ai";
pub const REPOSITORY_URL: &str = "https://github.com/hirsel-lang/hirsel";

/// Full release or pre-release version of this compiler binary.
pub fn version() -> &'static str {
    resolve_version(
        option_env!("HIRSEL_RELEASE_VERSION"),
        env!("CARGO_PKG_VERSION"),
    )
}

pub(crate) fn resolve_version<'a>(release: Option<&'a str>, pkg: &'a str) -> &'a str {
    release
        .map(|value| value.trim().strip_prefix('v').unwrap_or(value.trim()))
        .filter(|value| !value.is_empty())
        .unwrap_or(pkg)
}

/// Canonical URL for a specification rule anchor matching this binary's release tag (or `main`).
pub fn spec_url(spec_file: &str, anchor: &str) -> String {
    spec_url_for(option_env!("HIRSEL_RELEASE_VERSION"), spec_file, anchor)
}

pub(crate) fn spec_url_for(release: Option<&str>, spec_file: &str, anchor: &str) -> String {
    let git_ref = release
        .map(|value| value.trim().strip_prefix('v').unwrap_or(value.trim()))
        .filter(|value| !value.is_empty())
        .map_or_else(|| "main".to_owned(), |value| format!("v{value}"));
    format!("{REPOSITORY_URL}/blob/{git_ref}/{spec_file}#{anchor}")
}

/// The compiler identity's source digest, as build.rs computes it, and its law.
#[cfg(test)]
#[path = "compiler_source.rs"]
mod compiler_source;

pub(crate) fn print_version() -> io::Result<()> {
    let executable = compiler_executable()?;
    let installed = Installed::discover(&executable)?;
    let compiler = crate::reuse::compiler_identity();
    println!("hirsel {}", version());
    println!("compiler {compiler}");
    println!("docs {DOCS_URL}");
    if let Some(installed) = installed {
        for ((flavour, target), archive) in &installed.registration.runtimes {
            let identity = archive
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .ok_or_else(|| io::Error::other("installed runtime path has no identity"))?;
            println!("{} {target} {identity}", flavour.label());
        }
    }
    Ok(())
}
#[derive(Serialize)]
pub struct ProductEnvironment {
    pub directory: PathBuf,
    pub image: Option<String>,
    pub registered: bool,
}
#[derive(Serialize)]
pub struct Environment {
    pub version: &'static str,
    pub docs: &'static str,
    pub executable: PathBuf,
    pub installed_root: Option<PathBuf>,
    pub package_cache: PathBuf,
    pub products: BTreeMap<&'static str, ProductEnvironment>,
    pub target: String,
    pub runtime: Option<PathBuf>,
    pub recording_runtime: Option<PathBuf>,
    pub prof_runtime: Option<PathBuf>,
    pub prof_recording_runtime: Option<PathBuf>,
    pub observed_runtime: Option<PathBuf>,
    pub observed_recording_runtime: Option<PathBuf>,
    pub exec_helper: Option<PathBuf>,
}
pub(crate) fn print_environment(report: &Environment) {
    println!("version: {}", report.version);
    println!("docs: {}", report.docs);
    println!("compiler: {}", report.executable.display());
    println!(
        "installed root: {}",
        report
            .installed_root
            .as_ref()
            .map_or_else(|| "none".to_owned(), |p| p.display().to_string())
    );
    println!("package cache: {}", report.package_cache.display());
    println!("target: {}", report.target);
    println!(
        "runtime: {}",
        report.runtime.as_ref().map_or_else(
            || "none; select --runtime".to_owned(),
            |p| p.display().to_string()
        )
    );
    println!(
        "recording runtime: {}",
        report.recording_runtime.as_ref().map_or_else(
            || "none; select --runtime".to_owned(),
            |p| p.display().to_string()
        )
    );
    for (label, archive) in [
        ("profiling runtime", &report.prof_runtime),
        (
            "profiling recording runtime",
            &report.prof_recording_runtime,
        ),
        ("charge observation runtime", &report.observed_runtime),
        (
            "charge observation recording runtime",
            &report.observed_recording_runtime,
        ),
    ] {
        println!(
            "{label}: {}",
            archive
                .as_ref()
                .map_or_else(|| "none".to_owned(), |p| p.display().to_string())
        );
    }
}
pub fn environment(
    executable: &Path,
    installed: Option<&Installed>,
    cache: &Path,
    target: &str,
    runtime: Option<&Path>,
    recording_runtime: Option<&Path>,
) -> io::Result<Environment> {
    let mut products = BTreeMap::new();
    for name in ["core", "std"] {
        let directory = PackageProduct::cache_directory(cache, name == "std")?;
        let image = if directory.is_dir() {
            CoreImage::open(&directory)?.map(|image| image.identity.to_string())
        } else {
            None
        };
        let registered = installed.is_some_and(|installed| {
            installed
                .registration
                .products
                .get(name)
                .is_some_and(|path| {
                    crate::product::normalized(&installed.root.join(path))
                        == crate::product::normalized(&directory)
                })
        });
        products.insert(
            name,
            ProductEnvironment {
                directory,
                image,
                registered,
            },
        );
    }
    Ok(Environment {
        version: version(),
        docs: DOCS_URL,
        executable: executable.to_owned(),
        installed_root: installed.map(|i| i.root.clone()),
        package_cache: crate::product::normalized(cache),
        products,
        target: target.to_owned(),
        runtime: runtime.map(Path::to_owned),
        recording_runtime: recording_runtime.map(Path::to_owned),
        prof_runtime: installed.and_then(|installed| installed.runtime(target, Flavour::PROF)),
        prof_recording_runtime: installed
            .and_then(|installed| installed.runtime(target, Flavour::PROF_RECORDING)),
        observed_runtime: installed
            .and_then(|installed| installed.runtime(target, Flavour::OBSERVED)),
        observed_recording_runtime: installed
            .and_then(|installed| installed.runtime(target, Flavour::OBSERVED_RECORDING)),
        exec_helper: installed.and_then(|installed| installed.exec_helper(target)),
    })
}

pub(crate) fn read_runtime_archive(path: &Path) -> io::Result<Vec<u8>> {
    std::fs::read(path).map_err(|error| {
        io::Error::other(format!(
            "failed to read runtime archive {}: {error}",
            path.display()
        ))
    })
}

/// Keep user-supplied archives in the runtime slot they implement.
pub(crate) fn check_runtime(path: &Path, bytes: &[u8], recording: bool) -> io::Result<()> {
    let defines_recording = archive_defines_symbol(bytes, b"hirsel_core_os_run_recording");
    if defines_recording == recording {
        return Ok(());
    }
    let required = if recording {
        "a recording runtime archive"
    } else {
        "a runtime archive without recording"
    };
    Err(io::Error::other(format!(
        "this build requires {required}: {}",
        path.display()
    )))
}

/// Check whether a Unix static archive (`.a`) defines `symbol` in its symbol
/// table: the GNU `/` or `/SYM64/` member, or a BSD (Darwin) `__.SYMDEF`
/// member, whose names carry Mach-O's leading underscore.
pub(crate) fn archive_defines_symbol(bytes: &[u8], symbol: &[u8]) -> bool {
    if !bytes.starts_with(b"!<arch>\n") {
        return false;
    }
    let mut at = 8usize;
    while at + 60 <= bytes.len() {
        let header = &bytes[at..at + 60];
        if &header[58..60] != b"`\n" {
            break;
        }
        let name = &header[0..16];
        let size = std::str::from_utf8(&header[48..58])
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let data_start = at + 60;
        let data_end = data_start.saturating_add(size).min(bytes.len());
        let data = &bytes[data_start..data_end];
        // BSD: `#1/<n>` puts the member's name in its first n data bytes,
        // then ranlib entries (strx, offset), each counted in bytes.
        if let Some(n) = name.strip_prefix(b"#1/")
            && let Some(n) = std::str::from_utf8(n)
                .ok()
                .and_then(|n| n.trim().parse::<usize>().ok())
            && data.get(..n).is_some_and(|d| d.starts_with(b"__.SYMDEF"))
        {
            let wide = data[..n].starts_with(b"__.SYMDEF_64");
            let word = if wide { 8 } else { 4 };
            let read = |at: usize| {
                let b = data.get(n + at..n + at + word)?;
                Some(if wide {
                    u64::from_le_bytes(b.try_into().unwrap()) as usize
                } else {
                    u32::from_le_bytes(b.try_into().unwrap()) as usize
                })
            };
            let Some(entries) = read(0) else { return false };
            let Some(size) = read(word + entries) else {
                return false;
            };
            let start = n + 2 * word + entries;
            return data
                .get(start..start.saturating_add(size))
                .is_some_and(|names| {
                    names
                        .split(|&b| b == 0)
                        .any(|s| s.strip_prefix(b"_") == Some(symbol))
                });
        }
        if name.starts_with(b"/ ") && data.len() >= 4 {
            let count = u32::from_be_bytes(data[0..4].try_into().unwrap()) as usize;
            let strings_start = 4 + count * 4;
            if strings_start <= data.len() {
                return data[strings_start..]
                    .split(|&b| b == 0)
                    .any(|s| s == symbol);
            }
        } else if name.starts_with(b"/SYM64/ ") && data.len() >= 8 {
            let count = usize::try_from(u64::from_be_bytes(data[0..8].try_into().unwrap()));
            if let Ok(count) = count
                && let Some(strings_start) = count.checked_add(1).and_then(|n| n.checked_mul(8))
                && let Some(names) = data.get(strings_start..)
            {
                return names.split(|&b| b == 0).any(|s| s == symbol);
            }
        }
        at = data_end + (size & 1);
    }
    false
}

fn check_runtime_slot(target: &str, flavour: Flavour) -> io::Result<()> {
    let target = Target::from_triple(target)
        .ok_or_else(|| io::Error::other("unsupported installed runtime target"))?;
    let embed_only = match target {
        Target::X86_64Linux | Target::Aarch64Linux | Target::Aarch64Darwin => false,
        Target::Aarch64Ios | Target::Aarch64IosSim => true,
    };
    if embed_only && !flavour.embedded {
        return Err(io::Error::other(
            "iOS targets have only an embed runtime slot",
        ));
    }
    if flavour.embedded && flavour != Flavour::EMBEDDED {
        return Err(io::Error::other(
            "the embed runtime slot has no recording or observation flavour",
        ));
    }
    Ok(())
}

fn read_runtime(path: &Path, target: &str, flavour: Flavour) -> io::Result<Vec<u8>> {
    check_runtime_slot(target, flavour)?;
    let bytes = std::fs::read(path)?;
    check_runtime(path, &bytes, flavour.record)?;
    let prof = flavour.observation == Observation::Prof;
    if archive_defines_symbol(&bytes, b"hirsel_core_prof_runtime") != prof {
        let required = if prof {
            "with profiling"
        } else {
            "without profiling"
        };
        return Err(io::Error::other(format!(
            "this slot requires a runtime archive {required}: {}",
            path.display()
        )));
    }
    let observed = flavour.observation == Observation::Observed;
    if archive_defines_symbol(&bytes, b"hirsel_core_observe_charge") != observed {
        let required = if observed {
            "with charge observation"
        } else {
            "without charge observation"
        };
        return Err(io::Error::other(format!(
            "this slot requires a runtime archive {required}: {}",
            path.display()
        )));
    }
    Ok(bytes)
}

/// The same producer used by the CLI and the distribution assembler. Every
/// outside input is read and checked before anything is written; the
/// selection is written last, so a failed install keeps the previous one.
///
/// Installing a target's runtime installs the native toolchain with it: the
/// LLVM engine and linker run on the host. The target selects the link kit's
/// startup objects and libraries.
pub fn publish(
    root: &Path,
    std: bool,
    runtimes: BTreeMap<Flavour, (&Path, &str)>,
    link_kit: Option<&Path>,
    meter: &mut Meter,
) -> io::Result<PackageProduct> {
    publish_product(root, std, runtimes, link_kit, None, meter)
}

pub(crate) fn publish_product(
    root: &Path,
    std: bool,
    runtimes: BTreeMap<Flavour, (&Path, &str)>,
    link_kit: Option<&Path>,
    exec_helper: Option<&Path>,
    meter: &mut Meter,
) -> io::Result<PackageProduct> {
    let root = crate::product::normalized(root);
    let executable = runtimes.get(&Flavour::PLAIN).map(|(_, target)| *target);
    let linked = executable.or_else(|| {
        runtimes
            .get(&Flavour::EMBEDDED)
            .filter(|(_, target)| {
                use hirsel_core_layout::Os;
                match Target::from_triple(target).map(Target::os) {
                    Some(Os::Ios) => true,
                    Some(Os::Linux | Os::Macos) | None => false,
                }
            })
            .map(|(_, target)| *target)
    });
    let exec_helper = exec_helper
        .map(|path| exec_helper::read(path, runtimes.get(&Flavour::EMBEDDED).map(|row| row.1)))
        .transpose()?;
    let runtimes = runtimes
        .into_iter()
        .map(|(flavour, (path, target))| {
            let bytes = read_runtime(path, target, flavour)?;
            Ok((flavour, (bytes, target)))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let kit = match (linked, link_kit) {
        (Some(target), Some(kit)) => Some((target, kit)),
        (Some(target), None) => {
            return Err(io::Error::other(format!(
                "installing the {target} runtime requires --link-kit"
            )));
        }
        (None, Some(_)) => {
            return Err(io::Error::other(
                "--link-kit requires --runtime or an iOS --embed-runtime",
            ));
        }
        (None, None) => None,
    };
    // Refuse an incompatible registration before replacing the installed compiler.
    Registration::read(&root)?;
    std::fs::create_dir_all(&root)?;
    install_executable(&root)?;
    let cache = root.join("core-packages");
    let product = if std {
        PackageProduct::bundled_std(&cache, meter)?
    } else {
        PackageProduct::bundled(&cache, meter)?
    };
    let link = match kit {
        Some((target, kit)) => {
            let library = hirsel_llvm_lazy::llvm_library().map_err(|error| {
                io::Error::other(format!("cannot install the LLVM engine: {error}"))
            })?;
            let linker = crate::host::installation_linker(kit, library)?;
            let linker_bytes = std::fs::read(&linker).map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", linker.display()))
            })?;
            install_libraries(library, &root.join("lib"))?;
            let archive_bin = linker
                .parent()
                .ok_or_else(|| io::Error::other("linker has no bin directory"))?;
            let recipe =
                crate::tool_inputs::install_recipe(kit, &linker_bytes, archive_bin, target, &root)?;
            meter.finish("install/native toolchain");
            Some((target, recipe))
        }
        _ => None,
    };
    register_product(
        &root,
        if std { "std" } else { "core" },
        &product.image,
        runtimes
            .iter()
            .map(|(flavour, (bytes, target))| (*flavour, (bytes.as_slice(), *target))),
        link.as_ref()
            .map(|(target, recipe)| (*target, recipe.as_path())),
        exec_helper
            .as_ref()
            .map(|(bytes, target)| (bytes.as_slice(), *target)),
    )?;
    // Sight the installed toolchain's inputs now, as a request finds them,
    // so the first request a window after the install promotes them instead
    // of sighting them itself. A toolchain that cannot be read here is a
    // build's error to report, not the install's.
    if let Some((target, _)) = link
        && let Some(installed) = Installed::at(&root)?
        && let (Some(recipe), Some(archive)) = (
            installed.link(target),
            installed.runtime(target, Flavour::PLAIN),
        )
    {
        let _ = crate::tool_inputs::toolchain(
            &crate::native::Link::Installed(recipe.clone()),
            target,
            &archive,
        );
        meter.finish("install/tool input sighting");
        if std {
            prebuild(&installed, target, &archive, recipe, meter)?;
        }
    }
    if std && let Some(target) = executable {
        prebuild_release(&product.image, target, meter)?;
    }
    Ok(product)
}

/// Lower the release std of a std product's image for release builds on
/// `target`, with every part's machine code, into the image's store, where
/// every release build over the image finds it.
pub(crate) fn prebuild_release(
    image: &CoreImage,
    target: &str,
    meter: &mut Meter,
) -> io::Result<()> {
    // The walk decodes every std body into the image it reads. An image of
    // the prebuild's own leaves with the check, before the optimiser runs.
    let image = CoreImage::open(&image.store_root())?
        .ok_or_else(|| io::Error::other("the std product's image cannot be reopened"))?;
    let scratch = tempfile::tempdir()?;
    let request = crate::CheckRequest {
        manifest: None,
        inputs: crate::CorpusManifest {
            core: image.directory()?.inputs.core.clone(),
            packages: vec![],
        },
        store: scratch.path().join("request"),
        library: crate::LibraryInput::Image(image),
        entry: None,
    };
    let product = crate::Driver::default().check(request, meter)?;
    let prebuild = |stop| io::Error::other(format!("prebuilding the release std: {stop}"));
    let side = product.prebuilt_std(target).map_err(prebuild)?;
    drop(product);
    side.lower().map_err(prebuild)?;
    meter.finish("std product/release prebuild");
    Ok(())
}

/// Prebuild the installed std image's plain instances for a development
/// request on `target`, through the check and emission that request
/// runs, into the image's store.
fn prebuild(
    installed: &Installed,
    target: &str,
    archive: &Path,
    recipe: PathBuf,
    meter: &mut Meter,
) -> io::Result<()> {
    let Some(image) = installed.product("std")? else {
        return Ok(());
    };
    let scratch = tempfile::tempdir()?;
    let request = crate::CheckRequest {
        manifest: None,
        inputs: crate::CorpusManifest {
            core: image.directory()?.inputs.core.clone(),
            packages: vec![],
        },
        store: scratch.path().join("request"),
        library: crate::LibraryInput::Image(image),
        entry: None,
    };
    let product = crate::Driver::default().check(request, meter)?;
    product
        .prebuild(
            target.to_owned(),
            archive.to_owned(),
            crate::native::Link::Installed(recipe),
            &scratch.path().join("prebuild"),
        )
        .map_err(|stop| io::Error::other(format!("prebuilding the installed std: {stop}")))?;
    meter.finish("install/prebuild");
    Ok(())
}

/// Copy this compiler into the prefix, made ready by the host to load its shipped
/// libraries from there, including when an installer puts it in the prefix's `bin/`.
fn install_executable(root: &Path) -> io::Result<()> {
    let source = compiler_executable()?;
    let bytes = crate::host::installed_executable(std::fs::read(&source)?, &source)?;
    install_file(&bytes, &root.join(EXECUTABLE), 0o755)
}

/// Copy a shared library and every library it loads from its own directory
/// or its search path into `directory`, under the names they are loaded by.
fn install_libraries(library: &Path, directory: &Path) -> io::Result<()> {
    let name = library
        .file_name()
        .ok_or_else(|| io::Error::other(format!("{} names no library", library.display())))?;
    let installed = directory.join(name);
    install_file(&std::fs::read(library)?, &installed, 0o644)?;
    install_dependencies_from(library, &installed, directory)
}

fn install_dependencies_from(source: &Path, installed: &Path, directory: &Path) -> io::Result<()> {
    let home = source
        .canonicalize()?
        .parent()
        .map(Path::to_owned)
        .unwrap_or_default();
    let mut done = std::collections::BTreeSet::new();
    let mut pending = vec![(source.canonicalize()?, std::fs::read(installed)?)];
    while let Some((path, bytes)) = pending.pop() {
        let origin = path.parent().unwrap_or(Path::new("/"));
        // Where this object's loader looks besides the system, and the directory
        // the first object came from (the executable's search path serves
        // libraries that name none).
        let (mut search, needed) = crate::host::loaded_libraries(&bytes, origin)?;
        search.push(home.clone());
        for name in needed {
            if !done.insert(name.clone()) {
                continue;
            }
            let Some(found) = search
                .iter()
                .map(|dir| dir.join(&name))
                .find(|path| path.is_file())
            else {
                continue;
            };
            let bytes = std::fs::read(&found)?;
            install_file(&bytes, &directory.join(&name), 0o644)?;
            pending.push((found.canonicalize()?, bytes));
        }
    }
    Ok(())
}

/// Write `bytes` at `path` atomically, unless the file already holds them.
pub(crate) fn install_file(bytes: &[u8], path: &Path, mode: u32) -> io::Result<()> {
    if std::fs::read(path).is_ok_and(|existing| existing == bytes) {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other(format!("{} has no directory", path.display())))?;
    std::fs::create_dir_all(parent)?;
    crate::executable::write(path, bytes, mode)
}

#[cfg(test)]
#[test]
fn ios_installation_has_only_embed_runtime_slots() {
    let prefix = tempfile::tempdir().unwrap();
    let archive = PathBuf::from("embed/libhirsel_core_rt.a");
    let mut registration = Registration::default();
    for target in ["aarch64-apple-ios", "aarch64-apple-ios-sim"] {
        registration
            .runtimes
            .insert((Flavour::EMBEDDED, target.to_string()), archive.clone());
    }
    registration.write(prefix.path()).unwrap();

    let installed = Installed::at(prefix.path()).unwrap().unwrap();
    for target in ["aarch64-apple-ios", "aarch64-apple-ios-sim"] {
        assert_eq!(
            installed.runtime(target, Flavour::EMBEDDED),
            Some(prefix.path().join(&archive))
        );
        assert!(installed.runtime(target, Flavour::PLAIN).is_none());
        let error = read_runtime(&archive, target, Flavour::PLAIN).unwrap_err();
        assert_eq!(
            error.to_string(),
            "iOS targets have only an embed runtime slot"
        );
    }
}
