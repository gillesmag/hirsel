//! A definition's checked body, kept with its result.
use super::*;
use hirsel_core_front::authority_dependencies::Dependencies;
/// A body and its result are kept together: CoreIR ids refer only to this module.
/// Callee rows are signature-only imports, so a callee-body edit does not alter it.
///
/// A product read back from its record holds only its head; its IR is read
/// through `get_body` on the first [`DefinitionProduct::ir`] demand.
pub struct DefinitionProduct {
    pub definition: DefPath,
    pub check: CoreCheck,
    ir: std::sync::OnceLock<Box<Module>>,
    /// Where a record-backed product's IR is read from on demand.
    ir_source: Option<IrSource>,
    /// Set once `read_ir` detects damage and retires the record, so a retained
    /// working set never reuses this product on a later request.
    damaged: std::sync::atomic::AtomicBool,
    /// The hash of `ir`'s serialization: its body record's module part,
    /// set when the record is framed.
    ir_hash: ContentHash,
    pub key: DefinitionKey,
    pub anchors: BTreeMap<ItemAt, DefPath>,
    pub incomplete: Vec<Incomplete>,
    /// The body record's address: the content hash of this product as published.
    pub record: ContentHash,
    /// The links authority follows from this body (`authority_dependencies`),
    /// computed from its module when it is checked and kept in its record's
    /// head, so authority never reads a body's IR. Empty for a body with no
    /// function or one that is refused or incomplete.
    pub(crate) authority: Arc<Dependencies>,
    /// Whether the module imports a scoped result convention (an accessor
    /// signature with no body), kept in its record's head so an instance
    /// walk decides whether it must resolve views without reading the IR.
    pub(crate) imports_views: bool,
}
/// A cached body record whose IR failed verification behind a valid head.
/// When `library_image` is false, the damaged head has already been retired
/// from the local store and a caller with the request's sources can re-check
/// and heal it inline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DamagedBody {
    pub library_image: bool,
    message: String,
}

impl DamagedBody {
    pub fn recoverable(message: String) -> Self {
        Self {
            library_image: false,
            message,
        }
    }
}

pub(crate) fn damaged_body_of(error: &io::Error) -> Option<DamagedBody> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<DamagedBody>())
        .cloned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileProduct {
    pub(crate) test_source: bool,
    pub module: ModuleId,
    /// This file's occurrence in the index: sites in it name it.
    pub file: SourceId,
    /// Its path relative to the request's manifest, when it has one.
    pub name: Option<String>,
    pub(crate) logical: String,
    pub source: ContentHash,
    pub syntax: Arc<SyntaxFile>,
    pub(crate) type_bindings: BTreeMap<hirsel_core_syntax::NodeId, hirsel_core_resolve::Target>,
    pub names: Vec<Definition>,
}

impl std::fmt::Display for DamagedBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DamagedBody {}

/// Whether `error` (or any error in its source chain) is a recoverable local
/// cache [`DamagedBody`] error whose damaged record has already been retired.
pub fn is_recoverable_damaged_body(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(err) = current {
        if let Some(damaged) = err.downcast_ref::<DamagedBody>() {
            return !damaged.library_image;
        }
        if let Some(io_err) = err.downcast_ref::<io::Error>()
            && let Some(inner) = io_err.get_ref()
            && let Some(damaged) = inner.downcast_ref::<DamagedBody>()
        {
            return !damaged.library_image;
        }
        current = err.source();
    }
    false
}

/// The store a record-backed product's IR is read from, and for an image
/// body the reader its published descriptors decode through.
pub(crate) struct IrSource {
    pub store: Store,
    pub reader: Option<Arc<hirsel_core_ids::published::Reader>>,
}
impl DefinitionProduct {
    pub(crate) fn rebind_ir_store(&mut self, store: &Store) {
        if let Some(source) = &mut self.ir_source {
            source.store = store.clone();
        }
    }
    pub(crate) fn is_damaged(&self) -> bool {
        self.damaged.load(std::sync::atomic::Ordering::Acquire)
    }
}
/// The hash a body record's module part would have, for a module no
/// record carries: an instance's materialized body, serialized into
/// `scratch`, which a caller reuses across modules. A stream into the
/// hasher costs a dispatched write per encoded field.
pub(crate) fn ir_hash(module: &Module, scratch: &mut Vec<u8>) -> io::Result<ContentHash> {
    scratch.clear();
    hirsel_core_ir::write_compact_module(scratch, module)?;
    Ok(Store::ir_hash(scratch))
}

/// A body record's IR part: the module, then its debug rows.
pub(super) fn decode_ir(part: &[u8]) -> Option<Module> {
    let (mut module, rows) = encoding::read_compact_prefix::<Module>(part).ok()?;
    hirsel_core_ir::debug_bundle::DebugRows::put(&mut module, encoding::read_compact(rows).ok()?)?;
    Some(module)
}

// A marker on each refusal leaves the empty sequence byte-identical.
// Old rows began with a short rule length, never this marker.
const REFUSAL_VERSION: u32 = 0x5246_0002;

fn write_refusals<S: serde::Serializer>(
    rows: &[Refusal],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeSeq;
    let mut seq = serializer.serialize_seq(Some(rows.len()))?;
    for row in rows {
        seq.serialize_element(&(REFUSAL_VERSION, row))?;
    }
    seq.end()
}

fn read_refusals<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Refusal>, D::Error> {
    #[derive(Deserialize)]
    struct Versioned(#[serde(deserialize_with = "version")] (), Refusal);
    fn version<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
        if u32::deserialize(d)? != REFUSAL_VERSION {
            return Err(serde::de::Error::custom("obsolete refused check"));
        }
        Ok(())
    }
    Ok(Vec::<Versioned>::deserialize(deserializer)?
        .into_iter()
        .map(|v| v.1)
        .collect())
}

// Borrow the native result tables for output. No cloned IR, resolver scratch or text.
// Sites are canonical: each site with an anchor names it by its position in `anchors`.
#[derive(Serialize)]
struct DiskCheckRef<'a> {
    anchors: Vec<&'a DefPath>,
    key: &'a DefinitionKey,
    definition: &'a DefPath,
    #[serde(serialize_with = "write_refusals")]
    refusals: std::borrow::Cow<'a, [Refusal]>,
    resource_refusal: Option<std::borrow::Cow<'a, hirsel_core_front::ResourceRefusal>>,
    incomplete: std::borrow::Cow<'a, [Incomplete]>,
    counts: [u64; 6],
    template: &'a Option<hirsel_core_front::GenericTemplate>,
    flow: std::borrow::Cow<'a, hirsel_core_front::FlowFacts>,
    function: Option<u32>,
    constructor_types: &'a std::collections::BTreeSet<DefPath>,
    authority: &'a Dependencies,
    imports_views: bool,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    computed: &'a BTreeSet<DefPath>,
    #[serde(skip)]
    columns: std::borrow::Cow<'a, hirsel_core_front::ColumnsChecks>,
}
impl<'a> DiskCheckRef<'a> {
    /// A site is a byte offset from its item's start and the key covers only
    /// the body's own item, so a body, whose refusals and gaps are reported
    /// from its record, must cite no other item.
    fn of(d: &'a DefinitionProduct) -> io::Result<Self> {
        use std::borrow::Cow;
        let c = d.check.counts;
        if d.anchors.is_empty() {
            return Ok(Self {
                anchors: Vec::new(),
                key: &d.key,
                definition: &d.definition,
                refusals: Cow::Borrowed(&d.check.refusals),
                resource_refusal: d.check.resource_refusal.as_ref().map(Cow::Borrowed),
                incomplete: Cow::Borrowed(&d.incomplete),
                counts: [c.nodes, c.uses, c.places, c.calls, c.types, c.bytes],
                template: &d.check.template,
                flow: Cow::Borrowed(&d.check.flow),
                function: d.check.function.map(|f| f.0),
                constructor_types: &d.check.constructor_types,
                authority: &d.authority,
                imports_views: d.imports_views,
                computed: &d.check.computed,
                columns: Cow::Borrowed(&d.check.columns),
            });
        }
        let mut anchors: Vec<&DefPath> = d.anchors.values().collect();
        anchors.sort_unstable();
        anchors.dedup();
        if let Some(other) = anchors.iter().find(|p| **p != &d.definition) {
            return Err(io::Error::other(format!(
                "internal error: the checked body `{}` cites a site in `{other}`",
                d.definition
            )));
        }
        let canonical = |site: &mut Site| {
            if let Some(path) = item_at(site).and_then(|at| d.anchors.get(&at)) {
                site.module = ANCHORED_MODULE;
                site.source = Some(ANCHORED);
                site.item = anchors.binary_search(&path).unwrap() as u32;
            }
        };
        let mut refusals = d.check.refusals.clone();
        for r in &mut refusals {
            canonical(&mut r.primary);
            r.causal.iter_mut().for_each(|c| canonical(&mut c.site));
        }
        let mut resource_refusal = d.check.resource_refusal.clone();
        if let Some(r) = &mut resource_refusal {
            canonical(&mut r.site);
        }
        let mut incomplete = d.incomplete.clone();
        for g in &mut incomplete {
            canonical(&mut g.primary);
            g.causal.iter_mut().for_each(canonical);
        }
        let mut columns = d.check.columns.clone();
        for call in &mut columns.calls {
            canonical(&mut call.site);
        }
        let mut flow = d.check.flow.clone();
        for (site, _) in &mut flow.stages {
            canonical(site);
        }
        if let Some(admit) = &mut flow.admits {
            canonical(&mut admit.at);
        }
        for (site, _) in &mut flow.noalloc_calls {
            canonical(site);
        }
        Ok(Self {
            anchors,
            key: &d.key,
            definition: &d.definition,
            refusals: Cow::Owned(refusals),
            resource_refusal: resource_refusal.map(Cow::Owned),
            incomplete: Cow::Owned(incomplete),
            counts: [c.nodes, c.uses, c.places, c.calls, c.types, c.bytes],
            template: &d.check.template,
            flow: Cow::Owned(flow),
            function: d.check.function.map(|f| f.0),
            constructor_types: &d.check.constructor_types,
            authority: &d.authority,
            imports_views: d.imports_views,
            computed: &d.check.computed,
            columns: Cow::Owned(columns),
        })
    }
}
#[derive(Deserialize)]
pub(crate) struct DiskCheck {
    anchors: Vec<DefPath>,
    key: DefinitionKey,
    definition: DefPath,
    #[serde(deserialize_with = "read_refusals")]
    refusals: Vec<Refusal>,
    resource_refusal: Option<hirsel_core_front::ResourceRefusal>,
    incomplete: Vec<Incomplete>,
    counts: [u64; 6],
    template: Option<hirsel_core_front::GenericTemplate>,
    flow: hirsel_core_front::FlowFacts,
    pub(super) function: Option<u32>,
    constructor_types: std::collections::BTreeSet<DefPath>,
    authority: Dependencies,
    imports_views: bool,
}

pub(crate) fn visit_head_sites(
    check: &CoreCheck,
    incomplete: &[Incomplete],
    visit: &mut impl FnMut(&Site),
) {
    for r in &check.refusals {
        visit(&r.primary);
        for cause in &r.causal {
            visit(&cause.site);
        }
    }
    if let Some(r) = &check.resource_refusal {
        visit(&r.site);
    }
    for g in incomplete {
        visit(&g.primary);
        for site in &g.causal {
            visit(site);
        }
    }
    for (site, _) in &check.flow.stages {
        visit(site);
    }
    for call in &check.columns.calls {
        visit(&call.site);
    }
    if let Some(admit) = &check.flow.admits {
        visit(&admit.at);
    }
    for (site, _) in &check.flow.noalloc_calls {
        visit(site);
    }
}

pub(crate) type DecodedHead = (
    DiskCheck,
    BTreeSet<DefPath>,
    hirsel_core_front::ColumnsChecks,
);

/// Optional suffixes: computed reads, then the Columns instance checks.
pub(crate) fn decode_head(bytes: &[u8]) -> Option<DecodedHead> {
    let (disk, suffix) = encoding::read_compact_prefix(bytes).ok()?;
    if suffix.is_empty() {
        return Some((disk, BTreeSet::new(), Default::default()));
    }
    let (computed, suffix): (BTreeSet<DefPath>, _) = encoding::read_compact_prefix(suffix).ok()?;
    let columns = if suffix.is_empty() {
        if computed.is_empty() {
            return None;
        }
        Default::default()
    } else {
        let columns: hirsel_core_front::ColumnsChecks = encoding::read_compact(suffix).ok()?;
        if columns.is_empty() {
            return None;
        }
        columns
    };
    Some((disk, computed, columns))
}

impl DefinitionProduct {
    /// A freshly checked body. Its record is framed at publication
    /// (`frame`), which sets `ir_hash` and `record`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fresh(
        definition: DefPath,
        check: CoreCheck,
        ir: Module,
        key: DefinitionKey,
        anchors: BTreeMap<ItemAt, DefPath>,
        incomplete: Vec<Incomplete>,
    ) -> Self {
        let authority = match check.function {
            Some(root) if check.refusals.is_empty() && incomplete.is_empty() => {
                hirsel_core_front::authority_dependencies::dependencies(
                    &ir,
                    root,
                    check.template.as_ref(),
                )
            }
            _ => Dependencies::default(),
        };
        Self {
            authority: Arc::new(authority),
            imports_views: crate::instances::view_results::has_imports(&ir),
            definition,
            check,
            ir: Box::new(ir).into(),
            ir_source: None,
            damaged: std::sync::atomic::AtomicBool::new(false),
            ir_hash: ContentHash::default(),
            key,
            anchors,
            incomplete,
            record: ContentHash::default(),
        }
    }
    /// A freshly checked body, framed and written into `store` directly from `&ir`
    /// without taking ownership of `Module` so the caller's `Emitter` can reuse its
    /// backing allocations for the next body.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fresh_published(
        definition: DefPath,
        check: CoreCheck,
        ir: &Module,
        key: DefinitionKey,
        anchors: BTreeMap<ItemAt, DefPath>,
        incomplete: Vec<Incomplete>,
        store: &Store,
    ) -> io::Result<Self> {
        let authority = match check.function {
            Some(root) if check.refusals.is_empty() && incomplete.is_empty() => {
                hirsel_core_front::authority_dependencies::dependencies(
                    ir,
                    root,
                    check.template.as_ref(),
                )
            }
            _ => Dependencies::default(),
        };
        let mut product = Self {
            authority: Arc::new(authority),
            imports_views: crate::instances::view_results::has_imports(ir),
            definition,
            check,
            ir: std::sync::OnceLock::new(),
            ir_source: None,
            damaged: std::sync::atomic::AtomicBool::new(false),
            ir_hash: ContentHash::default(),
            key,
            anchors,
            incomplete,
            record: ContentHash::default(),
        };
        let framed = product.frame_with_ir(ir)?;
        store.write_framed(product.record, framed)?;
        product.ir_source = Some(IrSource {
            store: store.clone(),
            reader: None,
        });
        Ok(product)
    }
    /// Frame this fresh product's body record, write it to `store`, and
    /// drop the module it held: later reads decode it from the record, so
    /// checking a package never holds every checked body's module at once.
    pub(crate) fn publish_into(&mut self, store: &Store) -> io::Result<()> {
        let framed = self.frame()?;
        store.write_framed(self.record, framed)?;
        self.ir = std::sync::OnceLock::new();
        self.ir_source = Some(IrSource {
            store: store.clone(),
            reader: None,
        });
        Ok(())
    }
    /// The body record (`DiskCheck`): its head, then the serialization of
    /// the module the emitter has, encoded once, then the module's debug
    /// rows. The module's hash is `ir_hash`.
    fn frame(&mut self) -> io::Result<crate::store::Framed> {
        let ir = self.ir.get().expect("a fresh product holds its IR");
        let checked = DiskCheckRef::of(self)?;
        let (record, ir_hash, bytes) = frame_parts(&checked, ir)?;
        self.record = record;
        self.ir_hash = ir_hash;
        Ok(bytes)
    }
    fn frame_with_ir(&mut self, ir: &Module) -> io::Result<crate::store::Framed> {
        let checked = DiskCheckRef::of(self)?;
        let (record, ir_hash, bytes) = frame_parts(&checked, ir)?;
        self.record = record;
        self.ir_hash = ir_hash;
        Ok(bytes)
    }
    /// A published body record's head read back under its address
    /// (`Store::get_body_head`). Its IR is read from `source` on demand.
    pub(crate) fn from_head(
        head: &crate::store::Head,
        record: ContentHash,
        decode: impl FnOnce(&[u8]) -> Option<DecodedHead>,
        source: IrSource,
    ) -> Option<Self> {
        let (disk, computed, columns) = decode(head.head())?;
        let [nodes, uses, places, calls, types, bytes] = disk.counts;
        Some(Self {
            record,
            authority: Arc::new(disk.authority),
            imports_views: disk.imports_views,
            definition: disk.definition,
            anchors: (0u32..)
                .zip(disk.anchors)
                .map(|(i, path)| ((ANCHORED, i), path))
                .collect(),
            key: disk.key,
            incomplete: disk.incomplete,
            ir_hash: head.ir_hash,
            ir: std::sync::OnceLock::new(),
            ir_source: Some(source),
            damaged: std::sync::atomic::AtomicBool::new(false),
            check: CoreCheck {
                refusals: disk.refusals,
                resource_refusal: disk.resource_refusal,
                gaps: vec![],
                function: disk.function.map(hirsel_core_ir::FuncId),
                template: disk.template,
                flow: disk.flow,
                columns,
                constructor_types: disk.constructor_types,
                computed,
                counts: hirsel_core_front::Counts {
                    nodes,
                    uses,
                    places,
                    calls,
                    types,
                    bytes,
                },
            },
        })
    }
    /// The body's module. A record-backed product reads it once, through
    /// `get_body`, the only IR reader. A record whose IR fails its check
    /// behind the head this product was read from is removed, so the next
    /// request misses it and checks the body again (a library image's needs
    /// a rebuild); this request refuses with the record's path.
    pub fn ir(&self) -> io::Result<&Module> {
        if let Some(ir) = self.ir.get() {
            return Ok(ir);
        }
        let ir = self.read_ir()?;
        Ok(self.ir.get_or_init(|| Box::new(ir)))
    }
    /// The body's module, read without keeping it: a walk that visits every
    /// reached body (reach, materialization) holds one decoding at a time.
    pub(crate) fn transient_ir(&self) -> io::Result<std::borrow::Cow<'_, Module>> {
        match self.ir.get() {
            Some(ir) => Ok(std::borrow::Cow::Borrowed(ir)),
            None => self.read_ir().map(std::borrow::Cow::Owned),
        }
    }
    fn read_ir(&self) -> io::Result<Module> {
        let source = self
            .ir_source
            .as_ref()
            .expect("a product without its IR has a record");
        let ir = source
            .store
            .get_body(self.record)?
            .filter(|body| body.ir_hash == self.ir_hash)
            .and_then(|body| match &source.reader {
                Some(reader) => reader.decode_unrelocated(|| decode_ir(body.ir())),
                None => decode_ir(body.ir()),
            });
        let Some(ir) = ir else {
            self.damaged
                .store(true, std::sync::atomic::Ordering::Release);
            source.store.remove_damaged(self.record)?;
            let library_image = source.reader.is_some();
            let next = match library_image {
                false => "the next request checks the body again",
                true => "the library image needs a rebuild",
            };
            return Err(io::Error::other(DamagedBody {
                library_image,
                message: format!(
                    "the body record {} of `{}` is damaged behind its head; it is removed, and {next}",
                    source.store.describe(self.record),
                    self.definition
                ),
            }));
        };
        Ok(ir)
    }
    /// The hash of `ir`'s serialization, as its record's module part.
    pub fn ir_hash(&self) -> ContentHash {
        self.ir_hash
    }
}

/// A body record checked under the current key: the one the prior
/// publication's live row names when the row carries the key, else the one
/// the key's pointer names, which an earlier request of another shape wrote.
/// The record's own path and key must match; anything else is a miss. Only
/// its head is read; its IR is read on demand. A key pointer hashed for the
/// lookup is left in `pointer`.
#[allow(clippy::too_many_arguments)]
pub(super) fn prior_definition(
    store: &Store,
    prior: &check_index::ProgramIndex,
    path: &DefPath,
    key: &DefinitionKey,
    key_hash: ContentHash,
    pointer: &mut Option<ContentHash>,
    verify_ir: bool,
) -> io::Result<Option<DefinitionProduct>> {
    let record = match prior.live(path) {
        Some((row_key, record)) if row_key == key_hash => Some(record),
        _ => {
            let at = check_index::key_pointer(path, key_hash)?;
            *pointer = Some(at);
            check_index::keyed_record(store, at)?
        }
    };
    let Some(record) = record else {
        return Ok(None);
    };
    Ok(body_record(store, record, path, verify_ir)?.filter(|product| product.key == *key))
}
/// The body record a live row of the prior publication names, when it is
/// the record of `path`. Its key is the key under the prior shape.
pub(super) fn recorded_definition(
    store: &Store,
    prior: &check_index::ProgramIndex,
    path: &DefPath,
    source: ContentHash,
    retained: Option<(&Arc<DefinitionProduct>, &check_index::Row)>,
    verify_ir: bool,
) -> io::Result<Option<(Arc<DefinitionProduct>, ContentHash)>> {
    if !verify_ir && let Some((product, row)) = retained {
        return Ok((product.key.body == source && !product.is_damaged())
            .then(|| (Arc::clone(product), row.key)));
    }
    let Some((_, record)) = prior.live(path) else {
        return Ok(None);
    };
    let Some(product) =
        body_record(store, record, path, verify_ir)?.filter(|p| p.key.body == source)
    else {
        return Ok(None);
    };
    let hash = check_index::key_hash(&product.key)?;
    Ok(Some((Arc::new(product), hash)))
}
/// The body record `record`, when it is the record of `path`.
fn body_record(
    store: &Store,
    record: ContentHash,
    path: &DefPath,
    verify_ir: bool,
) -> io::Result<Option<DefinitionProduct>> {
    hirsel_core_ids::cost_scope!("non-check", "prior body record read");
    let Some(head) = store.get_body_head(record)? else {
        return Ok(None);
    };
    // A real check repairs an orphaned head inline. A probe cannot supply
    // a verdict from a damaged cache and leaves repair to the real check.
    let present = store.has_entry(crate::store::kind::IR, record)?;
    let valid = present
        && (!verify_ir
            || store
                .get_body(record)?
                .filter(|body| body.ir_hash == head.ir_hash)
                .and_then(|body| decode_ir(body.ir()))
                .is_some());
    if !valid {
        store.remove_damaged(record)?;
        if store.overlay_damaged() {
            return Err(io::Error::other(DamagedBody::recoverable(format!(
                "damaged body record {record} for {path}"
            ))));
        }
        return Ok(None);
    }
    let source = IrSource {
        store: store.clone(),
        reader: None,
    };
    let product = DefinitionProduct::from_head(&head, record, decode_head, source);
    Ok(product.filter(|product| product.definition == *path))
}

fn frame_parts(
    checked: &DiskCheckRef<'_>,
    ir: &Module,
) -> io::Result<(ContentHash, ContentHash, crate::store::Framed)> {
    let debug_rows = hirsel_core_ir::debug_bundle::DebugRows::of(ir);
    thread_local! {
        static HEAD_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        static IR_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    HEAD_SCRATCH.with_borrow_mut(|head| {
        head.clear();
        {
            hirsel_core_ids::cost_scope!("encoding", "canonical key encoding");
            encoding::write_compact_vec(head, checked)?;
            if !checked.columns.is_empty() {
                if checked.computed.is_empty() {
                    encoding::write_compact_vec(head, checked.computed)?;
                }
                encoding::write_compact_vec(head, &checked.columns)?;
            }
        }
        IR_SCRATCH.with_borrow_mut(|scratch| {
            scratch.clear();
            let ir_len = {
                hirsel_core_ids::cost_scope!("encoding", "canonical key encoding");
                hirsel_core_ir::write_compact_module(scratch, ir)?;
                let ir_len = scratch.len();
                hirsel_core_ir::write_compact_debug_rows(scratch, &debug_rows)?;
                ir_len
            };
            Ok::<_, io::Error>(Store::frame_body_from_bufs(head, scratch, ir_len))
        })
    })
}

pub use hirsel_core_ids::encoding::encode_fixed as encode;

pub fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    encoding::read_fixed(bytes).ok()
}

#[cfg(test)]
#[path = "body_repair_tests.rs"]
mod body_repair_tests;
