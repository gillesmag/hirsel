//! Immutable packages with a fixed root and content-addressed, indexed rows.
use super::*;
use hirsel_core_front::{DataDeclarations, ItemRef, Library};
use hirsel_core_ids::published::{Map, Publisher, Reader, Sparse, Table};
use hirsel_core_resolve::Target;
use hirsel_core_syntax::{Item, NodeId, NodeKind};
use std::sync::OnceLock;

mod package;
pub(crate) use package::Composition;
pub use package::PackageImage;
pub use package::closure::{ImageStores, has_image, use_package_images};

/// A data witness can follow any type declaration reached through its fields.
pub(super) fn type_bindings(
    syntax: &SyntaxFile,
    resolutions: &[Arc<Resolution>],
) -> BTreeMap<NodeId, Target> {
    syntax
        .items()
        .zip(resolutions)
        .filter(|(item, _)| item.tree.node(item.root).kind == NodeKind::TypeDecl)
        .flat_map(|(_, row)| &row.names)
        .filter(|name| syntax.tree.node(name.node).kind == NodeKind::TypePath)
        .map(|name| (name.node, name.target))
        .collect()
}

impl DataDeclarations for CoreImage {
    fn data_item(&self, at: ItemRef) -> Item<'_> {
        self.data_file(at).syntax.item(at.item as usize)
    }

    fn data_target(&self, at: ItemRef, node: NodeId) -> Option<Target> {
        self.data_file(at).type_bindings.get(&node).copied()
    }
}

impl CoreImage {
    fn data_file(&self, at: ItemRef) -> &FileProduct {
        self.file_inner(at.module as usize)
            .unwrap_or_else(|error| hirsel_core_ids::published::miss(error))
    }
}

impl CheckRequest {
    pub fn use_image(&mut self, image: Arc<CoreImage>) -> io::Result<bool> {
        self.capture_sources()?;
        self.inputs.normalise(self.manifest.as_deref());
        if !self.includes_packages(&image)? {
            return Ok(false);
        }
        let directory = image.directory()?;
        let supplied = &directory.inputs.packages;
        self.inputs.packages.retain_mut(|package| {
            if !supplied.iter().any(|row| row.package == package.package) {
                return true;
            }
            // Keep this request's native archive captures for assembly.
            package.sources.clear();
            package.namespace.is_some()
        });
        self.library = LibraryInput::Image(image);
        Ok(true)
    }

    /// Match the normalized captured sources without changing checker provenance.
    pub(crate) fn includes_packages(&self, image: &CoreImage) -> io::Result<bool> {
        let directory = image.directory()?;
        for in_image in &directory.inputs.packages {
            let Some(requested) = self
                .inputs
                .packages
                .iter()
                .find(|p| p.package == in_image.package)
            else {
                return Ok(false);
            };
            let Some(stamp) = directory.stamps.get(&in_image.package) else {
                return Ok(false);
            };
            if in_image.dependencies != requested.dependencies || !stamp.matches(requested, self)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn with_image(dir: &Path, store: &Path, image: Arc<CoreImage>) -> io::Result<Self> {
        let mut request = Self::from_app(
            hirsel_pkg_registry::package_resolve::open_directory(
                dir,
                None,
                crate::installation::installed_packages,
            )?,
            None,
            store,
        )?;
        if !request.use_image(image)? {
            return Err(io::Error::other(
                "the image holds packages outside the request",
            ));
        }
        Ok(request)
    }
}

#[derive(Clone, Default)]
pub enum LibraryInput {
    #[default]
    Sources,
    Image(Arc<CoreImage>),
    ReachableImage(Arc<CoreImage>),
    Produce,
    /// Check one published package over the composed images of its closure,
    /// for its own image (PKG §10).
    ProduceOver(Arc<CoreImage>),
}
impl LibraryInput {
    /// The image the request is checked over.
    pub(crate) fn image(&self) -> Option<Arc<CoreImage>> {
        match self {
            Self::Image(i) | Self::ReachableImage(i) | Self::ProduceOver(i) => Some(Arc::clone(i)),
            _ => None,
        }
    }
    /// Whether the accepted check is kept as an image's rows.
    pub(crate) fn produces(&self) -> bool {
        matches!(self, Self::Produce | Self::ProduceOver(_))
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ImageFile {
    pub module: ModuleId,
    pub names: Vec<Definition>,
    pub row: ContentHash,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct ImageDirectory {
    pub compiler: ContentHash,
    pub inputs: CorpusManifest,
    pub stamps: BTreeMap<PackageId, PackageStamp>,
    pub test_sources: BTreeSet<SourceId>,
    pub index: Arc<NameIndex>,
    pub files: Table<ImageFile>,
    pub sources: Map<SourceId, ImageSource>,
    pub headers: Arc<reuse::Headers>,
    pub anchors: Map<ItemAt, DefPath>,
    pub offsets: Map<ItemAt, u32>,
    pub declarations: ContentHash,
    pub definitions: Map<DefPath, ContentHash>,
    /// Type parameters that must be finalizer-free, closed over the package's calls.
    pub columns: Map<DefPath, Vec<u32>>,
    /// Each computed constant's value, by its initialiser's code address
    /// (PROG-10): an importer reads it there and runs nothing.
    pub values: Map<ContentHash, crate::comptime::Value>,
    pub diagnostics: Table<Refusal>,
    pub incomplete: Table<Incomplete>,
    pub resources: Table<ResourceRefusal>,
    /// Each bound package's authority facts, solved when the image was
    /// made: a check over the image solves no bound package it holds.
    pub authority: crate::reachability::authority::Facts,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ImageSource {
    name: Option<String>,
    pub(crate) logical: String,
    pub(crate) digest: ContentHash,
    text: ContentHash,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PackageStamp {
    pub hash: ContentHash,
    /// The stamp without any source's diagnostic name: the package's
    /// content alone, equal for every checkout path (PKG §10).
    pub content: ContentHash,
    pub namespace: Option<hirsel_core_resolve::PackageNamespace>,
    /// Bundled files use their module names in every installation.
    canonical_names: bool,
}

impl PackageStamp {
    pub(crate) fn matches(
        &self,
        requested: &PackageManifest,
        request: &CheckRequest,
    ) -> io::Result<bool> {
        let current = stamp(
            requested,
            request.manifest.as_deref(),
            request.entry.as_ref(),
            self.canonical_names,
        )?;
        Ok(self.hash == current.hash)
    }
}

fn stamp(
    package: &PackageManifest,
    manifest: Option<&Path>,
    entry: Option<&DefPath>,
    canonical_names: bool,
) -> io::Result<PackageStamp> {
    let mut files = Vec::with_capacity(package.sources.len());
    let mut contents = Vec::with_capacity(package.sources.len());
    for source in &package.sources {
        let name = if canonical_names {
            None
        } else {
            source.name(manifest)?
        };
        let test = source.captured.as_ref().is_some_and(|source| source.test);
        let logical = package.source_identity(source, name.as_deref())?;
        let text = ContentHash::of_bytes(&source.read()?);
        let file = (logical, &source.modules, source.mode() as u8, test, text);
        contents.push(file.clone());
        files.push((name, file));
    }
    let owner = entry.filter(|entry| entry.0.package == package.package);
    let mut namespace = package.namespace.clone();
    if let Some(namespace) = &mut namespace {
        namespace.authority.clear();
    }
    let package_stamp = |tag: &str, files: &[u8]| -> io::Result<ContentHash> {
        Ok(ContentHash::of_parts(
            tag,
            [
                &encode(&(&package.package, &package.dependencies, &namespace))?[..],
                &[package.toolchain as u8],
                files,
                &encode(&owner)?,
            ],
        ))
    };
    Ok(PackageStamp {
        hash: package_stamp("hirsel.package-image-stamp.v3", &encode(&files)?)?,
        content: package_stamp("hirsel.package-content-stamp.v1", &encode(&contents)?)?,
        namespace,
        canonical_names,
    })
}

pub(crate) struct ImageInput {
    request: CheckRequest,
    stamps: Vec<(PackageId, PackageStamp)>,
}

impl ImageInput {
    pub(crate) fn prepare(mut request: CheckRequest, canonical_names: bool) -> io::Result<Self> {
        if request.entry.is_some() {
            return Err(io::Error::other(
                "a core library image has no program entry",
            ));
        }
        request.library = LibraryInput::Produce;
        request.capture_sources()?;
        request.inputs.normalise(request.manifest.as_deref());
        let stamps = request
            .inputs
            .packages
            .iter()
            .map(|package| {
                stamp(
                    package,
                    request.manifest.as_deref(),
                    None,
                    canonical_names && package.namespace.is_none(),
                )
                .map(|stamp| (package.package.clone(), stamp))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self { request, stamps })
    }

    pub(crate) fn digest(&self) -> io::Result<ContentHash> {
        let packages: Vec<_> = self.stamps.iter().map(|(_, stamp)| stamp.hash).collect();
        Ok(ContentHash::of_parts(
            "hirsel.package-image-inputs.v1",
            [&encode(&(&self.request.inputs.core, packages))?[..]],
        ))
    }

    pub(crate) fn set_store(&mut self, store: PathBuf) {
        self.request.store = store;
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ImageRoot {
    pub compiler: ContentHash,
    pub directory: ContentHash,
    pub namespace: ContentHash,
    pub source_stamp: ContentHash,
    /// The published tables' [`crate::image_index::Sections`] record, which
    /// names every page by hash: the root's identity covers each page.
    pub sections: ContentHash,
    /// A package image's record of the rows it names in other images
    /// (PKG §10); `None` for an image that numbers every row it names.
    pub imports: Option<ContentHash>,
}
impl ImageRoot {
    fn publish(
        &self,
        store: &Store,
        declarations: ContentHash,
        pages: &[ContentHash],
    ) -> io::Result<ContentHash> {
        let identity = store.put(&encode(self)?)?;
        store.select("image-root", identity)?;
        store.commit_image(
            pages
                .iter()
                .copied()
                .chain([identity, self.directory, self.sections, declarations])
                .chain(self.imports),
        )?;
        Ok(identity)
    }
}

pub struct CoreImage {
    pub(crate) store: Store,
    pub identity: ContentHash,
    pub(crate) source_stamp: ContentHash,
    directory_hash: ContentHash,
    directory: OnceLock<Arc<ImageDirectory>>,
    declarations: OnceLock<Arc<Library>>,
    files: Sparse<Arc<FileProduct>>,
    bodies: Sparse<Arc<DefinitionProduct>>,
    indexed: Arc<crate::image_index::DiskIndex>,
    /// This image's tables, over its own store and no other reader's.
    reader: Arc<Reader>,
    /// The package images this image composes over its toolchain image; the
    /// fields above are then the toolchain image's.
    composition: Option<Composition>,
}
impl CoreImage {
    pub fn store_root(&self) -> PathBuf {
        self.store.root().to_owned()
    }
    /// O(1) in the package size: one selection and a fixed-size root.
    pub fn open(
        compiler: hirsel_core_ids::CompilerIdentity,
        path: &Path,
    ) -> io::Result<Option<Arc<Self>>> {
        let store = Store::image(path)?;
        let Some(identity) = store.selection("image-root")? else {
            return Ok(None);
        };
        let Some(bytes) = store.get(identity)? else {
            return Ok(None);
        };
        let Some(root) = decode::<ImageRoot>(&bytes) else {
            return Ok(None);
        };
        if root.compiler != compiler.checker().0 || root.imports.is_some() {
            return Ok(None);
        }
        let indexed = Arc::new(crate::image_index::DiskIndex::new(path)?);
        indexed.open(identity, root.sections);
        let reader = Reader::new(root.namespace, indexed.clone());
        Ok(Some(Arc::new(Self {
            store,
            identity,
            source_stamp: root.source_stamp,
            directory_hash: root.directory,
            directory: OnceLock::new(),
            declarations: OnceLock::new(),
            files: Sparse::default(),
            bodies: Sparse::default(),
            indexed,
            reader,
            composition: None,
        })))
    }
    pub(crate) fn directory(&self) -> io::Result<Arc<ImageDirectory>> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        if let Some(directory) = self.directory.get() {
            return Ok(Arc::clone(directory));
        }
        let directory = Arc::new(self.read::<ImageDirectory>(
            None,
            self.directory_hash,
            crate::meter::Count::ImageDirectoryBytes,
        )?);
        let _ = self.directory.set(Arc::clone(&directory));
        Ok(directory)
    }
    /// The toolchain's content identity: the checker and each toolchain
    /// package's id and content stamp (its logical sources and their
    /// hashes). It names no checkout path and no image root, so one
    /// toolchain gives one identity on every host (PKG §10).
    pub(crate) fn content(&self) -> io::Result<ContentHash> {
        let directory = self.directory()?;
        let packages: Vec<_> = directory
            .stamps
            .iter()
            .map(|(package, stamp)| (package, stamp.content))
            .collect();
        Ok(ContentHash::of_parts(
            "hirsel.toolchain-content.v1",
            [&directory.compiler.0[..], &encode(&packages)?],
        ))
    }
    pub fn overlay_index(&self, inputs: &CorpusManifest) -> io::Result<NameIndex> {
        let directory = self.directory()?;
        // Keep the image's headers and the current module topology. Rename
        // reindexes the writable overlay against that same immutable base.
        let mut index = directory.index.as_ref().clone();
        let mut symbols = index.symbols.as_ref().clone();
        for package in &inputs.packages {
            package.intern(&mut symbols);
        }
        index.symbols = Arc::new(symbols);
        let mut manifests = inputs.packages.clone();
        manifests.extend(
            directory
                .inputs
                .packages
                .iter()
                .cloned()
                .map(|mut package| {
                    package.sources.clear();
                    package
                }),
        );
        index.add_manifests(&manifests)?;
        Ok(index)
    }
    /// Resolve one fully qualified name through the package's immutable indexes.
    pub fn resolve_name(&self, path: &DefPath) -> io::Result<Option<Definition>> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        hirsel_core_ids::published::catch_io(|| {
            let directory = self.directory()?;
            let index = &directory.index;
            let module = index.module(&ModulePath {
                package: path.0.package.clone(),
                modules: path.0.modules.clone(),
            });
            Ok(module
                .zip(index.symbols.find(&path.0.name))
                .and_then(|(m, n)| index.definition(m, n))
                .map(|id| *index.get(id))
                .filter(|definition| definition.visibility.is_public()))
        })
    }
    /// Demand the named signature/summary row, without loading other declarations.
    pub fn demand_declaration(&self, path: &DefPath) -> io::Result<bool> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        hirsel_core_ids::published::catch_io(|| {
            let library = self.declarations()?;
            Ok(match library.paths.get(path) {
                Some(hirsel_core_front::Def::Fn(f)) => {
                    library.fns[*f as usize].visibility.is_public()
                }
                Some(hirsel_core_front::Def::Type(d)) => {
                    library.decls[d.index()].visibility.is_public()
                }
                None => false,
            })
        })
    }
    pub fn decoded_files(&self) -> usize {
        self.files.len()
    }
    pub fn decoded_bodies(&self) -> usize {
        self.bodies.len()
    }
    pub fn file(&self, index: usize) -> io::Result<Arc<FileProduct>> {
        hirsel_core_ids::published::catch_io(|| self.file_inner(index).cloned())
    }
    pub(crate) fn native_source(&self, source: SourceId) -> io::Result<ImageSource> {
        hirsel_core_ids::published::catch_io(|| {
            self.directory()?
                .sources
                .get(&source)
                .cloned()
                .ok_or_else(|| io::Error::other("native source file is not in its package image"))
        })
    }
    pub(crate) fn native_source_file(
        &self,
        source: SourceId,
    ) -> io::Result<hirsel_core_ir::source::SourceFile> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        let row = self.native_source(source)?;
        let at = self.composition.as_ref().and_then(|c| c.source(source));
        Ok(hirsel_core_ir::source::SourceFile {
            path: row.logical,
            digest: row.digest,
            text: self.read(at, row.text, crate::meter::Count::ImageSourceBytes)?,
        })
    }
    /// One library file's manifest-relative name, if it had one, and its text
    /// for an executable's source table; never its installed path.
    pub fn source_file(&self, source: SourceId) -> io::Result<(Option<String>, String)> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        hirsel_core_ids::published::catch_io(|| {
            let directory = self.directory()?;
            let row = directory.sources.get(&source).ok_or_else(|| {
                io::Error::other("native source file is not in its package image")
            })?;
            Ok((
                row.name.clone(),
                self.read(
                    self.composition.as_ref().and_then(|c| c.source(source)),
                    row.text,
                    crate::meter::Count::ImageSourceBytes,
                )?,
            ))
        })
    }
    pub fn declaration_file(&self, source: SourceId) -> io::Result<Arc<FileProduct>> {
        let index = self
            .directory()?
            .files
            .iter()
            .position(|file| {
                file.names
                    .iter()
                    .any(|name| name.site.source == Some(source))
            })
            .ok_or_else(|| io::Error::other("candidate source file is not in its package image"))?;
        self.file(index)
    }
    fn file_inner(&self, index: usize) -> io::Result<&Arc<FileProduct>> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        self.files.get_or_try_init(index as u64, || {
            let directory = self.directory()?;
            let row = directory
                .files
                .get(index)
                .ok_or_else(|| {
                    io::Error::other("core image file demand outside reached directory")
                })?
                .row;
            crate::meter::count(crate::meter::Count::ImageFiles, 1);
            Ok(Arc::new(self.read(
                self.composition.as_ref().and_then(|c| c.file(index)),
                row,
                crate::meter::Count::ImageFileBytes,
            )?))
        })
    }
    pub(crate) fn has_body(&self, path: &DefPath) -> io::Result<bool> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        hirsel_core_ids::published::catch_io(|| {
            Ok(self.directory()?.definitions.contains_key(path))
        })
    }
    /// The value of the computed constant whose initialiser has `address`.
    pub(crate) fn constant_value(
        &self,
        address: &ContentHash,
    ) -> io::Result<Option<crate::comptime::Value>> {
        hirsel_core_ids::published::catch_io(|| Ok(self.directory()?.values.get(address).cloned()))
    }
    pub fn decoded_index_rows(&self) -> usize {
        self.indexed.decoded_rows()
    }
    pub fn checked_index_pages(&self) -> usize {
        self.indexed.checked_pages()
    }
    pub(crate) fn file_offset(&self, at: ItemAt) -> io::Result<u32> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        hirsel_core_ids::published::catch_io(|| {
            Ok(self.directory()?.offsets.get(&at).copied().unwrap_or(0))
        })
    }
    pub fn demand(&self, path: &DefPath) -> io::Result<Arc<DefinitionProduct>> {
        Ok(Arc::clone(self.demand_arc(path)?))
    }
    pub(crate) fn demand_ref(&self, path: &DefPath) -> io::Result<&DefinitionProduct> {
        Ok(self.demand_arc(path)?.as_ref())
    }
    fn demand_arc(&self, path: &DefPath) -> io::Result<&Arc<DefinitionProduct>> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        hirsel_core_ids::published::catch_io(|| {
            let directory = self.directory()?;
            let id = directory.definitions.index_of(path).ok_or_else(|| {
                io::Error::other(format!(
                    "core image body demand outside reached definitions: {path}"
                ))
            })?;
            self.bodies.get_or_try_init(id as u64, || {
                self.read_body(&directory, path, directory.definitions[path])
            })
        })
    }

    pub(crate) fn read_body(
        &self,
        directory: &ImageDirectory,
        path: &DefPath,
        record: ContentHash,
    ) -> io::Result<Arc<DefinitionProduct>> {
        let (store, reader) = self
            .composition
            .as_ref()
            .and_then(|c| c.package(&path.0.package))
            .unwrap_or((&self.store, &self.reader));
        let head = store
            .get_body_head(record)?
            .ok_or_else(|| self.body_miss(record))?;
        crate::meter::count(crate::meter::Count::ImageBodies, 1);
        crate::meter::count(
            crate::meter::Count::ImageBodyBytes,
            head.head().len() as u64,
        );
        let source = crate::body::IrSource {
            store: store.clone(),
            reader: Some(Arc::clone(reader)),
        };
        let mut body = DefinitionProduct::from_head(
            &head,
            record,
            |head| reader.decode_unrelocated(|| crate::body::decode_head(head)),
            source,
        )
        .ok_or_else(|| self.body_miss(record))?;
        bind_record_sites(&mut body, &directory.headers);
        Ok(Arc::new(body))
    }

    /// Keep the checked directory and relocation tables, and scope decoded
    /// bodies and files to one batch of the offline native prebuild.
    pub(crate) fn prebuild_reader(&self) -> Self {
        Self {
            store: self.store.clone(),
            identity: self.identity,
            source_stamp: self.source_stamp,
            directory_hash: self.directory_hash,
            directory: self.directory.clone(),
            declarations: self.declarations.clone(),
            files: Default::default(),
            bodies: Default::default(),
            indexed: self.indexed.clone(),
            reader: self.reader.clone(),
            composition: self.composition.clone(),
        }
    }
    pub(crate) fn declarations(&self) -> io::Result<Arc<Library>> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        if let Some(rows) = self.declarations.get() {
            return Ok(Arc::clone(rows));
        }
        let rows = Arc::new(self.read::<Library>(
            None,
            self.directory()?.declarations,
            crate::meter::Count::ImageDeclarationBytes,
        )?);
        let _ = self.declarations.set(Arc::clone(&rows));
        Ok(rows)
    }
    fn read<T: serde::de::DeserializeOwned>(
        &self,
        layer: Option<(&Store, &Arc<Reader>)>,
        record: ContentHash,
        kind: crate::meter::Count,
    ) -> io::Result<T> {
        let _image = crate::meter::ImageIndex::start(crate::meter::ImageIndexKind::Access);
        let (store, reader) = layer.unwrap_or((&self.store, &self.reader));
        let bytes = store.get(record)?.ok_or_else(miss)?;
        crate::meter::count(kind, bytes.len() as u64);
        reader.decode(|| decode(&bytes)).ok_or_else(miss)
    }
}
impl CoreImage {
    /// A body record the image names that is missing or damaged.
    fn body_miss(&self, record: ContentHash) -> io::Error {
        io::Error::other(format!(
            "core image cache miss: the body record {} is missing or damaged; rebuild the image",
            self.store.describe(record)
        ))
    }
}
fn miss() -> io::Error {
    io::Error::other("core image cache miss: damaged or missing external bytes; rebuild the image")
}

/// Withhold the payload pack from a fresh reader. The parts needed for an
/// authority walk must still resolve, but neither source nor IR may be there.
#[test]
fn image_interface_and_body_heads_are_packed_apart_from_source_and_ir() {
    let dir = tempfile::tempdir().unwrap();
    let core = dir.path().join("core");
    std::fs::create_dir(&core).unwrap();
    const SOURCE: &str = "pub fn answer() -> u64 { 41 }";
    std::fs::write(core.join("core.hirsel"), SOURCE).unwrap();
    let compiler = hirsel_compiler_id::IDENTITY;
    let product = PackageProduct::sources(
        compiler,
        CorpusManifest {
            core: package("core"),
            packages: vec![PackageManifest::directory(&core, package("core"), true).unwrap()],
        },
        &dir.path().join("products"),
        &mut Meter::new(false),
    )
    .unwrap();
    let packs = product.image.store_root().join("packs");
    let isolated = dir.path().join("interface-only");
    let (mut kept, mut withheld) = (0, 0);
    for generation in std::fs::read_dir(packs).unwrap().flatten() {
        let target = isolated.join("packs").join(generation.file_name());
        for pack in std::fs::read_dir(generation.path()).unwrap().flatten() {
            if pack.path().extension().is_none_or(|ext| ext != "hpack") {
                continue;
            }
            let bytes = std::fs::read(pack.path()).unwrap();
            if bytes.windows(SOURCE.len()).any(|s| s == SOURCE.as_bytes()) {
                withheld += 1;
            } else {
                std::fs::create_dir_all(&target).unwrap();
                std::fs::hard_link(pack.path(), target.join(pack.file_name())).unwrap();
                kept += 1;
            }
        }
    }
    assert!(
        withheld > 0 && kept > 0,
        "source and interface share a pack"
    );
    let image = CoreImage::open(compiler, &isolated).unwrap().unwrap();
    let path = DefPath::from_full("core@1/core/answer").unwrap();
    assert!(product.image.demand(&path).unwrap().ir().is_ok());
    assert!(image.demand_declaration(&path).unwrap());
    let head = image.demand(&path).unwrap();
    assert!(head.ir().is_err());
    assert!(image.file(0).is_err());
}

#[test]
fn source_package_image_uses_the_captured_text_and_name() {
    use hirsel_core_resolve::{CapturedSource, ModuleSource};
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("core.hirsel");
    std::fs::write(&file, "pub fn answer() -> u64 { 41 }").unwrap();
    let lookup = |value, name: &str, namespace| {
        let core = package("core");
        let inputs = CorpusManifest {
            core: core.clone(),
            packages: vec![PackageManifest {
                package: core,
                dependencies: vec![],
                namespace,
                sources: vec![ModuleSource {
                    package_path: None,
                    file: file.clone(),
                    modules: vec!["core".into()],
                    signatures: true,
                    foreign: None,
                    captured: Some(CapturedSource {
                        bytes: format!("pub fn answer() -> u64 {{ {value} }}")
                            .into_bytes()
                            .into(),
                        name: Some(name.into()),
                        on_disk: true,
                        test: false,
                    }),
                }],
                toolchain: false,
            }],
        };
        let product = PackageProduct::sources(
            hirsel_compiler_id::IDENTITY,
            inputs,
            directory.path(),
            &mut Meter::new(false),
        )
        .unwrap();
        let image = CoreImage::open(hirsel_compiler_id::IDENTITY, &product.image.store_root())
            .unwrap()
            .unwrap();
        assert_eq!(image.file(0).unwrap().name.as_deref(), Some(name));
        let answer = image
            .demand(&DefPath::from_full("core@1/core/answer").unwrap())
            .unwrap();
        let result = hirsel_core_eval::run(
            answer.ir().unwrap(),
            answer.check.function.unwrap(),
            &[],
            1_000_000,
        );
        assert_eq!(
            result.outcome,
            hirsel_core_eval::Outcome::Returned(vec![value])
        );
        product.rebuilt
    };
    assert!(lookup(7, "first.hirsel", None));
    assert!(lookup(9, "first.hirsel", None));
    assert!(lookup(9, "renamed.hirsel", None));
    std::fs::remove_file(&file).unwrap();
    assert!(!lookup(9, "renamed.hirsel", None));
    assert!(lookup(
        9,
        "renamed.hirsel",
        Some(hirsel_core_resolve::PackageNamespace {
            version: None,
            authority: Vec::new(),
            root: None,
            foreign: ContentHash::of_bytes(b"changed foreign stamp"),
            published_bindings: BTreeMap::new(),
            foreign_inputs: BTreeMap::new(),
            program_exports: BTreeMap::new(),
            stated_loops: false,
            test_aliases: Default::default(),
            aliases: BTreeMap::new(),
        })
    ));
}

impl Driver {
    /// Use the ordinary request path with an explicit image output product.
    pub fn produce_image(
        &mut self,
        request: CheckRequest,
        meter: &mut Meter,
    ) -> io::Result<(Arc<CheckProduct>, Option<Arc<CoreImage>>)> {
        self.produce_package(
            ImageInput::prepare(request, false)?,
            meter,
            true,
            ContentHash::default(),
        )
    }
    pub(crate) fn produce_package(
        &mut self,
        input: ImageInput,
        meter: &mut Meter,
        require_complete: bool,
        source_stamp: ContentHash,
    ) -> io::Result<(Arc<CheckProduct>, Option<Arc<CoreImage>>)> {
        let ImageInput {
            mut request,
            stamps,
        } = input;
        let stamps = stamps.into_iter().collect();
        let mut inputs = request.inputs.clone();
        // Check in a scratch store so the published image holds only its own
        // reachable pages and body records (no program index or layer markers).
        let store_path = std::mem::take(&mut request.store);
        let scratch = tempfile::tempdir()?;
        request.store = scratch.path().to_owned();
        let mut product = self.check(request, meter)?;
        let Some(library) = product.library.clone() else {
            return Ok((product, None));
        };
        if require_complete && !product.accepted() {
            return Ok((product, None));
        }
        let store = Store::cas_artifact(&store_path)?;
        let checked = Store::cas_artifact(scratch.path())?;
        let mut files = Vec::new();
        let mut sources = Map::default();
        for file in &product.files {
            sources.insert(
                file.file,
                ImageSource {
                    name: file.name.clone(),
                    logical: file.logical.clone(),
                    digest: file.source,
                    text: store.put(&encode(&file.syntax.source)?)?,
                },
            );
            files.push(ImageFile {
                module: file.module,
                names: file.names.clone(),
                row: store.put(&encode(file.as_ref())?)?,
            });
        }
        // Adopt only this image's reachable body records from the scratch check store.
        let mut definitions = Map::default();
        for (path, body) in &product.definitions {
            if body.record != ContentHash::default() {
                store.adopt(&checked, body.record)?;
            }
            definitions.insert(path.clone(), body.record);
        }
        if let Some(owned) = Arc::get_mut(&mut product) {
            for body in owned.definitions.values_mut() {
                if let Some(body) = Arc::get_mut(body) {
                    body.rebind_ir_store(&store);
                }
            }
        }
        let values = product.constant_values.published();
        let mut anchors = Map::default();
        for (id, header) in product.headers.rows.iter().enumerate() {
            if let Some(header) = header {
                anchors.insert(
                    (header.anchor.1, header.anchor.2),
                    product
                        .index
                        .definition_path(hirsel_core_resolve::DefinitionId(id as u32)),
                );
            }
        }
        let mut offsets = Map::default();
        for file in &product.files {
            for (i, item) in file.syntax.items.iter().enumerate() {
                offsets.insert((file.file, i as u32), item.file_offset);
            }
        }
        for package in &mut inputs.packages {
            package.sources.clear();
        }
        let namespace = product.snapshot;
        let indexed = Arc::new(crate::image_index::DiskIndex::new(&store_path)?);
        let reader = Reader::new(namespace, indexed.clone());
        let mut writer = crate::image_index::Writer::new(reader.clone());
        let outward = product.index.outward();
        let authority = product.own_authority(&inputs);
        let directory = ImageDirectory {
            test_sources: product
                .files
                .iter()
                .filter(|f| f.test_source)
                .map(|f| f.file)
                .collect(),
            compiler: self.compiler.checker().0,
            inputs,
            stamps,
            index: Arc::new(product.index.publish(&mut writer)?),
            files: writer.cold_table(&files.into())?,
            sources: writer.cold_map(&sources)?,
            headers: Arc::new(
                product
                    .headers
                    .seal(&product.index)?
                    .publish(&mut writer, &outward)?,
            ),
            anchors: writer.cold_map(&anchors)?,
            offsets: writer.cold_map(&offsets)?,
            declarations: store.put(&encode(&library.publish(&mut writer, &outward)?)?)?,
            definitions: writer.cold_map(&definitions)?,
            columns: writer.map(&product.columns.requirements.clone().into_iter().collect())?,
            values: writer.cold_map(&values)?,
            diagnostics: writer.table(&product.diagnostics.clone().into())?,
            incomplete: writer.table(&product.incomplete.clone().into())?,
            resources: writer.table(&product.resources.clone().into())?,
            authority,
        };
        let directory_hash = store.put(&encode(&directory)?)?;
        let (sections, pages) = writer.finish(&store)?;
        let sections_hash = store.put(&sections.encode()?)?;
        let identity = ImageRoot {
            compiler: self.compiler.checker().0,
            directory: directory_hash,
            namespace,
            source_stamp,
            sections: sections_hash,
            imports: None,
        }
        .publish(&store, directory.declarations, &sections.pages)?;
        indexed.publish(identity, sections, pages);
        let image = Arc::new(CoreImage {
            store,
            identity,
            source_stamp,
            directory_hash,
            directory: OnceLock::new(),
            declarations: OnceLock::new(),
            files: Sparse::default(),
            bodies: Sparse::default(),
            indexed,
            reader,
            composition: None,
        });
        let _ = image.directory.set(Arc::new(directory));
        for (i, file) in product.files.iter().enumerate() {
            image
                .files
                .get_or_try_init(i as u64, || Ok(Arc::clone(file)))?;
        }
        let _ = image.declarations.set(library);
        meter.finish("image publication");
        Ok((product, Some(image)))
    }
}

/// A record's sites are canonical. An image body is reported as it stands, so
/// bind its sites and anchors to the image's items once, when it is decoded;
/// a request's own bodies bind the copies they report instead.
fn bind_record_sites(product: &mut DefinitionProduct, headers: &reuse::Headers) {
    let anchors = std::mem::take(&mut product.anchors);
    let bind = |site: &mut Site| {
        if let Some(h) = item_at(site)
            .and_then(|at| anchors.get(&at))
            .and_then(|p| headers.get(p))
        {
            crate::bind(site, h.anchor);
        }
    };
    for r in &mut product.check.refusals {
        bind(&mut r.primary);
        for cause in &mut r.causal {
            bind(&mut cause.site);
        }
    }
    if let Some(r) = &mut product.check.resource_refusal {
        bind(&mut r.site);
    }
    for g in &mut product.incomplete {
        bind(&mut g.primary);
        for site in &mut g.causal {
            bind(site);
        }
    }
    product.anchors = anchors
        .into_values()
        .filter_map(|path| {
            let (_, source, item) = headers.get(&path)?.anchor;
            Some(((source, item), path))
        })
        .collect();
}
