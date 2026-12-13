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
        let image_dir = root.join(&directory);
        // The verification walk needs a complete image, but each target selects
        // the same inputs. Keep its body packs out of the installation.
        let scratch = tempfile::tempdir()?;
        input.set_store(scratch.path().to_owned());
        let image_id = match Driver::new(compiler).produce_package_on_disk(
            input,
            &mut Meter::new(false),
            true,
            stamp,
        )? {
            Ok(identity) => identity,
            Err(checked) => {
                return Err(io::Error::other(format!(
                    "library selection refused: {:?}, {:?}, {:?}",
                    checked.diagnostics.first(),
                    checked.incomplete.first(),
                    checked.resources.first(),
                )));
            }
        };
        // Reopen the published image so the walk decodes bodies in bounded
        // batches instead of retaining every checked file and body in RAM.
        let image = CoreImage::open(compiler, scratch.path())?
            .filter(|image| image.identity == image_id)
            .ok_or_else(|| io::Error::other("prepared library image cannot be reopened"))?;
        let check_scratch = tempfile::tempdir()?;
        let check_request = CheckRequest {
            manifest: None,
            inputs: crate::CorpusManifest {
                core: image.directory()?.inputs.core.clone(),
                packages: vec![],
            },
            store: check_scratch.path().join("request"),
            library: crate::LibraryInput::Image(std::sync::Arc::clone(&image)),
            entry: None,
        };
        let checked = Driver::new(compiler).check(check_request, &mut Meter::new(false))?;
        drop(check_scratch);
        let mut library = PreparedLibrary::with_store(compiler.0, image_id, triple, &root);
        let mut resolver = hirsel_core_materialize::Resolver::default();
        let mut verified = BTreeSet::new();
        let image_directory = image.directory()?;
        let definitions: Vec<_> = image_directory
            .definitions
            .iter()
            .map(|(path, &record)| (path.clone(), record))
            .collect();
        let definition_paths: Vec<_> = definitions.iter().map(|(path, _)| path.clone()).collect();
        let sources = checked.native_sources(&definition_paths)?;
        let positions = sources.positions();
        let mut reader = checked.prebuild_batch(&image);
        // Roots share most of their closures. Each instance is materialised by the
        // first walk that reaches it; later walks read its dependencies from here.
        let mut walked = BTreeMap::<Identity, Option<Walked>>::new();
        let mut failed = None;
        for (definition, record) in &definitions {
            let body = image.read_body(&image_directory, definition, *record)?;
            if body.check.function.is_none() || body.check.template.is_some() {
                continue;
            }
            drop(body);
            let root_id = Identity::plain(definition.clone());
            if verified.contains(&root_id) {
                continue;
            }
            let reached = crate::instance_walk::collect_instances(
                [root_id],
                crate::InstanceLimit::fixed(crate::native::DEFAULT_INSTANCE_LIMIT),
                |id| {
                    let stopped = || InstanceStop::Incomplete {
                        definition: id.definition.clone(),
                        message: String::new(),
                    };
                    if let Some(known) = walked.get(id) {
                        return known.as_ref().map(|w| w.reads.clone()).ok_or_else(stopped);
                    }
                    if walked.len().is_multiple_of(64) {
                        reader = checked.prebuild_batch(&image);
                    }
                    let mut set = InstanceSet::compact().for_target(Some(target));
                    let step = reader.instance_step(
                        id,
                        crate::InstanceLimit::fixed(crate::native::DEFAULT_INSTANCE_LIMIT),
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
                    let unit = Some((instance.code.shared(), annex));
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
        image.publish_prepared_inputs(&image_dir)?;
        drop(positions);
        drop((
            library,
            walked,
            resolver,
            verified,
            sources,
            definitions,
            definition_paths,
            reader,
            image_directory,
        ));
        crate::store::packs::settle::settle_packs();
        crate::working_sets::release_unused_pages();
        // A packed dependency partition needs the ELF per-symbol object cuts.
        let packed_partitions = match target {
            Target::X86_64Linux => true,
            Target::Aarch64Linux
            | Target::Aarch64Darwin
            | Target::Aarch64Ios
            | Target::Aarch64IosSim => false,
        };
        if packed_partitions
            && roots
                .iter()
                .any(|id| id.major == 1 && matches!(id.name.as_str(), "runner" | "store"))
        {
            let llvm = hirsel_llvm_lazy::llvm_library().map_err(io::Error::other)?;
            let consumer = root
                .join("lib")
                .join(llvm.file_name().expect("LLVM library filename"));
            let side = checked
                .prebuild_batch(&image)
                .prebuilt_packed_library(target, &image_dir)
                .map_err(io::Error::other)?;
            drop((checked, image));
            crate::store::packs::settle::settle_packs();
            crate::working_sets::release_unused_pages();
            side.lower(Some(&consumer)).map_err(io::Error::other)?;
            crate::store::packs::settle::settle_packs();
            crate::working_sets::release_unused_pages();
        } else {
            drop((checked, image));
        }
        installed.registration.select(
            triple,
            PreparedSelection {
                image: image_id,
                record,
                directory,
            },
        );
        installed.registration.write(&root)?;
        Ok(record)
    }

    pub(crate) fn packed_library_directories(
        &self,
        target: &str,
        prepared: &[ContentHash],
    ) -> Vec<PathBuf> {
        self.registration
            .prepared
            .get(target)
            .into_iter()
            .flatten()
            .filter(|row| prepared.binary_search(&row.record).is_ok())
            .map(|row| self.root.join(&row.directory))
            .collect()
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
            crate::store::packs::settle::settle_packs();
            crate::working_sets::release_unused_pages();
            // Publish the proofs with the shipped libraries, before any application
            // is selected. Each plain runtime has its own target's CoreIR.
            for (flavour, target, _) in self.runtimes() {
                if flavour == Flavour::PLAIN {
                    Self::prepare_libraries(compiler, &self.root, target, None, &[])?;
                    crate::store::packs::settle::settle_packs();
                    crate::working_sets::release_unused_pages();
                }
            }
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
