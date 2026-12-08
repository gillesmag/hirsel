//! Per-package checked images (PKG §10). A package image holds one published
//! package's rows and names every other row it reads by identity: a symbol by
//! its text, a type by its structure, and a declaration, function, constant,
//! definition, module or package by its path. A request composes the images
//! of its closure over the toolchain image, children first, into one image.
use super::*;
use hirsel_core_front::{TyId, TyKind, Types};
use hirsel_core_ids::relocate::{self, Kind, Relocate, Span, Spans};
use hirsel_core_resolve::DefinitionId;
use std::sync::Mutex;

pub(super) mod closure;
mod producing;
use producing::Producing;

const KINDS: usize = Kind::ALL.len();
type Counts = [u32; KINDS];
/// The image format an image key names.
const FORMAT: u32 = 3;

/// One composed package image: where its records are and how they are read.
#[derive(Clone)]
pub(crate) struct Layer {
    package: PackageId,
    store: Store,
    reader: Arc<Reader>,
    files: std::ops::Range<usize>,
    sources: std::ops::Range<u32>,
}
/// The package images composed over a toolchain image, children first.
#[derive(Clone)]
pub(crate) struct Composition {
    pub toolchain: Arc<CoreImage>,
    layers: Vec<Layer>,
}
impl Composition {
    /// The store and reader of the image that holds file `index`.
    pub fn file(&self, index: usize) -> Option<(&Store, &Arc<Reader>)> {
        let layer = self.layers.iter().find(|l| l.files.contains(&index))?;
        Some((&layer.store, &layer.reader))
    }
    pub fn source(&self, source: SourceId) -> Option<(&Store, &Arc<Reader>)> {
        let layer = self.layers.iter().find(|l| l.sources.contains(&source.0))?;
        Some((&layer.store, &layer.reader))
    }
    pub fn package(&self, package: &PackageId) -> Option<(&Store, &Arc<Reader>)> {
        let layer = self.layers.iter().find(|l| &l.package == package)?;
        Some((&layer.store, &layer.reader))
    }
}

/// How many rows of each kind an index and its library hold.
fn counts(index: &NameIndex, library: &Library, files: usize) -> Counts {
    let mut counts = [0; KINDS];
    counts[Kind::Symbol as usize] = index.symbols.len() as u32;
    counts[Kind::Type as usize] = library.types.len() as u32;
    for (kind, _, len) in index.ordinal_rows() {
        counts[kind as usize] = len;
    }
    for (kind, len) in library.ordinal_rows() {
        counts[kind as usize] = len;
    }
    counts[Kind::Source as usize] = index.source_count();
    counts[Kind::File as usize] = files as u32;
    counts
}
/// A row of this kind is named across images by an identity.
fn named(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Symbol
            | Kind::Type
            | Kind::Decl
            | Kind::Module
            | Kind::Package
            | Kind::Definition
            | Kind::Function
            | Kind::Constant
    )
}

/// What a package image names outside its own rows, in the order its rows
/// number them after its own.
#[derive(Default, Serialize, Deserialize)]
struct Imports {
    /// The toolchain's content identity; the image numbers its rows as its image does.
    toolchain: ContentHash,
    /// How many rows of each kind the image holds.
    own: Vec<u32>,
    symbols: Vec<String>,
    /// Each type's kind, encoded in the image's numbering.
    types: Vec<Vec<u8>>,
    decls: Vec<DefPath>,
    functions: Vec<DefPath>,
    constants: Vec<DefPath>,
    definitions: Vec<DefPath>,
    modules: Vec<ModulePath>,
    packages: Vec<PackageId>,
}

/// A composing reader's side of an image's types: each is interned by its
/// kind as it is first named, after the types its kind names.
struct LoadingTypes {
    spans: Spans,
    shared: u32,
    entries: Vec<Vec<u8>>,
    resolved: Mutex<Vec<Option<u32>>>,
    types: Mutex<Types>,
}
impl LoadingTypes {
    fn resolve(&self, entry: usize) -> io::Result<u32> {
        let done = *self.resolved.lock().unwrap().get(entry).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "a package image names a type outside its types",
            )
        })?;
        if let Some(done) = done {
            return Ok(done);
        }
        // The kind's own ordinals pass through `ordinal` below.
        let kind: TyKind = decode(&self.entries[entry]).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "a package image holds a damaged type",
            )
        })?;
        let id = self.types.lock().unwrap().intern(kind).0;
        self.resolved.lock().unwrap()[entry] = Some(id);
        Ok(id)
    }
}
impl Relocate for LoadingTypes {
    fn ordinal(&self, kind: Kind, ordinal: u32) -> io::Result<u32> {
        if kind != Kind::Type {
            return self.spans.ordinal(kind, ordinal);
        }
        match ordinal.checked_sub(self.shared) {
            Some(entry) if ordinal != u32::MAX => self.resolve(entry as usize),
            _ => Ok(ordinal),
        }
    }
}

/// One published package's checked image, opened and not yet composed.
pub struct PackageImage {
    store: Store,
    pub identity: ContentHash,
    root: ImageRoot,
    imports: Imports,
    indexed: Arc<crate::image_index::DiskIndex>,
    /// The builders of the received images it is or rests on, sorted; empty
    /// for an image this host checked over its own images only.
    builders: Vec<ContentHash>,
}
impl PackageImage {
    /// The image stored at `path` under `key`, resting on `builders`. A root
    /// of another compiler or stored under another key is a miss.
    fn open(
        compiler: hirsel_core_ids::CompilerIdentity,
        path: &Path,
        key: ContentHash,
        builders: Vec<ContentHash>,
    ) -> io::Result<Option<Arc<Self>>> {
        if !path.exists() {
            return Ok(None);
        }
        let store = Store::image(path)?;
        let Some(identity) = store.selection("image-root")? else {
            return Ok(None);
        };
        let Some(root) = store.get(identity)?.and_then(|b| decode::<ImageRoot>(&b)) else {
            return Ok(None);
        };
        if root.compiler != compiler.checker().0 || root.source_stamp != key {
            return Ok(None);
        }
        let Some(imports) = root
            .imports
            .map(|record| store.get(record))
            .transpose()?
            .flatten()
            .and_then(|b| decode::<Imports>(&b))
            .filter(|imports| imports.own.len() == KINDS)
        else {
            return Ok(None);
        };
        let indexed = Arc::new(crate::image_index::DiskIndex::new(path)?);
        indexed.open(identity, root.sections);
        Ok(Some(Arc::new(Self {
            store,
            identity,
            root,
            imports,
            indexed,
            builders,
        })))
    }
}

fn absent(what: &str, name: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("a package image names {what} {name}, which no image below it holds"),
    )
}
fn read<T: serde::de::DeserializeOwned>(
    store: &Store,
    reader: &Arc<Reader>,
    record: ContentHash,
) -> io::Result<T> {
    let bytes = store.get(record)?.ok_or_else(miss)?;
    reader.decode(|| decode(&bytes)).ok_or_else(miss)
}

impl CoreImage {
    /// The toolchain image this image's rows are numbered over: itself,
    /// unless it composes package images.
    pub(crate) fn toolchain(self: &Arc<Self>) -> &Arc<CoreImage> {
        self.composition.as_ref().map_or(self, |c| &c.toolchain)
    }
    /// `images` composed over `toolchain`, each after the images it names. A
    /// resident compiler keeps the composition, and with it the bodies it
    /// decoded, while its toolchain and images are the same ones in the same
    /// stores.
    pub fn compose(
        toolchain: &Arc<CoreImage>,
        images: &[Arc<PackageImage>],
    ) -> io::Result<Arc<CoreImage>> {
        let mut parts: Vec<Vec<u8>> = vec![];
        for (identity, root) in std::iter::once((toolchain.identity, toolchain.store.root()))
            .chain(images.iter().map(|i| (i.identity, i.store.root())))
        {
            parts.push(identity.0.to_vec());
            parts.push(root.as_os_str().as_encoded_bytes().to_vec());
        }
        parts.extend(
            images
                .iter()
                .flat_map(|i| &i.builders)
                .map(|b| b.0.to_vec()),
        );
        let key = ContentHash::of_parts(
            "hirsel.composed-image-memo.v1",
            parts.iter().map(Vec::as_slice),
        );
        crate::working_sets::COMPOSED_IMAGES.get_or(Some(key), || {
            hirsel_core_ids::published::catch_io(|| compose(toolchain, images))
        })
    }
}
fn compose(toolchain: &Arc<CoreImage>, images: &[Arc<PackageImage>]) -> io::Result<Arc<CoreImage>> {
    let base = toolchain.directory()?;
    let base_library = toolchain.declarations()?;
    let shared = counts(&base.index, &base_library, 0);
    let mut index = base.index.as_ref().clone();
    let mut library = base_library.as_ref().clone();
    let mut headers = base.headers.as_ref().clone();
    let mut types = Types::overlay(Arc::clone(&base_library.types));
    let mut inputs = base.inputs.clone();
    let mut stamps: BTreeMap<PackageId, PackageStamp> = base
        .stamps
        .iter()
        .map(|(package, stamp)| (package.clone(), stamp.clone()))
        .collect();
    let mut test_sources = base.test_sources.clone();
    let mut files = base.files.clone();
    let mut sources = base.sources.clone();
    let mut anchors = base.anchors.clone();
    let mut offsets = base.offsets.clone();
    let mut definitions = base.definitions.clone();
    let mut columns = base.columns.clone();
    let mut values = base.values.clone();
    let mut authority = base.authority.clone();
    // The rows of the composed images, by the identity an image names them by.
    let mut decls = rustc_hash::FxHashMap::<DefPath, u32>::default();
    let mut functions = rustc_hash::FxHashMap::<DefPath, u32>::default();
    let mut constants = rustc_hash::FxHashMap::<DefPath, u32>::default();
    let mut named_definitions = rustc_hash::FxHashMap::<DefPath, u32>::default();
    let mut layers = vec![];
    let mut identities = vec![toolchain.identity];
    let mut builders = BTreeSet::new();
    let content = toolchain.content()?;
    for image in images {
        let imports = &image.imports;
        if imports.toolchain != content {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a package image was checked over another toolchain image",
            ));
        }
        let at = counts(&index, &library, files.len());
        let mut spans = Spans::default();
        for &kind in Kind::ALL {
            let k = kind as usize;
            *spans.span(kind) = Span {
                shared: shared[k],
                own: imports.own[k],
                start: at[k],
                imports: vec![],
            };
        }
        spans.span(Kind::Symbol).imports = imports
            .symbols
            .iter()
            .map(|text| Arc::make_mut(&mut index.symbols).intern(text).0)
            .collect();
        spans.span(Kind::Package).imports = imports
            .packages
            .iter()
            .map(|package| {
                (index.symbols.find(&package.name))
                    .zip(index.symbols.find(&package.version))
                    .and_then(|(name, version)| index.package(name, version))
                    .map(|key| key.0)
                    .ok_or_else(|| {
                        absent(
                            "package",
                            format_args!("{}@{}", package.name, package.version),
                        )
                    })
            })
            .collect::<io::Result<_>>()?;
        spans.span(Kind::Module).imports = imports
            .modules
            .iter()
            .map(|module| {
                index.module(module).map(|id| id.0).ok_or_else(|| {
                    absent(
                        "module",
                        format_args!("{}/{}", module.package.name, module.modules.join("/")),
                    )
                })
            })
            .collect::<io::Result<_>>()?;
        let find = |rows: &rustc_hash::FxHashMap<DefPath, u32>, what, paths: &[DefPath]| {
            paths
                .iter()
                .map(|path| rows.get(path).copied().ok_or_else(|| absent(what, path)))
                .collect::<io::Result<Vec<u32>>>()
        };
        spans.span(Kind::Decl).imports = find(&decls, "type", &imports.decls)?;
        spans.span(Kind::Function).imports = find(&functions, "function", &imports.functions)?;
        spans.span(Kind::Constant).imports = find(&constants, "constant", &imports.constants)?;
        spans.span(Kind::Definition).imports =
            find(&named_definitions, "definition", &imports.definitions)?;
        let loading = Arc::new(LoadingTypes {
            spans,
            shared: shared[Kind::Type as usize],
            entries: imports.types.clone(),
            resolved: Mutex::new(vec![None; imports.types.len()]),
            types: Mutex::new(types),
        });
        let relocation: Arc<dyn Relocate> = loading.clone();
        let resolved = relocate::with(Some(relocation), || {
            (0..loading.entries.len())
                .map(|entry| loading.resolve(entry))
                .collect::<io::Result<Vec<u32>>>()
        })?;
        let LoadingTypes {
            mut spans,
            types: loaded,
            ..
        } = Arc::into_inner(loading).expect("the type relocation is no longer active");
        types = loaded.into_inner().unwrap();
        spans.span(Kind::Type).imports = resolved;
        let constant_rows = spans.0[Kind::Constant as usize].clone();
        let relocation: Arc<dyn Relocate> = Arc::new(spans);
        let reader = Reader::relocating(
            image.root.namespace,
            image.indexed.clone(),
            Some(relocation),
        );
        let own: ImageDirectory = read(&image.store, &reader, image.root.directory)?;
        let own_library: Library = read(&image.store, &reader, own.declarations)?;
        index.import(&own.index, imports.own[Kind::Source as usize]);
        library.import(&own_library, &|constant| {
            constant_rows.ordinal(Kind::Constant, constant)
        })?;
        headers.import(&own.headers);
        let own_files = files.len()..files.len() + own.files.len();
        files.extend(own.files.iter().cloned());
        for (source, row) in own.sources.iter() {
            sources.insert(*source, row.clone());
        }
        for (at, path) in own.anchors.iter() {
            anchors.insert(*at, path.clone());
        }
        for (at, offset) in own.offsets.iter() {
            offsets.insert(*at, *offset);
        }
        for (path, record) in own.definitions.iter() {
            definitions.insert(path.clone(), *record);
        }
        for (path, parameters) in own.columns.iter() {
            columns.insert(path.clone(), parameters.clone());
        }
        for (address, value) in own.values.iter() {
            values.insert(*address, value.clone());
        }
        test_sources.extend(own.test_sources.iter().copied());
        authority.extend(own.authority.iter().map(|(p, f)| (p.clone(), f.clone())));
        let Some(package) = own.inputs.packages.first().map(|p| p.package.clone()) else {
            return Err(miss());
        };
        inputs.packages.extend(own.inputs.packages.iter().cloned());
        for (package, stamp) in &own.stamps {
            stamps.insert(package.clone(), stamp.clone());
        }
        let rows = |kind: Kind| {
            let k = kind as usize;
            at[k] as usize..(at[k] + imports.own[k]) as usize
        };
        for decl in rows(Kind::Decl) {
            decls
                .entry(library.decls[decl].path.clone())
                .or_insert(decl as u32);
        }
        for function in rows(Kind::Function) {
            functions
                .entry(library.fns[function].path.clone())
                .or_insert(function as u32);
        }
        for constant in rows(Kind::Constant) {
            constants
                .entry(library.constants[constant].path.clone())
                .or_insert(constant as u32);
        }
        for definition in rows(Kind::Definition) {
            named_definitions
                .entry(index.definition_path(DefinitionId(definition as u32)))
                .or_insert(definition as u32);
        }
        let s = Kind::Source as usize;
        layers.push(Layer {
            package,
            store: image.store.clone(),
            reader,
            files: own_files,
            sources: at[s]..at[s] + imports.own[s],
        });
        identities.push(image.identity);
        builders.extend(image.builders.iter().copied());
    }
    library.types = Arc::new(types);
    // A composition over received images is keyed apart by their builders,
    // and so is every check, record and object keyed by it.
    let identity = ContentHash::of_parts(
        "hirsel.composed-image.v1",
        identities
            .iter()
            .chain(&builders)
            .map(|identity| &identity.0[..]),
    );
    let mut table = 0;
    index.seal(identity, &mut table);
    library.seal(identity, &mut table);
    let directory = ImageDirectory {
        compiler: base.compiler,
        inputs,
        stamps,
        test_sources,
        index: Arc::new(index),
        files,
        sources,
        headers: Arc::new(headers),
        anchors,
        offsets,
        declarations: base.declarations,
        definitions,
        columns,
        values,
        diagnostics: base.diagnostics.clone(),
        incomplete: base.incomplete.clone(),
        resources: base.resources.clone(),
        authority,
    };
    let image = CoreImage {
        store: toolchain.store.clone(),
        identity,
        source_stamp: toolchain.source_stamp,
        directory_hash: ContentHash::default(),
        directory: OnceLock::new(),
        declarations: OnceLock::new(),
        files: Sparse::default(),
        bodies: Sparse::default(),
        indexed: Arc::clone(&toolchain.indexed),
        reader: Arc::clone(&toolchain.reader),
        composition: Some(Composition {
            toolchain: Arc::clone(toolchain),
            layers,
        }),
    };
    let _ = image.directory.set(Arc::new(directory));
    let _ = image.declarations.set(Arc::new(library));
    Ok(Arc::new(image))
}

impl Driver {
    /// Check the one package of `request` over `base`, the composed images
    /// of its closure, and publish its image in the request's store under
    /// `key`. Only a complete accepted check publishes.
    pub(crate) fn produce_package_image(
        &mut self,
        mut request: CheckRequest,
        base: &Arc<CoreImage>,
        key: ContentHash,
        meter: &mut Meter,
    ) -> io::Result<Option<Arc<PackageImage>>> {
        request.entry = None;
        request.library = LibraryInput::ProduceOver(Arc::clone(base));
        request.capture_sources()?;
        request.inputs.normalise(request.manifest.as_deref());
        let stamps: BTreeMap<PackageId, PackageStamp> = request
            .inputs
            .packages
            .iter()
            .map(|package| {
                stamp(package, request.manifest.as_deref(), None, false)
                    .map(|stamp| (package.package.clone(), stamp))
            })
            .collect::<io::Result<_>>()?;
        let mut inputs = request.inputs.clone();
        for package in &mut inputs.packages {
            package.sources.clear();
        }
        // The check keeps its records in a scratch store: the image's store
        // gets only what the image names, the same on every host (PKG §10).
        let store_path = std::mem::take(&mut request.store);
        let scratch = tempfile::tempdir()?;
        request.store = scratch.path().to_owned();
        let product = self.check(request, meter)?;
        let Some(library) = product.library.clone().filter(|_| product.accepted()) else {
            return Ok(None);
        };
        let toolchain = base.toolchain();
        let base_directory = base.directory()?;
        let base_library = base.declarations()?;
        let shared = counts(
            &toolchain.directory()?.index,
            &*toolchain.declarations()?,
            0,
        );
        let mut below = counts(&base_directory.index, &base_library, 0);
        // Every symbol and type past the toolchain's is named by identity.
        below[Kind::Symbol as usize] = u32::MAX;
        below[Kind::Type as usize] = u32::MAX;
        let mut own = [0; KINDS];
        for (kind, base_len, len) in product.index.ordinal_rows() {
            own[kind as usize] = len - base_len;
        }
        for (kind, len) in library.ordinal_rows() {
            own[kind as usize] = len;
        }
        own[Kind::Source as usize] = product.index.source_count() - below[Kind::Source as usize];
        own[Kind::File as usize] = product.files.len() as u32;
        let producing = Arc::new(Producing {
            shared,
            base: below,
            own,
            imports: Mutex::default(),
        });
        // A definition's constant is a bare ordinal: the encoding relocates
        // none, so its row is renumbered here.
        let mut library = (*library).clone();
        library.constant_ids = Arc::new(
            library
                .constant_ids
                .iter()
                .map(|row| {
                    row.map(|constant| producing.ordinal(Kind::Constant, constant))
                        .transpose()
                })
                .collect::<io::Result<Vec<Option<u32>>>>()?
                .into(),
        );
        let store = Store::pinned(&store_path)?;
        // Pages are named under the key, which names no path of the checking host.
        let namespace = key;
        let indexed = Arc::new(crate::image_index::DiskIndex::new(&store_path)?);
        let mut writer = crate::image_index::Writer::new(Reader::new(namespace, indexed.clone()));
        let relocation: Arc<dyn Relocate> = producing.clone();
        let (directory, declarations, sections, pages) =
            relocate::with(Some(relocation), || -> io::Result<_> {
                let mut files = Vec::new();
                let mut sources = Map::default();
                let mut offsets = Map::default();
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
                    for (i, item) in file.syntax.items.iter().enumerate() {
                        offsets.insert((file.file, i as u32), item.file_offset);
                    }
                }
                let checked = Store::cas_artifact(scratch.path())?;
                let mut definitions = Map::default();
                for (path, body) in &product.definitions {
                    store.adopt(&checked, body.record)?;
                    definitions.insert(path.clone(), body.record);
                }
                let mut anchors = Map::default();
                let first = product.index.definitions.base_len();
                for id in first..product.headers.rows.len() {
                    if let Some(header) = &product.headers.rows[id] {
                        anchors.insert(
                            (header.anchor.1, header.anchor.2),
                            product.index.definition_path(DefinitionId(id as u32)),
                        );
                    }
                }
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
                    index: Arc::new(product.index.publish_own(&mut writer)?),
                    files: writer.table(&files.into())?,
                    sources: writer.map(&sources)?,
                    headers: Arc::new(product.headers.publish_own(&product.index, &mut writer)?),
                    anchors: writer.map(&anchors)?,
                    offsets: writer.map(&offsets)?,
                    declarations: store.put(&encode(&library.publish_own(&mut writer)?)?)?,
                    definitions: writer.map(&definitions)?,
                    columns: writer
                        .map(&product.columns.requirements.clone().into_iter().collect())?,
                    values: writer.map(&product.constant_values.published())?,
                    diagnostics: Table::default(),
                    incomplete: Table::default(),
                    resources: Table::default(),
                    authority,
                };
                let declarations = directory.declarations;
                let directory = store.put(&encode(&directory)?)?;
                // The writer encodes its tables' rows as it finishes.
                let (sections, pages) = writer.finish(&store)?;
                Ok((directory, declarations, sections, pages))
            })?;
        let imports = producing.finish(
            toolchain.content()?,
            &product.index,
            &base_library,
            &library.types,
        )?;
        let imports = store.put(&encode(&imports)?)?;
        let sections_hash = store.put(&sections.encode()?)?;
        let identity = ImageRoot {
            compiler: self.compiler.checker().0,
            directory,
            namespace,
            source_stamp: key,
            sections: sections_hash,
            imports: Some(imports),
        }
        .publish(&store, declarations, &sections.pages)?;
        indexed.publish(identity, sections, pages);
        crate::store::collect::commit_entry(&store_path)?;
        meter.finish("package image publication");
        PackageImage::open(self.compiler, &store_path, key, vec![])
    }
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
