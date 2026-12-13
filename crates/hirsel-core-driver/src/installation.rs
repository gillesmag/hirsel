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
//! ROOT/compute/                   the Wasm runtime archive, its surface and licenses
//! ROOT/link/<target>.json           the bundle-relative link recipe
//! ROOT/link/kit/                   the startup objects and link-only libraries
//! ROOT/runtime/<target>/<hash>/     runtime archives
//! ROOT/runtime/<target>/<hash>/hirsel-exec-helper   embedded Exec helper
//! ROOT/core-packages/               core and std images
//! ROOT/core-packages/images/<key>/  the checked package image of each toolchain
//!                                   package below (packages.md section 10)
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
pub use crate::tool_inputs::MissingInstalledLinkInput;
use crate::{CoreImage, Meter, PackageProduct};
use hirsel_config_schema::install_layout;
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::hirsel_version::HirselVersion;
use hirsel_core_layout::Target;
use hirsel_host_tools::compiler_executable;
use hirsel_pkg::installed::running_version;
use hirsel_pkg::installed::{REGISTRATION as FILE, registration_roots};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

mod exec_helper;
mod platform;
pub(crate) mod prepared;
#[cfg(test)]
mod prepared_laws;
#[cfg(test)]
mod prepared_parity_laws;
mod profiles;
pub use platform::PlatformPack;
pub(crate) use prepared::{PreparedLibrary, PreparedObjects};

const EXECUTABLE: &str = "hirsel";

pub use hirsel_code_admission_host::registration::{Flavour, Observation, check_runtime_slot};
pub use hirsel_pkg::installed::libexec_prefix;

use hirsel_code_admission_host::registration::{PreparedSelection, Registration};

/// The registration files searched relative to the physical compiler executable.
pub fn registration_paths(executable: &Path) -> impl Iterator<Item = PathBuf> {
    executable
        .parent()
        .into_iter()
        .flat_map(registration_roots)
        .map(|root| root.join(FILE))
}

pub struct Installed {
    pub root: PathBuf,
    registration: Registration,
}
pub fn installed_packages() -> io::Result<Option<hirsel_pkg::installed::InstalledPackages>> {
    Ok(Installed::discover(&compiler_executable()?)?
        .map(|install| hirsel_pkg::installed::InstalledPackages(install.cache())))
}
impl Installed {
    pub fn at(root: &Path) -> io::Result<Option<Self>> {
        Ok(Registration::read(root)?.map(|registration| Self {
            root: root.to_owned(),
            registration,
        }))
    }
    pub fn discover(executable: &Path) -> io::Result<Option<Self>> {
        Ok(Registration::discover(executable)?
            .map(|(root, registration)| Self { root, registration }))
    }
    /// An installed helper program under `libexec/hirsel`.
    pub fn libexec(&self, name: &str) -> PathBuf {
        self.root.join(install_layout::LIBEXEC).join(name)
    }
    pub fn cache(&self) -> PathBuf {
        self.root.join(install_layout::PACKAGES)
    }
    /// The package images this toolchain shipped (PKG §10), one store per
    /// image key.
    pub fn images(&self) -> PathBuf {
        self.cache().join("images")
    }
    /// The offline documentation sidecar directory (`share/hirsel/docs`).
    pub fn docs_dir(&self) -> PathBuf {
        self.root.join("share/hirsel/docs")
    }
    /// The signed offline documentation manifest (`share/hirsel/docs/manifest.v1`).
    pub fn docs_manifest(&self) -> PathBuf {
        self.docs_dir().join("manifest.v1")
    }

    pub fn runtimes(&self) -> impl Iterator<Item = (Flavour, &str, &Path)> {
        self.registration
            .runtimes
            .iter()
            .map(|((flavour, target), path)| (*flavour, target.as_str(), path.as_path()))
    }

    pub fn runtime(&self, target: &str, flavour: Flavour) -> Option<PathBuf> {
        self.registration
            .runtimes
            .get(&(flavour, target.to_owned()))
            .map(|path| self.root.join(path))
    }

    /// Refuse a registered runtime archive whose bytes no longer have the
    /// digest its registration recorded.
    pub fn check_registered_runtime(&self, target: &str, flavour: Flavour) -> io::Result<()> {
        if let Some(path) = self.runtime(target, flavour)
            && let Some(digest) = self.registered_runtime_digest(target, flavour)?
        {
            crate::tool_inputs::check_registered(&path, digest)?;
        }
        Ok(())
    }

    /// The digest named by the selected runtime's registration path.
    pub fn registered_runtime_digest(
        &self,
        target: &str,
        flavour: Flavour,
    ) -> io::Result<Option<ContentHash>> {
        let Some(path) = self
            .registration
            .runtimes
            .get(&(flavour, target.to_owned()))
        else {
            return Ok(None);
        };
        path.parent()
            .and_then(Path::file_name)
            .and_then(std::ffi::OsStr::to_str)
            .and_then(hirsel_core_ids::hex::decode_lower_32)
            .map(|digest| Some(ContentHash(digest)))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "installed runtime archive {} has no registered digest",
                        self.root.join(path).display()
                    ),
                )
            })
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
    pub fn product(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        name: &str,
    ) -> io::Result<Option<std::sync::Arc<CoreImage>>> {
        self.selected_product(compiler, name, None)
    }

    pub(crate) fn selected_product(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        name: &str,
        previous: Option<&std::sync::Arc<CoreImage>>,
    ) -> io::Result<Option<std::sync::Arc<CoreImage>>> {
        let Some(path) = self.registration.products.get(name) else {
            return Ok(None);
        };
        let directory = self.root.join(path);
        let image = CoreImage::open(compiler, &directory)?.ok_or_else(|| {
            io::Error::other(format!(
                "installed {name} product is missing or damaged: {}",
                directory.display()
            ))
        })?;
        let image = previous
            .filter(|prior| {
                prior.identity == image.identity && prior.store_root() == image.store_root()
            })
            .cloned()
            .unwrap_or(image);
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
    let _lock = profiles::lock(root)?;
    stage_product(root, name, image, runtimes, link, None)?
        .registration
        .write(root)
}

fn stage_product<'a>(
    root: &Path,
    name: &str,
    image: &CoreImage,
    runtimes: impl IntoIterator<Item = (Flavour, (&'a [u8], &'a str))>,
    link: Option<(&str, &Path)>,
    exec_helper: Option<(&[u8], &str)>,
) -> io::Result<Installed> {
    let root = crate::product::normalized(root);
    std::fs::create_dir_all(&root)?;
    let mut registration = Registration::read(&root)?.unwrap_or_default();
    let image_path = crate::product::normalized(&image.store_root());
    if let Some(previous) = registration.products.get(name) {
        for selections in registration.prepared.values_mut() {
            selections.retain(|s| &s.directory != previous || s.image == image.identity);
        }
    }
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
        let (_, staged) = file.into_parts();
        hirsel_durable_publish::durable_publish(&staged, &path)?;
        staged.keep()?;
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
    Ok(Installed { root, registration })
}
pub const DOCS_URL: &str = "https://hirsel.ai";
pub const REPOSITORY_URL: &str = "https://github.com/hirsel-lang/hirsel";

/// Full release or pre-release version of this toolchain (`running_version`).
pub fn version() -> io::Result<&'static str> {
    running_version().map(HirselVersion::as_str)
}

/// Canonical URL for a specification rule anchor matching this toolchain's release tag (or `main`).
pub fn spec_url(spec_file: &str, anchor: &str) -> io::Result<String> {
    Ok(spec_url_for(running_version()?, spec_file, anchor))
}

/// Canonical URL for a specification rule anchor, falling back to `main` when
/// invoked outside a named `hirsel` binary (for example, library unit tests).
pub fn spec_url_or_main(spec_file: &str, anchor: &str) -> String {
    match spec_url(spec_file, anchor) {
        Ok(url) => url,
        Err(_) => format!("{REPOSITORY_URL}/blob/main/{spec_file}#{anchor}"),
    }
}

pub(crate) fn spec_url_for(version: &HirselVersion, spec_file: &str, anchor: &str) -> String {
    let git_ref = if version.is_local() {
        "main".to_owned()
    } else {
        format!("v{version}")
    };
    format!("{REPOSITORY_URL}/blob/{git_ref}/{spec_file}#{anchor}")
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
pub fn environment(
    compiler: hirsel_core_ids::CompilerIdentity,
    executable: &Path,
    installed: Option<&Installed>,
    cache: &Path,
    target: &str,
    runtime: Option<&Path>,
    recording_runtime: Option<&Path>,
) -> io::Result<Environment> {
    let mut products = BTreeMap::new();
    for name in ["core", "std"] {
        let directory = PackageProduct::cache_directory(compiler, cache, name == "std")?;
        let image = if directory.is_dir() {
            CoreImage::open(compiler, &directory)?.map(|image| image.identity.to_string())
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
        version: version()?,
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

pub fn read_runtime_archive(path: &Path) -> io::Result<Vec<u8>> {
    std::fs::read(path).map_err(|error| {
        io::Error::other(format!(
            "failed to read runtime archive {}: {error}",
            path.display()
        ))
    })
}

/// Keep user-supplied archives in the runtime slot they implement.
pub fn check_runtime(path: &Path, bytes: &[u8], recording: bool) -> io::Result<()> {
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
pub fn archive_defines_symbol(bytes: &[u8], symbol: &[u8]) -> bool {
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
/// Cross-target overrides when a host compiler assembles an installation for
/// another architecture without executing foreign binaries.
#[derive(Clone, Copy, Default)]
pub struct InstallConsumer<'a> {
    pub compiler: Option<&'a Path>,
    pub llvm: Option<&'a Path>,
}

pub fn publish(
    compiler: hirsel_core_ids::CompilerIdentity,
    root: &Path,
    std: bool,
    runtimes: BTreeMap<Flavour, (&Path, &str)>,
    link_kit: Option<&Path>,
    meter: &mut Meter,
) -> io::Result<PackageProduct> {
    publish_product(
        compiler,
        root,
        std,
        runtimes,
        link_kit,
        None,
        InstallConsumer::default(),
        meter,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn publish_product(
    compiler: hirsel_core_ids::CompilerIdentity,
    root: &Path,
    std: bool,
    runtimes: BTreeMap<Flavour, (&Path, &str)>,
    link_kit: Option<&Path>,
    exec_helper: Option<&Path>,
    consumer: InstallConsumer<'_>,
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
    let _lock = profiles::lock(&root)?;
    // Refuse an incompatible registration before replacing the installed compiler.
    Registration::read(&root)?;
    std::fs::create_dir_all(&root)?;
    install_executable(&root, consumer.compiler)?;
    let cache = root.join(install_layout::PACKAGES);
    let product = if std {
        PackageProduct::bundled_std(compiler, &cache, meter)?
    } else {
        PackageProduct::bundled(compiler, &cache, meter)?
    };
    let link = match kit {
        Some((target, kit)) => {
            let library = match consumer.llvm {
                Some(path) => path,
                None => hirsel_llvm_lazy::llvm_library().map_err(|error| {
                    io::Error::other(format!("cannot install the LLVM engine: {error}"))
                })?,
            };
            let linker = hirsel_host_tools::installation_linker(kit, library)?;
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
    let mut installed = stage_product(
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
            let prepared = prebuild(compiler, &product.image, target, &archive, recipe, meter)?;
            let digest = prepared.publish(&root)?;
            installed.registration.select(
                target,
                PreparedSelection {
                    directory: installed.registration.products["std"].clone(),
                    image: product.image.identity,
                    record: digest,
                },
            );
        }
    }
    if std && let Some(target) = executable {
        prebuild_release(compiler, &product.image, target, consumer.llvm, meter)?;
    }
    installed.registration.write(&root)?;
    Ok(product)
}

/// Lower the release std of a std product's image for release builds on
/// `target`, with every part's machine code, into the image's store, where
/// every release build over the image finds it.
pub fn prebuild_release(
    compiler: hirsel_core_ids::CompilerIdentity,
    image: &CoreImage,
    target: &str,
    consumer_llvm: Option<&Path>,
    meter: &mut Meter,
) -> io::Result<()> {
    // The walk decodes every std body into the image it reads. An image of
    // the prebuild's own leaves with the check, before the optimiser runs.
    let image = CoreImage::open(compiler, &image.store_root())?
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
    let product = crate::Driver::new(compiler).check(request, meter)?;
    let prebuild = |stop| io::Error::other(format!("prebuilding the release std: {stop}"));
    let side = product.prebuilt_std(target).map_err(prebuild)?;
    drop(product);
    side.lower(consumer_llvm).map_err(prebuild)?;
    meter.finish("std product/release prebuild");
    Ok(())
}

fn prebuild(
    compiler: hirsel_core_ids::CompilerIdentity,
    image: &std::sync::Arc<CoreImage>,
    target: &str,
    archive: &Path,
    recipe: PathBuf,
    meter: &mut Meter,
) -> io::Result<PreparedLibrary> {
    let scratch = tempfile::tempdir()?;
    let request = crate::CheckRequest {
        manifest: None,
        inputs: crate::CorpusManifest {
            core: image.directory()?.inputs.core.clone(),
            packages: vec![],
        },
        store: scratch.path().join("request"),
        library: crate::LibraryInput::Image(image.clone()),
        entry: None,
    };
    let product = crate::Driver::new(compiler).check(request, meter)?;
    let (_, prepared) = product
        .prepare_library(
            target.to_owned(),
            archive.to_owned(),
            crate::native::Link::Installed(recipe),
            &scratch.path().join("prebuild"),
        )
        .map_err(|stop| io::Error::other(format!("prebuilding the installed std: {stop}")))?;
    meter.finish("install/prebuild");
    Ok(prepared)
}

/// Copy this compiler (or an explicit cross-target compiler executable) into
/// the prefix, made ready by the host to load its shipped libraries from there,
/// including when an installer puts it in the prefix's `bin/`.
fn install_executable(root: &Path, consumer_compiler: Option<&Path>) -> io::Result<()> {
    let source = match consumer_compiler {
        Some(path) => path.to_owned(),
        None => compiler_executable()?,
    };
    let bytes = hirsel_host_tools::installed_executable(std::fs::read(&source)?, &source)?;
    install_file(&bytes, &root.join(EXECUTABLE), 0o755)
}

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
        let (mut search, needed) = hirsel_host_tools::loaded_libraries(&bytes, origin)?;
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

#[cfg(test)]
#[test]
fn spec_url_names_the_release_tag_or_main() {
    let url = |release| {
        spec_url_for(
            &HirselVersion::from_release(release).unwrap(),
            "docs/spec/resolution.md",
            "lang-7",
        )
    };
    assert_eq!(
        url(None),
        "https://github.com/hirsel-lang/hirsel/blob/main/docs/spec/resolution.md#lang-7"
    );
    assert_eq!(
        url(Some("v0.0.0-local")),
        "https://github.com/hirsel-lang/hirsel/blob/main/docs/spec/resolution.md#lang-7"
    );
    assert_eq!(
        url(Some("v0.2.0-pre")),
        "https://github.com/hirsel-lang/hirsel/blob/v0.2.0-pre/docs/spec/resolution.md#lang-7"
    );
    assert_eq!(
        url(Some("0.2.0")),
        "https://github.com/hirsel-lang/hirsel/blob/v0.2.0/docs/spec/resolution.md#lang-7"
    );
}

#[cfg(test)]
#[test]
fn install_executable_uses_explicit_consumer_compiler() {
    // Minimal 64-bit little-endian AArch64 ELF (EM_AARCH64 = 183) with a
    // .dynstr section holding a placeholder DT_RPATH and a .dynamic section
    // pointing at it. Proves cross-arch installation never executes the binary.
    let mut elf = vec![0u8; 0x300];
    elf[0..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2; // ELFCLASS64
    elf[5] = 1; // ELFDATA2LSB
    elf[6] = 1; // EV_CURRENT
    elf[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
    elf[18..20].copy_from_slice(&183u16.to_le_bytes()); // EM_AARCH64
    elf[20..24].copy_from_slice(&1u32.to_le_bytes()); // EV_CURRENT
    elf[40..48].copy_from_slice(&0x100u64.to_le_bytes()); // e_shoff
    elf[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
    elf[58..60].copy_from_slice(&64u16.to_le_bytes()); // e_shentsize
    elf[60..62].copy_from_slice(&3u16.to_le_bytes()); // e_shnum
    elf[62..64].copy_from_slice(&1u16.to_le_bytes()); // e_shstrndx

    let rpath_off = 0x201usize;
    let placeholder = b"/placeholder/rpath/for/cross/install";
    elf[rpath_off..rpath_off + placeholder.len()].copy_from_slice(placeholder);

    elf[0x280..0x288].copy_from_slice(&15u64.to_le_bytes()); // DT_RPATH
    elf[0x288..0x290].copy_from_slice(&1u64.to_le_bytes());

    let s1 = 0x140usize;
    elf[s1 + 4..s1 + 8].copy_from_slice(&3u32.to_le_bytes()); // SHT_STRTAB
    elf[s1 + 24..s1 + 32].copy_from_slice(&0x200u64.to_le_bytes());
    elf[s1 + 32..s1 + 40].copy_from_slice(&0x80u64.to_le_bytes());

    let s2 = 0x180usize;
    elf[s2 + 4..s2 + 8].copy_from_slice(&6u32.to_le_bytes()); // SHT_DYNAMIC
    elf[s2 + 24..s2 + 32].copy_from_slice(&0x280u64.to_le_bytes());
    elf[s2 + 32..s2 + 40].copy_from_slice(&0x20u64.to_le_bytes());
    elf[s2 + 40..s2 + 44].copy_from_slice(&1u32.to_le_bytes());
    elf[s2 + 56..s2 + 64].copy_from_slice(&16u64.to_le_bytes());

    let dir = tempfile::tempdir().unwrap();
    let foreign = dir.path().join("hirsel-aarch64");
    let prefix = dir.path().join("prefix");
    std::fs::write(&foreign, &elf).unwrap();
    std::fs::create_dir_all(&prefix).unwrap();

    install_executable(&prefix, Some(&foreign)).unwrap();
    let installed = std::fs::read(prefix.join(EXECUTABLE)).unwrap();
    assert_eq!(u16::from_le_bytes([installed[18], installed[19]]), 183);
    match crate::host::HOST_TARGET.os() {
        hirsel_core_layout::Os::Linux => {
            let expected = b"$ORIGIN/lib:$ORIGIN/../lib";
            assert_eq!(&installed[rpath_off..rpath_off + expected.len()], expected);
            assert!(
                installed[rpath_off + expected.len()..rpath_off + placeholder.len()]
                    .iter()
                    .all(|&b| b == 0)
            );
        }
        hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => {}
    }
}
