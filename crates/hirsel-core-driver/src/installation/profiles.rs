//! Host installation of a closed selection of toolchain libraries.
use super::*;
use crate::image::ImageInput;
use crate::instances::{InstanceSet, InstanceStop};
use crate::{CheckRequest, Driver};
use hirsel_config_schema::install_layout;
use hirsel_core_ir::Identity;
use hirsel_pkg::package_content::{Id, toolchain_major};
use std::collections::BTreeSet;
use std::fs::File;

pub(super) fn lock(root: &Path) -> io::Result<File> {
    std::fs::create_dir_all(root)?;
    let directory = File::open(root)?;
    directory.lock()?;
    Ok(directory)
}

/// One materialised instance: what it reads, and its body and annex until verified.
struct Walked {
    reads: Vec<Identity>,
    unit: Option<(std::sync::Arc<[u8]>, Vec<u8>)>,
}

impl Installed {
    /// Prepare a host-selected library tree and installed toolchain archives; no
    /// application sources, entry, grants, or requests take part in this installation.
    pub fn prepare_libraries(
        compiler: hirsel_core_ids::CompilerIdentity,
        root: &Path,
        triple: &str,
        sources: Option<&Path>,
        packages: &[String],
    ) -> io::Result<ContentHash> {
        let root = crate::product::normalized(root);
        let _lock = lock(&root)?;
        let mut installed = Self::at(&root)?
            .ok_or_else(|| io::Error::other("prepare-libraries requires an installed prefix"))?;
        let target = Target::from_triple(triple)
            .ok_or_else(|| io::Error::other(format!("unsupported library target {triple}")))?;
        let archive = installed
            .runtime(triple, Flavour::PLAIN)
            .ok_or_else(|| io::Error::other("no registered runtime for the library target"))?;
        if !archive.is_file() {
            return Err(io::Error::other("registered runtime is missing"));
        }
        let cache = installed.cache();
        let mut request = CheckRequest::library_request(sources, &cache)?;
        let roots = if packages.is_empty() {
            hirsel_bundled::TOOLCHAIN
                .iter()
                .map(|&((name, major), _)| Id {
                    name: name.into(),
                    major,
                })
                .filter(|id| {
                    cache
                        .join(format!("{}-{}.hpkg", id.name, id.major))
                        .is_file()
                })
                .collect::<BTreeSet<_>>()
        } else {
            packages
                .iter()
                .map(|name| {
                    let major = toolchain_major(name).ok_or_else(|| {
                        io::Error::other(format!("unknown toolchain library {name}"))
                    })?;
                    Ok(Id {
                        name: name.clone(),
                        major,
                    })
                })
                .collect::<io::Result<BTreeSet<_>>>()?
        };
        request.inputs.packages.extend(
            hirsel_pkg::package_dir::PackageDir::toolchain_dependencies(&roots, || {
                Ok(Some(hirsel_pkg::installed::InstalledPackages(
                    cache.clone(),
                )))
            })?,
        );
        if sources.is_none() {
            let std = installed
                .product(compiler, "std")?
                .ok_or_else(|| io::Error::other("installed std product missing"))?;
            request.capture_sources()?;
            request.inputs.normalise(None);
            if !request.includes_packages(&std)? {
                return Err(io::Error::other(
                    "installed std differs from compiler libraries",
                ));
            }
        }
        let mut input = ImageInput::prepare(request, true)?;
        let stamp = input.digest()?;
        let directory = Path::new(install_layout::PACKAGES)
            .join("library-inputs")
            .join(compiler.0.to_string())
            .join(stamp.to_string());
        input.set_store(root.join(&directory));
        let (checked, image) =
            Driver::new(compiler).produce_package(input, &mut Meter::new(false), true, stamp)?;
        let image = image.ok_or_else(|| {
            io::Error::other(format!(
                "library selection refused: {:?}, {:?}, {:?}",
                checked.diagnostics.first(),
                checked.incomplete.first(),
                checked.resources.first(),
            ))
        })?;
        let mut library = PreparedLibrary::new(compiler.0, image.identity, triple);
        let mut resolver = hirsel_core_materialize::Resolver::default();
        let mut verified = BTreeSet::new();
        let definitions: Vec<_> = image.directory()?.definitions.keys().cloned().collect();
        let sources = checked.native_sources(&definitions)?;
        let positions = sources.positions();
        // Roots share most of their closures. Each instance is materialised by the
        // first walk that reaches it; later walks read its dependencies from here.
        let mut walked = BTreeMap::<Identity, Option<Walked>>::new();
        let mut failed = None;
        for definition in &definitions {
            let body = checked.demand_body(definition)?;
            if body.check.function.is_none() || body.check.template.is_some() {
                continue;
            }
            let root_id = Identity::plain(definition.clone());
            if verified.contains(&root_id) {
                continue;
            }
            let reached = crate::instance_walk::collect_instances(
                [root_id],
                crate::native::DEFAULT_INSTANCE_LIMIT,
                |id| {
                    let stopped = || InstanceStop::Incomplete {
                        definition: id.definition.clone(),
                        message: String::new(),
                    };
                    if let Some(known) = walked.get(id) {
                        return known.as_ref().map(|w| w.reads.clone()).ok_or_else(stopped);
                    }
                    let mut set = InstanceSet::default().for_target(Some(target));
                    let step = checked.instance_step(
                        id,
                        crate::native::DEFAULT_INSTANCE_LIMIT,
                        &mut set,
                        None,
                        &mut resolver,
                    );
                    let reads = match step {
                        Ok(reads) => reads,
                        Err(
                            stop @ (InstanceStop::Incomplete { .. } | InstanceStop::Unsupported(_)),
                        ) => {
                            walked.insert(id.clone(), None);
                            return Err(stop);
                        }
                        Err(stop) => return Err(stop),
                    };
                    let instance = set.get(id);
                    let annex = match instance.annex(&positions) {
                        Ok(annex) => annex.encode(),
                        Err(error) => {
                            failed = Some(error);
                            return Err(InstanceStop::OutsideReached(id.definition.clone()));
                        }
                    };
                    let unit = Some((instance.code.clone(), annex));
                    walked.insert(
                        id.clone(),
                        Some(Walked {
                            reads: reads.clone(),
                            unit,
                        }),
                    );
                    Ok(reads)
                },
            );
            if let Some(error) = failed.take() {
                return Err(error);
            }
            let reached = match reached {
                Ok(ids) => ids,
                Err(InstanceStop::Incomplete { .. } | InstanceStop::Unsupported(_)) => continue,
                Err(stop) => return Err(io::Error::other(stop.to_string())),
            };
            for identity in reached {
                let unit = walked
                    .get_mut(&identity)
                    .and_then(Option::as_mut)
                    .and_then(|w| w.unit.take());
                if let Some((code, annex)) = unit {
                    library
                        .verify_unit(&code, annex)
                        .map_err(io::Error::other)?;
                    verified.insert(identity);
                }
            }
        }
        let record = library.publish(&root)?;
        installed.registration.select(
            triple,
            PreparedSelection {
                image: image.identity,
                record,
                directory,
            },
        );
        installed.registration.write(&root)?;
        Ok(record)
    }
}

impl Driver {
    pub(crate) fn take_prepared_library(
        &mut self,
        image: Option<&CoreImage>,
    ) -> Option<ContentHash> {
        self.prepared_image
            .take()
            .or_else(|| image.map(|i| i.identity))
    }

    /// Prefer the largest registered input set matching this request's captured
    /// packages. The application checker retains its own sources and authority.
    pub fn select_prepared_library(
        &mut self,
        install: &Installed,
        target: &str,
        request: &mut CheckRequest,
    ) -> io::Result<()> {
        self.prepared_image = None;
        request.inputs.normalise(request.manifest.as_deref());
        let mut selected = None;
        for row in install
            .registration
            .prepared
            .get(target)
            .into_iter()
            .flatten()
        {
            let image = CoreImage::open(self.compiler, &install.root.join(&row.directory))?
                .filter(|image| image.identity == row.image)
                .ok_or_else(|| {
                    io::Error::other("registered prepared library image missing or damaged")
                })?;
            let rank = (image.directory()?.inputs.packages.len(), row.image);
            if selected.is_none_or(|previous| rank > previous)
                && request.includes_packages(&image)?
            {
                selected = Some(rank);
            }
        }
        self.prepared_image = selected.map(|(_, image)| image);
        Ok(())
    }
}

impl Installed {
    /// Check every toolchain package this installation holds and write its
    /// package image into [`Installed::images`] (PKG §10). The toolchain
    /// build runs this once, with the compiler it installs; `scratch` holds
    /// the checks' own stores.
    pub fn produce_images(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        scratch: &Path,
        meter: &mut Meter,
    ) -> io::Result<()> {
        let archives = self.cache();
        let held = hirsel_bundled::TOOLCHAIN
            .iter()
            .map(|&((name, major), _)| Id {
                name: name.into(),
                major,
            })
            .filter(|id| {
                archives
                    .join(format!("{}-{}.hpkg", id.name, id.major))
                    .is_file()
            })
            .collect::<Vec<_>>();
        if !held.is_empty() {
            self.archive_image(compiler, scratch, &held, meter)?;
        }
        Ok(())
    }

    pub(super) fn archive_image(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        scratch: &Path,
        held: &[Id],
        meter: &mut Meter,
    ) -> io::Result<std::sync::Arc<CoreImage>> {
        let packages = hirsel_pkg::package_dir::PackageDir::toolchain_dependencies(held, || {
            Ok(Some(hirsel_pkg::installed::InstalledPackages(self.cache())))
        })?;
        self.package_image(compiler, scratch, packages, meter)
    }

    pub(super) fn package_image(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        scratch: &Path,
        packages: Vec<crate::PackageManifest>,
        meter: &mut Meter,
    ) -> io::Result<std::sync::Arc<CoreImage>> {
        let std = self.product(compiler, "std")?.ok_or_else(|| {
            io::Error::other("toolchain images require the installed std product")
        })?;
        if packages.is_empty() {
            return Ok(std);
        }
        let mut request = CheckRequest::library_request(None, scratch)?;
        request.inputs.packages.extend(packages);
        if !request.use_image(std)? {
            return Err(io::Error::other(
                "installed std product does not match the bundled libraries",
            ));
        }
        let stores = crate::image::ImageStores {
            checked: &[],
            produced: &self.images(),
        };
        // No package of the request is its head: every toolchain package is imaged.
        crate::image::use_package_images(compiler, &mut request, None, &stores, None, meter)?
            .ok_or_else(|| io::Error::other("an installed toolchain package does not check"))?;
        request
            .library
            .image()
            .ok_or_else(|| io::Error::other("missing composed library image"))
    }
}
