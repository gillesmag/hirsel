//! A package's checked image is a toolchain input, not a user-build computation.
//! The bundled source identity is fixed when Cargo/Buck constructs the toolchain.
use super::*;
use crate::image::ImageInput;
use hirsel_bundled::LibrarySource;
use hirsel_core_resolve::ModuleSource;

/// The ordinary package-image mechanism accepts core today and core+std unchanged.
/// Explicit source manifests use their content digest; bundled core has a build-time
/// digest and needs no source scan at process startup.
pub struct PackageProduct {
    pub image: Arc<CoreImage>,
    pub rebuilt: bool,
}
impl PackageProduct {
    pub fn bundled_digest() -> ContentHash {
        ContentHash(hirsel_bundled::DIGEST)
    }
    pub fn bundled_manifest(root: &Path) -> PackageManifest {
        Self::manifest(root, "core", hirsel_bundled::SOURCES, vec![])
    }
    pub fn bundled_std_manifest(root: &Path) -> PackageManifest {
        Self::manifest(
            root,
            "std",
            hirsel_bundled::STD_SOURCES,
            vec![package("core")],
        )
    }
    fn manifest(
        root: &Path,
        name: &str,
        sources: &[LibrarySource],
        dependencies: Vec<PackageId>,
    ) -> PackageManifest {
        PackageManifest {
            comptime: if name == "std" {
                hirsel_bundled::STD_COMPTIME
            } else {
                Default::default()
            },
            namespace: None,
            package: package(name),
            dependencies,
            sources: sources
                .iter()
                .map(|&(file, module, text)| ModuleSource {
                    package_path: Some(file.to_owned()),
                    foreign: None,
                    captured: Some(hirsel_core_resolve::CapturedSource {
                        bytes: bytes::Bytes::copy_from_slice(text.as_bytes()),
                        name: None,
                        on_disk: false,
                        test: false,
                    }),
                    file: root.join(file),
                    modules: module.split('/').map(str::to_owned).collect(),
                    signatures: true,
                })
                .collect(),
            toolchain: false,
        }
    }
    pub fn bundled_std_digest() -> ContentHash {
        ContentHash(hirsel_bundled::STD_DIGEST)
    }
    /// Selected directory for the compiled toolchain and bundled source identity.
    pub fn cache_directory(
        compiler: hirsel_core_ids::CompilerIdentity,
        root: &Path,
        std: bool,
    ) -> io::Result<PathBuf> {
        cache_path(
            compiler,
            root,
            if std {
                Self::bundled_std_digest()
            } else {
                Self::bundled_digest()
            },
        )
    }
    pub fn bundled(
        compiler: hirsel_core_ids::CompilerIdentity,
        root: &Path,
        meter: &mut Meter,
    ) -> io::Result<Self> {
        Self::bundled_libraries(compiler, root, meter, None)
    }
    pub fn bundled_std(
        compiler: hirsel_core_ids::CompilerIdentity,
        root: &Path,
        meter: &mut Meter,
    ) -> io::Result<Self> {
        Self::bundled_libraries(compiler, root, meter, Some(hirsel_bundled::STD_SOURCES))
    }
    fn bundled_libraries(
        compiler: hirsel_core_ids::CompilerIdentity,
        root: &Path,
        meter: &mut Meter,
        std: Option<&[LibrarySource]>,
    ) -> io::Result<Self> {
        let digest = match std {
            None => Self::bundled_digest(),
            Some(texts) if texts.len() == hirsel_bundled::STD_SOURCES.len() => {
                Self::bundled_std_digest()
            }
            Some(texts) => ContentHash::of_parts(
                "hirsel.bundled-std-selection.v2",
                [
                    &Self::bundled_std_digest().0[..],
                    &encode(&texts.iter().map(|&(file, _, _)| file).collect::<Vec<_>>())?[..],
                ],
            ),
        };
        let directory = cache_path(compiler, root, digest)?;
        // Held from the lookup until the product is written (`collect::pin`).
        let _held = crate::store::collect::pin(&directory)?;
        if let Some(image) = CoreImage::open(compiler, &directory)?
            && image.source_stamp == digest
        {
            meter.finish("package product load");
            return Ok(Self {
                image,
                rebuilt: false,
            });
        }
        meter.finish("package product lookup");
        let mut packages = vec![];
        let mut selected = vec![("core", hirsel_bundled::SOURCES, vec![])];
        if let Some(texts) = std {
            selected.push(("std", texts, vec![package("core")]));
        }
        for (name, texts, dependencies) in selected {
            let sources = directory.join("sources").join(name);
            for &(file, _, text) in texts {
                use std::io::Write;
                let path = sources.join(file);
                let parent = path
                    .parent()
                    .expect("a bundled source has a parent directory");
                std::fs::create_dir_all(parent)?;
                let mut file = tempfile::NamedTempFile::new_in(parent)?;
                file.write_all(text.as_bytes())?;
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a build-cache copy: the product compiles from the captured bytes and reopens without reading it, so a torn copy is trusted by no reader"
                )]
                file.persist(&path)?;
            }
            packages.push(Self::manifest(&sources, name, texts, dependencies));
        }
        let built = Self::produce(
            compiler,
            ImageInput::prepare(
                Self::request(
                    CorpusManifest {
                        core: package("core"),
                        packages,
                    },
                    directory.clone(),
                ),
                true,
            )?,
            meter,
            digest,
        )?;
        crate::store::collect::commit_entry(&directory)?;
        Ok(built)
    }
    /// Source-owned package producers use this explicit identity once per package
    /// revision. The installed consumer passes only the resulting cache key/image.
    pub fn sources(
        compiler: hirsel_core_ids::CompilerIdentity,
        inputs: CorpusManifest,
        root: &Path,
        meter: &mut Meter,
    ) -> io::Result<Self> {
        Self::source_request(
            compiler,
            Self::request(inputs, root.to_owned()),
            root,
            meter,
        )
    }
    fn source_request(
        compiler: hirsel_core_ids::CompilerIdentity,
        request: CheckRequest,
        root: &Path,
        meter: &mut Meter,
    ) -> io::Result<Self> {
        let mut input = ImageInput::prepare(request, false)?;
        let digest = input.digest()?;
        let directory = cache_path(compiler, root, digest)?;
        let _held = crate::store::collect::pin(&directory)?;
        if let Some(image) = CoreImage::open(compiler, &directory)?
            && image.source_stamp == digest
        {
            meter.finish("package product load");
            return Ok(Self {
                image,
                rebuilt: false,
            });
        }
        meter.finish("package product lookup");
        input.set_store(directory.clone());
        let built = Self::produce(compiler, input, meter, digest)?;
        crate::store::collect::commit_entry(&directory)?;
        Ok(built)
    }
    fn request(inputs: CorpusManifest, store: PathBuf) -> CheckRequest {
        CheckRequest {
            manifest: None,
            inputs,
            store,
            library: LibraryInput::Sources,
            entry: None,
        }
    }
    fn produce(
        compiler: hirsel_core_ids::CompilerIdentity,
        input: ImageInput,
        meter: &mut Meter,
        source_stamp: ContentHash,
    ) -> io::Result<Self> {
        let (checked, image) =
            Driver::new(compiler).produce_package(input, meter, false, source_stamp)?;
        let image = image.ok_or_else(|| {
            let error = io::Error::other(format!(
                "package product incomplete: {} refusals, {} gaps; first: {}",
                checked.diagnostics.len(),
                checked.incomplete.len(),
                checked
                    .diagnostics
                    .first()
                    .map(|d| d.message.as_str())
                    .or_else(|| checked.resources.first().map(|r| r.message.as_str()))
                    .or_else(|| checked.incomplete.first().map(|g| g.message.as_str()))
                    .unwrap_or("unavailable")
            ));
            crate::checked::RejectedCheck::with_product(checked, error)
        })?;
        Ok(Self {
            image,
            rebuilt: true,
        })
    }
}
fn cache_path(
    compiler: hirsel_core_ids::CompilerIdentity,
    root: &Path,
    sources: ContentHash,
) -> io::Result<PathBuf> {
    let identity =
        ContentHash::of_parts("hirsel.package-product.v1", [&compiler.0.0[..], &sources.0]);
    Ok(root.join(identity.to_string()))
}
pub enum ProductLibraries {
    Core,
    BundledStd,
    SourceTree,
}

impl Driver {
    pub fn check_with_product(
        &mut self,
        request: CheckRequest,
        root: &Path,
        meter: &mut Meter,
    ) -> io::Result<Arc<CheckProduct>> {
        self.check_package_product(
            request,
            root,
            meter,
            (false, ProductLibraries::BundledStd),
            None,
        )?
        .product()
    }
    pub fn check_reachable_with_product(
        &mut self,
        request: CheckRequest,
        root: &Path,
        meter: &mut Meter,
    ) -> io::Result<Arc<CheckProduct>> {
        self.check_package_product(
            request,
            root,
            meter,
            (true, ProductLibraries::BundledStd),
            None,
        )?
        .product()
    }
    pub fn check_with_core_product(
        &mut self,
        request: CheckRequest,
        root: &Path,
        meter: &mut Meter,
    ) -> io::Result<Arc<CheckProduct>> {
        self.check_package_product(request, root, meter, (false, ProductLibraries::Core), None)?
            .product()
    }
    pub fn check_reachable_with_core_product(
        &mut self,
        request: CheckRequest,
        root: &Path,
        meter: &mut Meter,
    ) -> io::Result<Arc<CheckProduct>> {
        self.check_package_product(request, root, meter, (true, ProductLibraries::Core), None)?
            .product()
    }
    /// Prepare the compiler's library input for an ordinary or multi-export check.
    pub fn prepare_package_product(
        compiler: hirsel_core_ids::CompilerIdentity,
        mut request: CheckRequest,
        root: &Path,
        meter: &mut Meter,
        (reachable, libraries): (bool, ProductLibraries),
    ) -> io::Result<CheckRequest> {
        if reachable && let LibraryInput::Image(image) = &request.library {
            request.library = LibraryInput::ReachableImage(Arc::clone(image));
        }
        if !matches!(request.library, LibraryInput::Sources) {
            return Ok(request);
        }
        let Some(core) = request
            .inputs
            .packages
            .iter()
            .find(|p| p.package == request.inputs.core)
        else {
            return Ok(request);
        };
        let source_tree = matches!(libraries, ProductLibraries::SourceTree);
        let is_bundled = !source_tree && matches_bundle(core, "core", hirsel_bundled::SOURCES, &[]);
        let std_package = package("std");
        let std = request
            .inputs
            .packages
            .iter()
            .find(|p| p.package == std_package);
        let standard = if is_bundled && matches!(libraries, ProductLibraries::BundledStd) {
            std.and_then(|manifest| bundled_std_selection(manifest, hirsel_bundled::STD_SOURCES))
        } else {
            None
        };
        // std from source shares core's image, so core templates see std's codec hooks.
        let source_std = std.filter(|_| standard.is_none());
        let image_has_std = standard.is_some() || source_std.is_some();
        let product = if let Some(texts) = standard {
            PackageProduct::bundled_libraries(compiler, root, meter, Some(&texts))?
        } else if is_bundled && source_std.is_none() {
            PackageProduct::bundled(compiler, root, meter)?
        } else {
            let mut packages = vec![core.clone()];
            packages.extend(source_std.cloned());
            let inputs = CorpusManifest {
                core: request.inputs.core.clone(),
                packages,
            };
            let mut library = PackageProduct::request(inputs, root.to_owned());
            library.manifest.clone_from(&request.manifest);
            PackageProduct::source_request(compiler, library, root, meter)?
        };
        request.inputs.packages.retain(|p| {
            p.package != request.inputs.core && !(image_has_std && p.package == std_package)
        });
        request.library = if reachable {
            LibraryInput::ReachableImage(product.image)
        } else {
            LibraryInput::Image(product.image)
        };
        Ok(request)
    }
}

// An explicit manifest may select fewer installed modules than the current
// toolchain publishes. Its image must preserve that namespace, not add names.
fn bundled_std_selection(
    input: &PackageManifest,
    inventory: &[LibrarySource],
) -> Option<Vec<LibrarySource>> {
    if input.package != package("std")
        || input.dependencies != [package("core")]
        || input.comptime != hirsel_bundled::STD_COMPTIME
    {
        return None;
    }
    let mut selected = Vec::with_capacity(input.sources.len());
    let mut bytes = Vec::new();
    for source in &input.sources {
        if !source.signatures || source.foreign.is_some() {
            return None;
        }
        let path = source.package_path.as_deref()?;
        let at = inventory
            .binary_search_by_key(&path, |&(file, _, _)| file)
            .ok()?;
        let expected = inventory[at];
        if source
            .modules
            .iter()
            .map(String::as_str)
            .ne(expected.1.split('/'))
            || !matches_source(source, expected.2, &mut bytes)
        {
            return None;
        }
        selected.push(expected);
    }
    selected.sort_unstable_by_key(|&(file, _, _)| file);
    if selected.windows(2).any(|w| w[0].0 == w[1].0) {
        return None;
    }
    Some(selected)
}

fn matches_bundle(
    input: &PackageManifest,
    name: &str,
    sources: &[LibrarySource],
    dependencies: &[PackageId],
) -> bool {
    if input.package != package(name)
        || input.comptime != Default::default()
        || input.dependencies != dependencies
        || input.sources.len() != sources.len()
    {
        return false;
    }
    let mut selected = input
        .sources
        .iter()
        .map(|source| (source.modules.join("/"), source))
        .collect::<Vec<_>>();
    selected.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut bytes = Vec::new();
    selected
        .into_iter()
        .zip(sources)
        .all(|((_, source), (_, module, text))| {
            source.signatures
                && source.foreign.is_none()
                && source
                    .modules
                    .iter()
                    .map(String::as_str)
                    .eq(module.split('/'))
                && matches_source(source, text, &mut bytes)
        })
}

fn matches_source(source: &ModuleSource, expected: &str, bytes: &mut Vec<u8>) -> bool {
    use std::io::Read;

    if let Some(captured) = &source.captured {
        return &*captured.bytes == expected.as_bytes();
    }
    if bytes.len() < expected.len() {
        bytes.resize(expected.len(), 0);
    }
    let bytes = &mut bytes[..expected.len()];
    let Ok(mut file) = std::fs::File::open(&source.file) else {
        return false;
    };
    // An exact prefix by itself would also accept a longer file.
    file.read_exact(bytes).is_ok()
        && bytes == expected.as_bytes()
        && file
            .read_exact(&mut [0])
            .is_err_and(|err| err.kind() == std::io::ErrorKind::UnexpectedEof)
}

pub(crate) fn normalized(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir().unwrap().join(path)
    };
    for component in absolute.components() {
        match component {
            std::path::Component::ParentDir => {
                result.pop();
            }
            std::path::Component::CurDir => {}
            c => result.push(c.as_os_str()),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_std_selection_uses_content_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (path, name, text) = hirsel_bundled::STD_SOURCES[0];
        let file = dir.path().join("elsewhere.hirsel");
        std::fs::write(&file, text).unwrap();
        let mut manifest = PackageManifest::mapped(
            dir.path(),
            package("std"),
            vec![(path.into(), name.replace('/', "."))],
            true,
            vec![package("core")],
        );
        manifest.comptime = hirsel_bundled::STD_COMPTIME;
        manifest.sources[0].file = file.clone();
        assert!(bundled_std_selection(&manifest, hirsel_bundled::STD_SOURCES).is_some());
        std::fs::write(dir.path().join(path), text).unwrap();
        let changed = hirsel_bundled::STD_COMPTIME.steps ^ 1;
        std::fs::write(dir.path().join("hirsel.hcfg"), format!(
            "pkg_v1.Package(name: \"std\", version: \"1.0.0\", charge: ChargeV1, sources: [({path:?}, {name:?})], dependencies: [], comptime: Some(Comptime(steps: {changed})))"
        )).unwrap();
        let std = CheckRequest::source_std(dir.path()).unwrap();
        assert_eq!(std.comptime.steps, changed);
        assert!(bundled_std_selection(&std, hirsel_bundled::STD_SOURCES).is_none());
        std::fs::write(&file, format!("{text} ")).unwrap();
        assert!(bundled_std_selection(&manifest, hirsel_bundled::STD_SOURCES).is_none());
    }

    fn library(source: &str, dir: &Path) -> CorpusManifest {
        let file = dir.join("core.hirsel");
        std::fs::write(&file, source).unwrap();
        CorpusManifest {
            core: package("core"),
            packages: vec![PackageManifest {
                comptime: Default::default(),
                namespace: None,
                package: package("core"),
                dependencies: vec![],
                sources: vec![ModuleSource {
                    package_path: None,
                    foreign: None,
                    captured: None,
                    file,
                    modules: vec!["core".into()],
                    signatures: true,
                }],
                toolchain: false,
            }],
        }
    }
    /// Adding a duplicate declaration in another file of the same module must
    /// invalidate the cached package and surface the refusal.
    #[test]
    fn a_package_record_is_keyed_by_its_source_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let texts = [
            "pub type Row { n: u64 }",
            "fn read(s: Row) -> u64 { s.n }",
            "pub type Row { m: u64 }",
        ];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
        let manifest = |rival: bool| {
            let mut core = PackageProduct::bundled_manifest(&root);
            for (i, text) in texts.iter().enumerate().take(if rival { 3 } else { 2 }) {
                let file = dir.path().join(format!("{i}.hirsel"));
                std::fs::write(&file, text).unwrap();
                core.sources.push(ModuleSource {
                    package_path: None,
                    foreign: None,
                    captured: None,
                    file,
                    modules: vec!["ordering".into()],
                    signatures: false,
                });
            }
            CorpusManifest {
                core: package("core"),
                packages: vec![core],
            }
        };
        let product = |rival, cache: &str| {
            let mut request = CheckRequest::libraries(
                root.parent().unwrap(),
                &dir.path().join(cache).join("checks"),
            )
            .unwrap();
            request.inputs = manifest(rival);
            let checked = Driver::new(hirsel_compiler_id::IDENTITY)
                .check(request, &mut Meter::new(false))
                .unwrap();
            assert_eq!(checked.accepted(), !rival, "{:?}", checked.diagnostics);
            let diagnostics = encode(&checked.diagnostics).unwrap();
            let image = PackageProduct::sources(
                hirsel_compiler_id::IDENTITY,
                manifest(rival),
                &dir.path().join(cache).join("images"),
                &mut Meter::new(false),
            )
            .map(|p| p.image.identity)
            .map_err(|e| e.to_string());
            (image, diagnostics)
        };
        let first = product(false, "kept");
        assert!(first.0.is_ok(), "{:?}", first.0);
        assert_eq!(first, product(false, "fresh-legal"));
        let primed = product(true, "kept");
        let fresh = product(true, "fresh-rival");
        let error = fresh.0.as_ref().unwrap_err();
        assert!(error.contains("duplicate definition"), "{error}");
        assert_eq!(primed, fresh);
    }
    /// An image is a function of its sources and request: one library imaged
    /// under two checkout paths gives the same root and byte-equal records.
    #[test]
    fn image_records_do_not_depend_on_the_checkout_path() {
        let dir = tempfile::tempdir().unwrap();
        let source = "pub fn identity[T](take x: T) -> T { x }\npub fn answer() -> u64 { 7 }\n";
        let stores = ["a", "second-place/b"].map(|checkout| {
            let checkout = dir.path().join(checkout);
            std::fs::create_dir_all(&checkout).unwrap();
            let product = PackageProduct::sources(
                hirsel_compiler_id::IDENTITY,
                library(source, &checkout),
                &checkout.join("products"),
                &mut Meter::new(false),
            )
            .unwrap();
            let root = product.image.store_root();
            let mut records = BTreeMap::new();
            let mut pending = vec![root.clone()];
            while let Some(dir) = pending.pop() {
                for file in std::fs::read_dir(&dir).unwrap() {
                    let path = file.unwrap().path();
                    if path.is_dir() {
                        pending.push(path);
                    } else {
                        let name = path.strip_prefix(&root).unwrap().to_owned();
                        records.insert(name, std::fs::read(&path).unwrap());
                    }
                }
            }
            (product.image.identity, records)
        });
        assert_eq!(stores[0].0, stores[1].0, "image root");
        let names = |i: usize| stores[i].1.keys().cloned().collect::<Vec<_>>();
        assert_eq!(names(0), names(1), "record names");
        assert!(stores[0].1 == stores[1].1, "record bytes");
    }
    #[test]
    fn program_does_not_decode_unreached_published_function_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = "pub fn answer() -> u64 { 7u64 }\n".to_owned();
        for i in 0..100 {
            source.push_str(&format!("pub fn unused{i}() -> u64 {{ {i}u64 }}\n"));
        }
        let built = PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            library(&source, dir.path()),
            &dir.path().join("products"),
            &mut Meter::new(false),
        )
        .unwrap();
        let path = built.image.store_root();
        drop(built);
        let image = CoreImage::open(hirsel_compiler_id::IDENTITY, &path)
            .unwrap()
            .unwrap();
        let app = tempfile::tempdir().unwrap();
        let mut request = crate::tests::request("fn use_answer() -> u64 { answer() }", app.path());
        request.library = LibraryInput::ReachableImage(Arc::clone(&image));
        let checked = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(
            checked.accepted(),
            "{}",
            serde_json::to_string(&checked.machine_diagnostics().unwrap()).unwrap()
        );
        let entry = DefPath::from_full("app@1/main/use_answer").unwrap();
        let reached = checked.reachable(&entry, InstanceLimit::fixed(1000));
        let reached = reached.unwrap();
        assert!(reached.accepted());
        assert_eq!(image.decoded_bodies(), 1);
        assert_eq!(image.declarations().unwrap().fns.available().len(), 1);
        assert_eq!(
            image
                .directory()
                .unwrap()
                .index
                .definitions
                .available()
                .len(),
            1
        );
    }
    #[test]
    fn core_contract_directory_is_not_a_package_product_input() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("core.hirsel");
        std::fs::write(&source, "pub fn answer() -> u64 { 7u64 }\n").unwrap();
        std::fs::create_dir(dir.path().join("tests")).unwrap();
        std::fs::write(
            dir.path().join("tests/refused.hirsel"),
            "fn poison(x: Missing) {}\n",
        )
        .unwrap();
        let manifest = || CorpusManifest {
            core: package("core"),
            packages: vec![PackageManifest::directory(dir.path(), package("core"), true).unwrap()],
        };
        assert_eq!(manifest().packages[0].sources.len(), 1);
        // The exclusion is a core-library convention, not a rule for application modules.
        assert_eq!(
            PackageManifest::directory(dir.path(), package("app"), false)
                .unwrap()
                .sources
                .len(),
            2
        );
        let product = PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            manifest(),
            &dir.path().join("products"),
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(
            product
                .image
                .resolve_name(&DefPath::from_full("core@1/core/answer").unwrap())
                .unwrap()
                .is_some()
        );
        assert!(
            product
                .image
                .resolve_name(&DefPath::from_full("core@1/tests/refused/poison").unwrap())
                .unwrap()
                .is_none()
        );
        // A real source refusal must still reject publication.
        std::fs::write(&source, "pub fn answer(x: Missing) -> u64 { 7u64 }\n").unwrap();
        assert!(
            PackageProduct::sources(
                hirsel_compiler_id::IDENTITY,
                manifest(),
                &dir.path().join("products"),
                &mut Meter::new(false)
            )
            .is_err()
        );
        let bundled = PackageProduct::bundled_manifest(Path::new("core/core"));
        assert!(
            bundled
                .sources
                .iter()
                .all(|s| s.modules.first().is_none_or(|m| m != "tests"))
        );
    }

    #[test]
    fn source_paths_normalize_relative_to_the_process_directory() {
        let root = std::env::current_dir().unwrap();
        assert_eq!(normalized(Path::new("core/core")), root.join("core/core"));
        assert_eq!(
            normalized(Path::new("core/../core/core")),
            root.join("core/core")
        );
    }
    #[test]
    fn package_product_keys_source_and_compiler_and_rebuilds_foreign_images() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("products");
        let inputs = library(
            "pub fn identity[T](take x: T) -> T { x }\npub fn answer() -> u64 { 7 }\n",
            dir.path(),
        );
        let first = PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            inputs.clone(),
            &cache,
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(first.rebuilt);
        assert!(
            first
                .image
                .demand(&DefPath::from_full("core@1/core/identity").unwrap())
                .unwrap()
                .check
                .template
                .is_some()
        );
        let warm = PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            inputs.clone(),
            &cache,
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(!warm.rebuilt);
        assert_eq!(first.image.identity, warm.image.identity);
        // A valid store envelope carrying a different compiler is a miss, not data.
        let mut wrong = CoreImage::open(hirsel_compiler_id::IDENTITY, &first.image.store_root())
            .unwrap()
            .unwrap();
        let image = Arc::get_mut(&mut wrong).unwrap();
        let mut root: crate::image::ImageRoot =
            decode(&image.store.get(image.identity).unwrap().unwrap()).unwrap();
        root.compiler = ContentHash::of_bytes(b"foreign compiler");
        let identity = image.store.put(&encode(&root).unwrap()).unwrap();
        image.store.select("image-root", identity).unwrap();
        let rebuilt = PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            inputs.clone(),
            &cache,
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(rebuilt.rebuilt);
        assert_eq!(rebuilt.image.identity, first.image.identity);
        let inputs = library(
            "pub fn identity[T](take x: T) -> T { x }\npub fn answer() -> u64 { 9 }\n",
            dir.path(),
        );
        let changed = PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            inputs,
            &cache,
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(changed.rebuilt);
        assert_ne!(changed.image.identity, first.image.identity);
        let answer = DefPath::from_full("core@1/core/answer").unwrap();
        // A valid image from a different source revision in this cache location
        // is also a miss, even if its compiler and record digests are valid.
        let (original_path, original_identity) = (first.image.store_root(), first.image.identity);
        drop((first, warm, wrong, rebuilt));
        std::fs::remove_dir_all(&original_path).unwrap();
        let copied = std::process::Command::new("cp")
            .arg("-R")
            .arg(changed.image.store_root())
            .arg(&original_path)
            .status()
            .unwrap();
        assert!(copied.success(), "{copied}");
        let moved = CoreImage::open(hirsel_compiler_id::IDENTITY, &original_path)
            .unwrap()
            .unwrap();
        assert_eq!(moved.identity, changed.image.identity);
        let original = library(
            "pub fn identity[T](take x: T) -> T { x }\npub fn answer() -> u64 { 7 }\n",
            dir.path(),
        );
        let repaired = PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            original,
            &cache,
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(repaired.rebuilt);
        assert_eq!(repaired.image.identity, original_identity);
        let body = changed.image.demand(&answer).unwrap();
        assert_eq!(
            hirsel_core_eval::run(
                body.ir().unwrap(),
                body.check.function.unwrap(),
                &[],
                1_000_000
            )
            .outcome,
            hirsel_core_eval::Outcome::Returned(vec![9])
        );
    }
    #[test]
    fn bundled_product_reopens_without_reading_extracted_core_source() {
        let dir = tempfile::tempdir().unwrap();
        let first = PackageProduct::bundled(
            hirsel_compiler_id::IDENTITY,
            dir.path(),
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(first.rebuilt);
        std::fs::remove_dir_all(first.image.store_root().join("sources")).unwrap();
        let warm = PackageProduct::bundled(
            hirsel_compiler_id::IDENTITY,
            dir.path(),
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(!warm.rebuilt);
        assert_eq!(first.image.identity, warm.image.identity);
        assert_eq!(
            (warm.image.decoded_files(), warm.image.decoded_bodies()),
            (0, 0)
        );
    }
    #[test]
    fn bundled_std_skips_sources_and_rebuilds_stale_or_foreign_products() {
        let dir = tempfile::tempdir().unwrap();
        let first = PackageProduct::bundled_std(
            hirsel_compiler_id::IDENTITY,
            dir.path(),
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(first.rebuilt);
        let path = first.image.store_root();
        std::fs::remove_dir_all(path.join("sources")).unwrap();
        let warm = PackageProduct::bundled_std(
            hirsel_compiler_id::IDENTITY,
            dir.path(),
            &mut Meter::new(false),
        )
        .unwrap();
        assert!(!warm.rebuilt);
        assert_eq!(
            (warm.image.decoded_files(), warm.image.decoded_bodies()),
            (0, 0)
        );
        for mismatch in ["source", "checker", "format"] {
            let mut root: crate::image::ImageRoot = decode(
                &first
                    .image
                    .store
                    .get(first.image.identity)
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            match mismatch {
                "format" => root.format = 3,
                "checker" => root.compiler = ContentHash::of_bytes(b"foreign compiler"),
                _ => root.source_stamp = ContentHash::of_bytes(b"different std revision"),
            }
            let changed = first.image.store.put(&encode(&root).unwrap()).unwrap();
            first.image.store.select("image-root", changed).unwrap();
            let rebuilt = PackageProduct::bundled_std(
                hirsel_compiler_id::IDENTITY,
                dir.path(),
                &mut Meter::new(false),
            )
            .unwrap();
            assert!(rebuilt.rebuilt);
            assert_eq!(rebuilt.image.identity, first.image.identity);
        }
        let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let app = tempfile::tempdir().unwrap();
        let mut request =
            crate::tests::request("fn answer() -> u64 { std.std_only.answer() }", app.path());
        let std_file = app.path().join("custom_std.hirsel");
        std::fs::write(&std_file, "pub fn answer() -> u64 { 42u64 }").unwrap();
        request
            .inputs
            .packages
            .push(PackageProduct::bundled_manifest(
                &source_root.join("core/core"),
            ));
        let mut std = PackageProduct::bundled_std_manifest(&source_root.join("core/std"));
        std.toolchain = false;
        std.sources.push(ModuleSource {
            package_path: None,
            foreign: None,
            captured: None,
            file: std_file,
            modules: vec!["std_only".into()],
            signatures: true,
        });
        request.inputs.packages.push(std);
        request.inputs.packages[0].dependencies = vec![package("core"), package("std")];
        let custom = Driver::new(hirsel_compiler_id::IDENTITY)
            .check_with_product(request, dir.path(), &mut Meter::new(false))
            .unwrap();
        assert!(
            custom.accepted(),
            "{:?} {:?}",
            custom.diagnostics,
            custom.incomplete
        );
        let answer = DefPath::from_full("std@1/std_only/answer").unwrap();
        let body = custom.demand_body(&answer).unwrap();
        let function = body.check.function.unwrap();
        let report = hirsel_core_eval::run(body.ir().unwrap(), function, &[], 1_000_000);
        assert_eq!(
            report.outcome,
            hirsel_core_eval::Outcome::Returned(vec![42]),
            "custom source library must supply its own answer"
        );
    }
}

#[cfg(test)]
mod agreement;

#[cfg(test)]
mod open_tests;

#[cfg(test)]
mod indexed_tests;
