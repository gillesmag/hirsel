//! A package's checked image is a toolchain input, not a user-build computation.
//! The bundled source identity is fixed when Cargo/Buck constructs the toolchain.
use super::*;
use crate::image::ImageInput;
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
        sources: &[(&str, &str)],
        dependencies: Vec<PackageId>,
    ) -> PackageManifest {
        PackageManifest {
            namespace: None,
            package: package(name),
            dependencies,
            sources: sources
                .iter()
                .map(|(module, text)| ModuleSource {
                    foreign: None,
                    captured: Some(hirsel_core_resolve::CapturedSource {
                        bytes: bytes::Bytes::copy_from_slice(text.as_bytes()),
                        name: None,
                        test: false,
                    }),
                    file: root.join(format!("{module}.hirsel")),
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
    pub fn cache_directory(root: &Path, std: bool) -> io::Result<PathBuf> {
        cache_path(
            root,
            if std {
                Self::bundled_std_digest()
            } else {
                Self::bundled_digest()
            },
        )
    }
    pub fn default_cache() -> PathBuf {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
            .unwrap_or_else(std::env::temp_dir)
            .join("hirsel/core-packages")
    }
    pub fn bundled(root: &Path, meter: &mut Meter) -> io::Result<Self> {
        Self::bundled_libraries(root, meter, None)
    }
    pub fn bundled_std(root: &Path, meter: &mut Meter) -> io::Result<Self> {
        Self::bundled_libraries(root, meter, Some(hirsel_bundled::STD_SOURCES))
    }
    fn bundled_libraries(
        root: &Path,
        meter: &mut Meter,
        std: Option<&[(&str, &str)]>,
    ) -> io::Result<Self> {
        let digest = match std {
            None => Self::bundled_digest(),
            Some(texts) if texts.len() == hirsel_bundled::STD_SOURCES.len() => {
                Self::bundled_std_digest()
            }
            Some(texts) => ContentHash::of_parts(
                "hirsel.bundled-std-selection.v1",
                [
                    &Self::bundled_std_digest().0[..],
                    &encode(&texts.iter().map(|(name, _)| name).collect::<Vec<_>>())?[..],
                ],
            ),
        };
        let directory = cache_path(root, digest)?;
        if let Some(image) = CoreImage::open(&directory)?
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
            for (module, text) in texts {
                use std::io::Write;
                let path = sources.join(format!("{module}.hirsel"));
                let parent = path
                    .parent()
                    .expect("a bundled source has a parent directory");
                std::fs::create_dir_all(parent)?;
                let mut file = tempfile::NamedTempFile::new_in(parent)?;
                file.write_all(text.as_bytes())?;
                file.persist(path)?;
            }
            packages.push(Self::manifest(&sources, name, texts, dependencies));
        }
        Self::produce(
            ImageInput::prepare(
                Self::request(
                    CorpusManifest {
                        core: package("core"),
                        packages,
                    },
                    directory,
                ),
                true,
            )?,
            meter,
            digest,
        )
    }
    /// Source-owned package producers use this explicit identity once per package
    /// revision. The installed consumer passes only the resulting cache key/image.
    pub fn sources(inputs: CorpusManifest, root: &Path, meter: &mut Meter) -> io::Result<Self> {
        Self::source_request(Self::request(inputs, root.to_owned()), root, meter)
    }
    fn source_request(request: CheckRequest, root: &Path, meter: &mut Meter) -> io::Result<Self> {
        let mut input = ImageInput::prepare(request, false)?;
        let digest = input.digest()?;
        let directory = cache_path(root, digest)?;
        if let Some(image) = CoreImage::open(&directory)?
            && image.source_stamp == digest
        {
            meter.finish("package product load");
            return Ok(Self {
                image,
                rebuilt: false,
            });
        }
        meter.finish("package product lookup");
        input.set_store(directory);
        Self::produce(input, meter, digest)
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
        input: ImageInput,
        meter: &mut Meter,
        source_stamp: ContentHash,
    ) -> io::Result<Self> {
        let (checked, image) =
            Driver::default().produce_package(input, meter, false, source_stamp)?;
        let image = image.ok_or_else(|| {
            io::Error::other(format!(
                "package product incomplete: {} refusals, {} gaps; first: {}",
                checked.diagnostics.len(),
                checked.incomplete.len(),
                checked
                    .diagnostics
                    .first()
                    .map(|d| d.message.as_str())
                    .or_else(|| checked.incomplete.first().map(|g| g.message.as_str()))
                    .unwrap_or("unavailable")
            ))
        })?;
        Ok(Self {
            image,
            rebuilt: true,
        })
    }
}
fn cache_path(root: &Path, sources: ContentHash) -> io::Result<PathBuf> {
    let identity = ContentHash::of_parts(
        "hirsel.package-product.v1",
        [&compiler_identity().0[..], &sources.0],
    );
    Ok(root.join(identity.to_string()))
}
pub(crate) enum ProductLibraries {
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
    pub(crate) fn prepare_package_product(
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
            std.and_then(bundled_std_selection)
        } else {
            None
        };
        // std from source shares core's image, so core templates see std's codec hooks.
        let source_std = std.filter(|_| standard.is_none());
        let image_has_std = standard.is_some() || source_std.is_some();
        let product = if let Some(texts) = standard {
            PackageProduct::bundled_libraries(root, meter, Some(&texts))?
        } else if is_bundled && source_std.is_none() {
            PackageProduct::bundled(root, meter)?
        } else {
            let mut packages = vec![core.clone()];
            packages.extend(source_std.cloned());
            let inputs = CorpusManifest {
                core: request.inputs.core.clone(),
                packages,
            };
            let mut library = PackageProduct::request(inputs, root.to_owned());
            library.manifest.clone_from(&request.manifest);
            PackageProduct::source_request(library, root, meter)?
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
fn bundled_std_selection(input: &PackageManifest) -> Option<Vec<(&'static str, &'static str)>> {
    if input.package != package("std") || input.dependencies != [package("core")] {
        return None;
    }
    let mut selected = Vec::with_capacity(input.sources.len());
    let mut bytes = Vec::new();
    for source in &input.sources {
        if !source.signatures || source.foreign.is_some() {
            return None;
        }
        let name = source.modules.join("/");
        let at = hirsel_bundled::STD_SOURCES
            .binary_search_by_key(&name.as_str(), |(module, _)| module)
            .ok()?;
        let expected = hirsel_bundled::STD_SOURCES[at];
        if source
            .modules
            .iter()
            .map(String::as_str)
            .ne(expected.0.split('/'))
            || !matches_source(source, expected.1, &mut bytes)
        {
            return None;
        }
        selected.push(expected);
    }
    selected.sort_unstable_by_key(|(name, _)| *name);
    if selected.windows(2).any(|w| w[0].0 == w[1].0) {
        return None;
    }
    Some(selected)
}

fn matches_bundle(
    input: &PackageManifest,
    name: &str,
    sources: &[(&str, &str)],
    dependencies: &[PackageId],
) -> bool {
    if input.package != package(name)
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
        .all(|((_, source), (module, text))| {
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
        let (name, text) = hirsel_bundled::STD_SOURCES[0];
        let file = dir.path().join("elsewhere.hirsel");
        std::fs::write(&file, text).unwrap();
        let manifest = PackageManifest {
            namespace: None,
            package: package("std"),
            dependencies: vec![package("core")],
            sources: vec![ModuleSource {
                foreign: None,
                captured: None,
                file: file.clone(),
                modules: vec![name.into()],
                signatures: true,
            }],
            toolchain: false,
        };
        assert!(bundled_std_selection(&manifest).is_some());
        std::fs::write(&file, format!("{text} ")).unwrap();
        assert!(bundled_std_selection(&manifest).is_none());
    }

    fn library(source: &str, dir: &Path) -> CorpusManifest {
        let file = dir.join("core.hirsel");
        std::fs::write(&file, source).unwrap();
        CorpusManifest {
            core: package("core"),
            packages: vec![PackageManifest {
                namespace: None,
                package: package("core"),
                dependencies: vec![],
                sources: vec![ModuleSource {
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
            let checked = Driver::default()
                .check(request, &mut Meter::new(false))
                .unwrap();
            assert_eq!(checked.accepted(), !rival, "{:?}", checked.diagnostics);
            let diagnostics = encode(&checked.diagnostics).unwrap();
            let image = PackageProduct::sources(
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
            library(&source, dir.path()),
            &dir.path().join("products"),
            &mut Meter::new(false),
        )
        .unwrap();
        let path = built.image.store_root();
        drop(built);
        let image = CoreImage::open(&path).unwrap().unwrap();
        let app = tempfile::tempdir().unwrap();
        let mut request = crate::tests::request("fn use_answer() -> u64 { answer() }", app.path());
        request.library = LibraryInput::ReachableImage(Arc::clone(&image));
        let checked = Driver::default()
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(
            checked.accepted(),
            "{}",
            serde_json::to_string(&checked.machine_diagnostics().unwrap()).unwrap()
        );
        let reached = checked
            .reachable(&DefPath::from_full("app@1/main/use_answer").unwrap(), 1000)
            .unwrap();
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
        let first =
            PackageProduct::sources(inputs.clone(), &cache, &mut Meter::new(false)).unwrap();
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
        let warm = PackageProduct::sources(inputs.clone(), &cache, &mut Meter::new(false)).unwrap();
        assert!(!warm.rebuilt);
        assert_eq!(first.image.identity, warm.image.identity);
        // A valid store envelope carrying a different compiler is a miss, not data.
        let mut wrong = CoreImage::open(&first.image.store_root()).unwrap().unwrap();
        let image = Arc::get_mut(&mut wrong).unwrap();
        let mut root: crate::image::ImageRoot =
            decode(&image.store.get(image.identity).unwrap().unwrap()).unwrap();
        root.compiler = ContentHash::of_bytes(b"foreign compiler");
        let identity = image.store.put(&encode(&root).unwrap()).unwrap();
        image.store.select("image-root", identity).unwrap();
        let rebuilt =
            PackageProduct::sources(inputs.clone(), &cache, &mut Meter::new(false)).unwrap();
        assert!(rebuilt.rebuilt);
        assert_eq!(rebuilt.image.identity, first.image.identity);
        let inputs = library(
            "pub fn identity[T](take x: T) -> T { x }\npub fn answer() -> u64 { 9 }\n",
            dir.path(),
        );
        let changed = PackageProduct::sources(inputs, &cache, &mut Meter::new(false)).unwrap();
        assert!(changed.rebuilt);
        assert_ne!(changed.image.identity, first.image.identity);
        let answer = DefPath::from_full("core@1/core/answer").unwrap();
        // A valid image from a different source revision in this cache location
        // is also a miss, even if its compiler and record digests are valid.
        for file in std::fs::read_dir(changed.image.store_root()).unwrap() {
            let file = file.unwrap();
            if file.path().is_file() {
                std::fs::copy(file.path(), first.image.store_root().join(file.file_name()))
                    .unwrap();
            }
        }
        let original = library(
            "pub fn identity[T](take x: T) -> T { x }\npub fn answer() -> u64 { 7 }\n",
            dir.path(),
        );
        let repaired = PackageProduct::sources(original, &cache, &mut Meter::new(false)).unwrap();
        assert!(repaired.rebuilt);
        assert_eq!(repaired.image.identity, first.image.identity);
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
        let first = PackageProduct::bundled(dir.path(), &mut Meter::new(false)).unwrap();
        assert!(first.rebuilt);
        std::fs::remove_dir_all(first.image.store_root().join("sources")).unwrap();
        let warm = PackageProduct::bundled(dir.path(), &mut Meter::new(false)).unwrap();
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
        let first = PackageProduct::bundled_std(dir.path(), &mut Meter::new(false)).unwrap();
        assert!(first.rebuilt);
        let path = first.image.store_root();
        std::fs::remove_dir_all(path.join("sources")).unwrap();
        let warm = PackageProduct::bundled_std(dir.path(), &mut Meter::new(false)).unwrap();
        assert!(!warm.rebuilt);
        assert_eq!(
            (warm.image.decoded_files(), warm.image.decoded_bodies()),
            (0, 0)
        );
        for foreign_compiler in [false, true] {
            let mut root: crate::image::ImageRoot = decode(
                &first
                    .image
                    .store
                    .get(first.image.identity)
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            if foreign_compiler {
                root.compiler = ContentHash::of_bytes(b"foreign compiler");
            } else {
                root.source_stamp = ContentHash::of_bytes(b"different std revision");
            }
            let changed = first.image.store.put(&encode(&root).unwrap()).unwrap();
            first.image.store.select("image-root", changed).unwrap();
            let rebuilt = PackageProduct::bundled_std(dir.path(), &mut Meter::new(false)).unwrap();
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
        request.inputs.packages.push(PackageManifest {
            namespace: None,
            package: package("std"),
            dependencies: vec![package("core")],
            sources: vec![ModuleSource {
                foreign: None,
                captured: None,
                file: std_file,
                modules: vec!["std_only".into()],
                signatures: true,
            }],
            toolchain: false,
        });
        request.inputs.packages[0].dependencies = vec![package("core"), package("std")];
        let custom = Driver::default()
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
mod open_tests {
    use super::*;
    #[test]
    fn open_reads_only_the_fixed_root_and_not_the_package_index() {
        let dir = tempfile::tempdir().unwrap();
        let product = PackageProduct::bundled(dir.path(), &mut Meter::new(false)).unwrap();
        let root_path = product.image.store_root();
        let root: crate::image::ImageRoot = decode(
            &product
                .image
                .store
                .get(product.image.identity)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(encode(&root).unwrap().len(), 160);
        std::fs::write(
            product.image.store.path(root.directory),
            b"damaged unused directory",
        )
        .unwrap();
        let opened = CoreImage::open(&root_path).unwrap().unwrap();
        assert_eq!(opened.decoded_files(), 0);
        assert_eq!(opened.decoded_bodies(), 0);
        assert!(opened.directory().is_err());
    }
}

#[cfg(test)]
mod indexed_tests {
    use super::*;
    #[test]
    fn one_name_does_not_walk_unrelated_library_rows() {
        let mut demanded = vec![];
        for count in [8, 2048] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("core.hirsel");
            let mut source = "pub fn answer() -> u64 { 7u64 }\n".to_owned();
            for i in 0..count {
                source.push_str(&format!("pub fn unused{i}() -> u64 {{ {i}u64 }}\n"));
            }
            std::fs::write(&file, source).unwrap();
            let inputs = CorpusManifest {
                core: package("core"),
                packages: vec![PackageManifest {
                    namespace: None,
                    package: package("core"),
                    dependencies: vec![],
                    sources: vec![hirsel_core_resolve::ModuleSource {
                        foreign: None,
                        captured: None,
                        file,
                        modules: vec!["core".into()],
                        signatures: true,
                    }],
                    toolchain: false,
                }],
            };
            let product = PackageProduct::sources(
                inputs,
                &dir.path().join("products"),
                &mut Meter::new(false),
            )
            .unwrap();
            let path = product.image.store_root();
            drop(product);
            let image = CoreImage::open(&path).unwrap().unwrap();
            assert_eq!(
                (image.checked_index_pages(), image.decoded_index_rows()),
                (0, 0)
            );
            let name = DefPath::from_full("core@1/core/answer").unwrap();
            assert!(image.resolve_name(&name).unwrap().is_some());
            assert!(image.demand_declaration(&name).unwrap());
            let rows = image.decoded_index_rows();
            assert!(
                rows < 16,
                "{count} unrelated bodies demanded {rows} index rows"
            );
            // A keyed row reads its slot, its two offsets and its bytes: each may
            // straddle a page boundary, and none depends on the table's size.
            assert!(image.checked_index_pages() <= rows * 6);
            assert_eq!((image.decoded_bodies(), image.decoded_files()), (0, 0));
            assert!(
                image
                    .resolve_name(&DefPath::from_full("core@1/core/missing").unwrap())
                    .unwrap()
                    .is_none()
            );
            demanded.push(rows);
        }
        assert_eq!(demanded[0], demanded[1]);
    }
}
