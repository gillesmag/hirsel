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

const KINDS: usize = Kind::ALL.len();
type Counts = [u32; KINDS];
/// The image format an image key names.
const FORMAT: u32 = 1;

/// One composed package image: where its records are and how they are read.
pub(crate) struct Layer {
    package: PackageId,
    store: Store,
    reader: Arc<Reader>,
    files: std::ops::Range<usize>,
    sources: std::ops::Range<u32>,
}
/// The package images composed over a toolchain image, children first.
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

/// The producer's side of an image's numbering: the checking request's
/// ordinals to the image's, listing each row of another image as it is named.
struct Producing {
    /// The toolchain image's rows.
    shared: Counts,
    /// Where the rows of the images the package was checked over end.
    base: Counts,
    own: Counts,
    imports: Mutex<[Imported; KINDS]>,
}
#[derive(Default)]
struct Imported {
    rows: Vec<u32>,
    places: rustc_hash::FxHashMap<u32, u32>,
}
impl Relocate for Producing {
    fn ordinal(&self, kind: Kind, ordinal: u32) -> io::Result<u32> {
        let k = kind as usize;
        // A file ordinal counts the request's files, and so the image's.
        if kind == Kind::File || ordinal == u32::MAX || ordinal < self.shared[k] {
            return Ok(ordinal);
        }
        if let Some(local) = ordinal.checked_sub(self.base[k]) {
            // A row range ends one past its last row.
            if local < self.own[k] || (local == self.own[k] && !named(kind)) {
                return Ok(self.shared[k] + local);
            }
            return Err(io::Error::other(format!(
                "internal error: a package image row names {} row {ordinal} past its package's",
                kind.name()
            )));
        }
        if !named(kind) {
            return Err(io::Error::other(format!(
                "internal error: a package image row names {} row {ordinal} of another image",
                kind.name()
            )));
        }
        let mut imports = self.imports.lock().unwrap();
        let Imported { rows, places } = &mut imports[k];
        let place = *places.entry(ordinal).or_insert_with(|| {
            rows.push(ordinal);
            rows.len() as u32 - 1
        });
        Ok(self.shared[k] + self.own[k] + place)
    }
}
impl Producing {
    fn finish(
        self: &Arc<Self>,
        toolchain: ContentHash,
        index: &NameIndex,
        base: &Library,
        types: &Types,
    ) -> io::Result<Imports> {
        // A type's kind names further types, declarations and symbols.
        let mut entries = vec![];
        loop {
            let next = self.imports.lock().unwrap()[Kind::Type as usize]
                .rows
                .get(entries.len())
                .copied();
            let Some(ty) = next else { break };
            let kind = types.kind(TyId(ty)).clone();
            let relocation: Arc<dyn Relocate> = self.clone();
            entries.push(relocate::with(Some(relocation), || encode(&kind))?);
        }
        let imports = self.imports.lock().unwrap();
        let rows = |kind: Kind| imports[kind as usize].rows.iter().map(|&row| row as usize);
        let text = |symbol| index.symbols.text(symbol).to_owned();
        Ok(Imports {
            toolchain,
            own: self.own.to_vec(),
            symbols: rows(Kind::Symbol)
                .map(|s| text(hirsel_core_syntax::Symbol(s as u32)))
                .collect(),
            types: entries,
            decls: rows(Kind::Decl)
                .map(|d| base.decls[d].path.clone())
                .collect(),
            functions: rows(Kind::Function)
                .map(|f| base.fns[f].path.clone())
                .collect(),
            constants: rows(Kind::Constant)
                .map(|c| base.constants[c].path.clone())
                .collect(),
            definitions: rows(Kind::Definition)
                .map(|d| index.definition_path(DefinitionId(d as u32)))
                .collect(),
            modules: rows(Kind::Module)
                .map(|m| index.module_path(ModuleId(m as u32)))
                .collect(),
            packages: rows(Kind::Package)
                .map(|p| {
                    let package = index.packages[p];
                    PackageId {
                        name: text(package.name),
                        version: text(package.version),
                    }
                })
                .collect(),
        })
    }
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
        if root.compiler != hirsel_compiler_id::checker(compiler).0 || root.source_stamp != key {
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
    /// `images` composed over `toolchain`, each after the images it names.
    pub fn compose(
        toolchain: &Arc<CoreImage>,
        images: &[Arc<PackageImage>],
    ) -> io::Result<Arc<CoreImage>> {
        hirsel_core_ids::published::catch_io(|| compose(toolchain, images))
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
    let mut values = base.values.clone();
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
        for (address, value) in own.values.iter() {
            values.insert(*address, value.clone());
        }
        test_sources.extend(own.test_sources.iter().copied());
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
        values,
        diagnostics: base.diagnostics.clone(),
        incomplete: base.incomplete.clone(),
        resources: base.resources.clone(),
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
        let store = Store::new(&store_path)?;
        // Pages are named under the key, which names no path of the checking host.
        let namespace = key;
        let indexed = Arc::new(crate::image_index::DiskIndex::new(&store_path)?);
        let mut writer = crate::image_index::Writer::new(Reader::new(namespace, indexed.clone()));
        let relocation: Arc<dyn Relocate> = producing.clone();
        let (directory, sections, pages) =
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
                let checked = Store::new(scratch.path())?;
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
                let directory = ImageDirectory {
                    test_sources: product
                        .files
                        .iter()
                        .filter(|f| f.test_source)
                        .map(|f| f.file)
                        .collect(),
                    compiler: hirsel_compiler_id::checker(self.compiler).0,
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
                    values: writer.map(&product.constant_values.published())?,
                    diagnostics: Table::default(),
                    incomplete: Table::default(),
                    resources: Table::default(),
                };
                let directory = store.put(&encode(&directory)?)?;
                // The writer encodes its tables' rows as it finishes.
                let (sections, pages) = writer.finish(&store)?;
                Ok((directory, sections, pages))
            })?;
        let imports = producing.finish(
            toolchain.content()?,
            &product.index,
            &base_library,
            &library.types,
        )?;
        let imports = store.put(&encode(&imports)?)?;
        let sections_hash = store.put(&sections.encode()?)?;
        let identity = store.put(&encode(&ImageRoot {
            compiler: hirsel_compiler_id::checker(self.compiler).0,
            directory,
            namespace,
            source_stamp: key,
            sections: sections_hash,
            imports: Some(imports),
        })?)?;
        indexed.publish(identity, sections, pages);
        store.select("image-root", identity)?;
        meter.finish("package image publication");
        PackageImage::open(self.compiler, &store_path, key, vec![])
    }
}

/// A package's image key: its stamp, the toolchain's content identity and, in alias
/// order, each binding's alias with the key of the package it selects.
fn image_key(
    compiler: hirsel_core_ids::CompilerIdentity,
    stamp: ContentHash,
    toolchain: ContentHash,
    children: &[(&String, ContentHash)],
) -> io::Result<ContentHash> {
    Ok(ContentHash::of_parts(
        "hirsel.package-image-key.v1",
        [
            &hirsel_compiler_id::checker(compiler).0.0[..],
            &FORMAT.to_le_bytes(),
            &stamp.0,
            &toolchain.0,
            &encode(&children)?,
        ],
    ))
}
/// The aliases a package's source names its dependencies by: those its
/// manifest gives, and the last name component of each dependency without one.
fn bindings(package: &PackageManifest) -> BTreeMap<String, PackageId> {
    let mut aliases = package
        .namespace
        .as_ref()
        .map(|namespace| namespace.aliases.clone())
        .unwrap_or_default();
    for dependency in &package.dependencies {
        if !aliases.values().any(|named| named == dependency) {
            let short = dependency
                .name
                .rsplit('/')
                .next()
                .unwrap_or(&dependency.name);
            aliases
                .entry(short.to_owned())
                .or_insert_with(|| dependency.clone());
        }
    }
    aliases
}

/// The directory, below the user's images, of the images that rest on
/// `builders`' received images.
fn resting(images: &Path, builders: &[ContentHash]) -> PathBuf {
    let id = ContentHash::of_parts(
        "hirsel.image-builders.v1",
        builders.iter().map(|builder| &builder.0[..]),
    );
    images.join(RECEIVED).join(id.to_string())
}
/// Where received images, their records and their pages are kept, apart
/// from the images this host checked.
const RECEIVED: &str = "received";

/// Whether `package` has an image (PKG §10): a published package, or a
/// toolchain library other than `core` and `std` read from its installed
/// archive.
pub fn has_image(package: &PackageManifest) -> bool {
    let Some(namespace) = &package.namespace else {
        return false;
    };
    namespace.root.is_some()
        || (package.toolchain
            && !["core", "std"].contains(&package.package.name.as_str())
            && !package.sources.is_empty()
            && package
                .sources
                .iter()
                .all(|source| source.captured.as_ref().is_some_and(|c| !c.on_disk)))
}

/// Where a request's package images are kept, one store per image key.
pub struct ImageStores<'a> {
    /// Directories of images this host checked or its toolchain shipped,
    /// opened in order and never written.
    pub checked: &'a [PathBuf],
    /// The directory a missing image is produced in, opened last.
    pub produced: &'a Path,
}

/// The images of a request's imaged packages, each opened by its key or
/// produced on a miss, children first.
struct Images<'a> {
    compiler: hirsel_core_ids::CompilerIdentity,
    request: &'a CheckRequest,
    toolchain: &'a Arc<CoreImage>,
    stores: &'a ImageStores<'a>,
    /// The build or test request's remote, the only way to a received image.
    remote: Option<&'a crate::store::remote::Remote>,
    /// The source files checked to produce the images that missed.
    files: usize,
    /// Each imaged package's key, image and the packages below it in
    /// composition order, itself last; `None` for one without an image.
    done: BTreeMap<PackageId, Option<(ContentHash, Arc<PackageImage>, Vec<PackageId>)>>,
}
impl Images<'_> {
    fn imaged(&self, package: &PackageId) -> Option<&PackageManifest> {
        self.request
            .inputs
            .packages
            .iter()
            .find(|p| &p.package == package && has_image(p))
    }
    fn image(&mut self, package: &PackageId, meter: &mut Meter) -> io::Result<bool> {
        if let Some(done) = self.done.get(package) {
            return Ok(done.is_some());
        }
        let manifest = self.imaged(package).expect("an imaged package").clone();
        // A cycle of imaged packages has no image: the request refuses it.
        self.done.insert(package.clone(), None);
        let mut children = vec![];
        let mut below: Vec<PackageId> = vec![];
        let mut rests = BTreeSet::new();
        for (alias, child) in &bindings(&manifest) {
            if self.imaged(child).is_none() {
                continue;
            }
            if !self.image(child, meter)? {
                return Ok(false);
            }
            let (key, image, closure) = self.done[child].as_ref().unwrap();
            rests.extend(image.builders.iter().copied());
            children.push((alias.clone(), *key));
            for package in closure {
                if !below.contains(package) {
                    below.push(package.clone());
                }
            }
        }
        let mut input = self.request.clone();
        input.inputs.packages = vec![manifest];
        // An image records no ceiling: each request applies its own (§11).
        if let Some(namespace) = &mut input.inputs.packages[0].namespace {
            namespace.authority.clear();
        }
        input.entry = None;
        input.capture_sources()?;
        input.inputs.normalise(input.manifest.as_deref());
        let stamp = stamp(
            &input.inputs.packages[0],
            input.manifest.as_deref(),
            None,
            false,
        )?;
        let children: Vec<_> = children.iter().map(|(alias, key)| (alias, *key)).collect();
        let key = image_key(
            self.compiler,
            stamp.hash,
            self.toolchain.content()?,
            &children,
        )?;
        // An image checked over received images is kept with them, under
        // their builders, and is one of theirs for every later use.
        let rests: Vec<ContentHash> = rests.into_iter().collect();
        let name = key.to_string();
        let path = match rests.is_empty() {
            true => self.stores.produced.join(&name),
            false => resting(self.stores.produced, &rests).join(&name),
        };
        // A damaged image is a miss, like an absent one.
        let mut image = None;
        if rests.is_empty() {
            for store in self.stores.checked {
                image = PackageImage::open(self.compiler, &store.join(&name), key, vec![])
                    .unwrap_or(None);
                if image.is_some() {
                    break;
                }
            }
        }
        if image.is_none() {
            image = PackageImage::open(self.compiler, &path, key, rests.clone()).unwrap_or(None);
        }
        if image.is_none() {
            image = self.received(key)?;
        }
        if image.is_none() {
            let base = CoreImage::compose(self.toolchain, &self.images(&below))?;
            input.store = path.clone();
            self.files += input.inputs.packages[0].sources.len();
            // Checked as the checker: no record names a host's code generator.
            image = Driver::new(hirsel_compiler_id::checker(self.compiler))
                .produce_package_image(input, &base, key, meter)?
                .map(|image| {
                    // A builder signs only images its own checker produced.
                    if let Some(remote) = self.remote {
                        remote.offer_image(&path, key, rests.clone());
                    }
                    PackageImage::open(self.compiler, &path, key, rests)
                })
                .transpose()?
                .flatten();
        }
        let Some(image) = image else {
            return Ok(false);
        };
        below.push(package.clone());
        self.done.insert(package.clone(), Some((key, image, below)));
        Ok(true)
    }
    /// The image under `key` that a trusted checker signed, received or kept
    /// from an earlier request, with each page checked against its digest and
    /// its root against the format before it opens.
    fn received(&self, key: ContentHash) -> io::Result<Option<Arc<PackageImage>>> {
        let Some(remote) = self.remote else {
            return Ok(None);
        };
        let store = Store::new(&self.stores.produced.join(RECEIVED))?;
        let Some(offer) = remote.package_image(&store, key)? else {
            return Ok(None);
        };
        let path = resting(self.stores.produced, &offer.builders).join(key.to_string());
        let open = || PackageImage::open(self.compiler, &path, key, offer.builders.clone());
        let mut image = open()?;
        if image.is_none() && remote.receive_image(&store, &offer, &path)? {
            image = open()?;
        }
        Ok(image.filter(|image| image.identity == offer.root))
    }
    fn images(&self, packages: &[PackageId]) -> Vec<Arc<PackageImage>> {
        packages
            .iter()
            .map(|package| Arc::clone(&self.done[package].as_ref().unwrap().1))
            .collect()
    }
}

/// Give `request` the checked images of its imaged packages other than
/// `member`, composed over its toolchain image (PKG §10). Each is opened by
/// key from `stores`; a miss is produced there, children first. Only with
/// `remote`, a build or test request's, does it read or produce an image
/// resting on a received one: every other caller uses only images this host
/// checked or its toolchain shipped. The reply is the number of source files
/// checked to produce the images that missed. `None` leaves the request as
/// it was: a refused package has no image, and the request reports the
/// refusal from source.
pub fn use_package_images(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: &mut CheckRequest,
    member: &PackageId,
    stores: &ImageStores<'_>,
    remote: Option<&crate::store::remote::Remote>,
    meter: &mut Meter,
) -> io::Result<Option<usize>> {
    let (toolchain, reachable) = match &request.library {
        LibraryInput::Image(image) => (Arc::clone(image), false),
        LibraryInput::ReachableImage(image) => (Arc::clone(image), true),
        _ => return Ok(None),
    };
    let imaged: Vec<PackageId> = request
        .inputs
        .packages
        .iter()
        .filter(|p| &p.package != member && has_image(p))
        .map(|p| p.package.clone())
        .collect();
    if imaged.is_empty() || toolchain.composition.is_some() {
        return Ok(None);
    }
    let mut images = Images {
        compiler,
        request,
        toolchain: &toolchain,
        stores,
        remote,
        files: 0,
        done: BTreeMap::new(),
    };
    let mut order: Vec<PackageId> = vec![];
    for package in &imaged {
        if !images.image(package, meter)? {
            return Ok(None);
        }
        for below in &images.done[package].as_ref().unwrap().2 {
            if !order.contains(below) {
                order.push(below.clone());
            }
        }
    }
    let files = images.files;
    let composed_images = images.images(&order);
    if let Some(remote) = remote {
        let builders: Vec<ContentHash> = composed_images
            .iter()
            .flat_map(|image| image.builders.iter().copied())
            .collect();
        remote.rests_on(&builders);
    }
    let composed = CoreImage::compose(&toolchain, &composed_images)?;
    for package in &mut request.inputs.packages {
        if order.contains(&package.package) {
            package.sources.clear();
        }
    }
    request.library = if reachable {
        LibraryInput::ReachableImage(composed)
    } else {
        LibraryInput::Image(composed)
    };
    Ok(Some(files))
}
