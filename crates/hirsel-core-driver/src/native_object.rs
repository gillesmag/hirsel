//! An emitted object, its debug rows and the record naming them. The object
//! and its debug rows are blobs, named by the SHA-256 of their bytes, so
//! equal objects made under different keys are stored once; the record is
//! framed under the object's key and names each blob with its read check, so
//! a blob damaged or swapped for another's fails that check and is a miss.
//! A coverage object's map fragment is a record named from the object's key.
use crate::store::Bare;
use crate::{Store, decode, encode};
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::encoding::read_fixed_prefix;
use hirsel_core_ir::source::{NativeDebug, NativeObject};
use serde::{Deserialize, Serialize};
use std::io;

use crate::native::glue::Definitions;
pub(crate) const SCHEMA: u32 = 6;
#[derive(Serialize, Deserialize)]
struct Root {
    schema: u32,
    object: Bare,
    debug: Option<Bare>,
    definitions: Definitions,
}

/// Native names from a finished LLVM std part. Its record also names the
/// checked blob these facts describe.
#[derive(Serialize, Deserialize)]
pub(crate) struct Adjacency {
    pub defined: Vec<Vec<u8>>,
    pub referenced: Vec<Vec<u8>>,
}

impl Adjacency {
    /// Old std records end after the ordinary blob reference.
    pub(crate) fn read(suffix: &[u8]) -> io::Result<Option<Self>> {
        if suffix.is_empty() {
            return Ok(None);
        }
        decode(suffix)
            .map(Some)
            .ok_or_else(|| io::Error::other("invalid std object adjacency"))
    }
}

pub(crate) type StdObject = (Bare, NativeObject, Option<Adjacency>);

const DEBUG_SCHEMA: u32 = 2;
/// The name of the coverage map fragment stored with the object whose
/// record is under `key`.
fn coverage_name(key: ContentHash) -> ContentHash {
    ContentHash::of_parts("hirsel.core-object-coverage.v2", [&key.0[..]])
}
const COVERAGE_SCHEMA: u32 = 1;

/// Store `native`'s object and debug rows as blobs, and its coverage
/// fragment under `key`'s name.
fn put_parts(
    store: &Store,
    key: ContentHash,
    native: &NativeObject,
) -> io::Result<(Bare, Option<Bare>)> {
    let object = store.put_blob(&native.bytes)?;
    let debug = match &native.debug {
        Some(debug) => Some(store.put_blob(&encode(&(DEBUG_SCHEMA, debug))?)?),
        None => None,
    };
    // A coverage object's fragment is stored before its record, so a record
    // under a coverage key always has one.
    if let Some(fragment) = &native.coverage {
        put_coverage(store, key, fragment)?;
    }
    Ok((object, debug))
}

/// Store `fragment` as the map fragment of the coverage object whose record
/// is under `key`, beside the object ([`join_coverage`]).
fn put_coverage(
    store: &Store,
    key: ContentHash,
    fragment: &hirsel_core_ir::coverage::Fragment,
) -> io::Result<()> {
    store.put_keyed(coverage_name(key), &encode(&(COVERAGE_SCHEMA, fragment))?)?;
    Ok(())
}

/// The map fragment stored with the coverage object whose record is under
/// `key` ([`crate::native::ObjectProduct::key`]), when it checks.
fn load_coverage(
    store: &Store,
    key: ContentHash,
) -> io::Result<Option<hirsel_core_ir::coverage::Fragment>> {
    Ok(store
        .get(coverage_name(key))?
        .and_then(|bytes| decode::<(u32, hirsel_core_ir::coverage::Fragment)>(&bytes))
        .and_then(|(schema, fragment)| (schema == COVERAGE_SCHEMA).then_some(fragment)))
}

/// A coverage link's site map: the fragment of each linked object, read
/// from the store that holds it (`objects`: each object's store and record
/// key), in link order, keeping the first record of each id. Records of one
/// id have the same sites; only the code variants' arm positions can differ,
/// so the first in link order is the one kept. An object with no fragment in
/// its store (a plain object, or one held in no store) adds no record, and a
/// raw record of its id is refused when the file is read.
pub(crate) fn join_coverage<'s>(
    objects: impl Iterator<Item = (Option<&'s Store>, ContentHash)>,
) -> io::Result<hirsel_core_ir::coverage::Fragment> {
    let mut map = hirsel_core_ir::coverage::Fragment::default();
    let mut seen = std::collections::BTreeSet::new();
    for (store, key) in objects {
        let Some(store) = store else {
            continue;
        };
        for record in load_coverage(store, key)?
            .into_iter()
            .flat_map(|f| f.records)
        {
            if seen.insert(record.id) {
                map.records.push(record);
            }
        }
    }
    Ok(map)
}

/// Publish an emitted object and its debug rows with their record under
/// `key`: the object.
pub(crate) fn publish(store: &Store, key: ContentHash, native: &NativeObject) -> io::Result<Bare> {
    publish_with(store, key, native, vec![])
}
pub(crate) fn publish_with(
    store: &Store,
    key: ContentHash,
    native: &NativeObject,
    definitions: Definitions,
) -> io::Result<Bare> {
    publish_parts(store, key, native, definitions).map(|(object, _)| object)
}
pub(crate) fn publish_parts(
    store: &Store,
    key: ContentHash,
    native: &NativeObject,
    definitions: Definitions,
) -> io::Result<(Bare, Option<Bare>)> {
    let (object, debug) = put_parts(store, key, native)?;
    store.put_keyed(
        key,
        &encode(&Root {
            schema: SCHEMA,
            object,
            debug,
            definitions,
        })?,
    )?;
    Ok((object, debug))
}

/// Publish a std part's object, debug and adjacency with one record write.
pub(crate) fn publish_std(
    store: &Store,
    key: ContentHash,
    native: &NativeObject,
    adjacency: &Adjacency,
) -> io::Result<Bare> {
    let (object, debug) = put_parts(store, key, native)?;
    let root = Root {
        schema: SCHEMA,
        object,
        debug,
        definitions: vec![],
    };
    store.put_keyed_value(key, &(root, adjacency))?;
    Ok(object)
}

pub(crate) fn load_std(store: &Store, key: ContentHash) -> io::Result<Option<StdObject>> {
    let Some(payload) = store.get(key)? else {
        return Ok(None);
    };
    let Ok((root, suffix)) = read_fixed_prefix::<Root>(&payload) else {
        return Ok(None);
    };
    let Some((bare, object)) = load_native(store, root)? else {
        return Ok(None);
    };
    Ok(Some((bare, object, Adjacency::read(suffix)?)))
}

/// The object stored under `key` when every part checks; the link hands its
/// checked bytes to the linker.
pub fn load(store: &Store, key: ContentHash) -> io::Result<Option<(Bare, NativeObject)>> {
    match store.get(key)? {
        Some(payload) => load_payload(store, &payload),
        None => Ok(None),
    }
}

/// The object a record's `payload` names, its blobs read from `store`: a
/// part record, local or a listed builder's (`crate::remote`).
pub(crate) fn load_payload(
    store: &Store,
    payload: &[u8],
) -> io::Result<Option<(Bare, NativeObject)>> {
    let Some(root) = decode(payload) else {
        return Ok(None);
    };
    load_native(store, root)
}

fn load_native(store: &Store, root: Root) -> io::Result<Option<(Bare, NativeObject)>> {
    let Some((object, debug, _)) = checked_root(store, root)? else {
        return Ok(None);
    };
    let Some(bytes) = store.get_blob(object)? else {
        return Ok(None);
    };
    Ok(Some((
        object,
        NativeObject {
            bytes: bytes.to_vec(),
            debug,
            coverage: None,
        },
    )))
}

/// The parts of the record under `key`, which are a function of the key:
/// the object blob it names and its decoded debug rows, when every part
/// checks.
fn checked_root(
    store: &Store,
    root: Root,
) -> io::Result<Option<(Bare, Option<NativeDebug>, Definitions)>> {
    if root.schema != SCHEMA {
        return Ok(None);
    }
    let debug = match root.debug {
        Some(rows) => match load_debug(store, rows)? {
            Some(debug) => Some(debug),
            None => return Ok(None),
        },
        None => None,
    };
    Ok(Some((root.object, debug, root.definitions)))
}

/// A stored record's key-determined parts ([`record`]) and its object's
/// checked bytes, shared by a resident compiler's requests.
pub(crate) type Shared = (
    Bare,
    Option<std::sync::Arc<NativeDebug>>,
    std::sync::Arc<[u8]>,
    Definitions,
);

pub(crate) fn shared_payload(store: &Store, bytes: &[u8]) -> io::Result<Option<Shared>> {
    let Some(root) = decode(bytes) else {
        return Ok(None);
    };
    let Some((bare, debug, definitions)) = checked_root(store, root)? else {
        return Ok(None);
    };
    Ok(store.get_blob(bare)?.map(|bytes| {
        (
            bare,
            debug.map(std::sync::Arc::new),
            std::sync::Arc::from(&*bytes),
            definitions,
        )
    }))
}

/// An eager object hit can be linked in this store only if its imported
/// definitions are available here, including after a resident cross-store hit.
fn available(store: &Store, object: Shared) -> io::Result<Option<Shared>> {
    for &(_, bare) in &object.3 {
        if store.get_blob(bare)?.is_none() {
            return Ok(None);
        }
    }
    Ok(Some(object))
}

fn read_object(store: &Store, key: ContentHash) -> io::Result<Option<Shared>> {
    match store.get(key)? {
        Some(bytes) => shared_payload(store, &bytes),
        None => Ok(None),
    }
}

pub(crate) fn read_shared(store: &Store, key: ContentHash) -> io::Result<Option<Shared>> {
    match read_object(store, key)? {
        Some(object) => available(store, object),
        None => Ok(None),
    }
}

/// Verify a stored object record and its blobs without retaining its object or
/// debug bytes in memory, so streaming builds hold only `Bare` handles until link.
pub(crate) fn read_stored(
    store: &Store,
    key: ContentHash,
) -> io::Result<Option<(Bare, Option<Bare>, Definitions)>> {
    let Some(bytes) = store.get(key)? else {
        return Ok(None);
    };
    let Some(root) = decode::<Root>(&bytes).filter(|root| root.schema == SCHEMA) else {
        return Ok(None);
    };
    if let Some(rows) = root.debug
        && load_debug(store, rows)?.is_none()
    {
        return Ok(None);
    }
    if store.get_blob(root.object)?.is_none() {
        return Ok(None);
    }
    for &(_, bare) in &root.definitions {
        if store.get_blob(bare)?.is_none() {
            return Ok(None);
        }
    }
    Ok(Some((root.object, root.debug, root.definitions)))
}

/// [`load`] with its object read and checked: a resident compiler remembers
/// each record it read with its object's bytes, which are a function of the
/// record's key alone, whichever store held them, and reads neither again.
pub(crate) fn load_shared(store: &Store, key: ContentHash) -> io::Result<Option<Shared>> {
    let shared =
        crate::working_sets::OBJECT_RECORDS.get_or(Some(key), || match read_object(store, key) {
            Ok(Some(found)) => Ok(found),
            Ok(None) => Err(None),
            Err(error) => Err(Some(error)),
        });
    match shared {
        Ok(shared) => available(store, shared),
        Err(None) => Ok(None),
        Err(Some(error)) => Err(error),
    }
}

/// A Cranelift development instance's record, under its instance key
/// (`hirsel.core-instance.v2` over the environment, the instance's identity
/// and its template body record's address, or none for glue). Every field a
/// hit reads is a function of the key: the object and its debug rows are the
/// emission of the materialised module, and `children`, `items` and
/// `closures` are read from that module (`hirsel_core_materialize::children`
/// and `Module::items`).
#[derive(Serialize, Deserialize)]
pub struct Instance {
    pub schema: u32,
    pub identity: hirsel_core_ir::Identity,
    pub own: Option<ContentHash>,
    /// The module's PROG-10 body hash, which a hit's revision reads.
    pub body: ContentHash,
    pub pass: std::sync::Arc<crate::test_inputs::PassFacts>,
    /// The digest of the encoded environment the key was made with.
    pub env: ContentHash,
    pub object: Bare,
    pub debug: Option<Bare>,
    pub definitions: Definitions,
    /// The instances the module calls outside itself, sorted and deduplicated.
    pub children: Vec<hirsel_core_ir::Identity>,
    /// Exact PROG-10 slot order, including symbolic builtins.
    pub slots: Vec<hirsel_core_ir::Identity>,
    pub signatures: crate::instances::CodeSignatures,
    pub adapters: Vec<crate::instances::Adapter>,
    /// The instances the module describes (`revision::described`).
    pub described: Vec<hirsel_core_ir::Identity>,
    pub items: Vec<hirsel_core_ids::DefPath>,
    /// Every closure a child's arguments name, deduplicated, by hash.
    pub closures: Vec<std::sync::Arc<hirsel_core_ir::Closure>>,
}
pub(crate) const INSTANCE_SCHEMA: u32 = 11;

/// Publish an emitted instance's object, debug rows and record under its
/// key; the object and the debug rows' blobs.
pub(crate) fn publish_instance(
    store: &Store,
    key: ContentHash,
    object: &NativeObject,
    mut record: Instance,
) -> io::Result<(Bare, Option<Bare>)> {
    let (bare, debug) = put_parts(store, key, object)?;
    record.object = bare;
    record.debug = debug;
    store.put_keyed(key, &encode(&record)?)?;
    if crate::working_sets::in_link_batch() {
        crate::working_sets::link_batch::insert_instance(key, std::sync::Arc::new(record));
    }
    Ok((bare, debug))
}

/// The record stored under `key`, when it decodes and every closure's hash
/// checks against its rows. Anything else is a miss; the blobs it names are
/// checked when they are read.
pub(crate) fn load_instance(store: &Store, key: ContentHash) -> io::Result<Option<Instance>> {
    Ok(store.get(key)?.as_deref().and_then(instance))
}

/// The instance record `payload` holds, local or a listed builder's
/// (`crate::remote`), when it decodes and every closure's hash checks. Its
/// identical closures share storage across records ([`shared_closure`]).
pub(crate) fn instance(payload: &[u8]) -> Option<Instance> {
    let mut record = decode::<Instance>(payload)?;
    if record.schema != INSTANCE_SCHEMA {
        return None;
    }
    for closure in &mut record.closures {
        *closure = shared_closure(closure)?;
    }
    Some(record)
}

/// Every closure a decoded instance record holds, by hash, while any holds it:
/// a walk loads every instance's record and most name the same closures.
static CLOSURES: std::sync::LazyLock<std::sync::Mutex<SharedClosures>> =
    std::sync::LazyLock::new(Default::default);

#[derive(Default)]
struct SharedClosures {
    closures: rustc_hash::FxHashMap<ContentHash, std::sync::Weak<hirsel_core_ir::Closure>>,
    /// Entries when dead ones were last dropped.
    pruned: usize,
}

/// Reuse an identical closure. Presentation hints are outside the closure
/// hash, so a valid record can need its own copy even on a hash hit.
fn shared_closure(
    decoded: &std::sync::Arc<hirsel_core_ir::Closure>,
) -> Option<std::sync::Arc<hirsel_core_ir::Closure>> {
    let lock = || {
        CLOSURES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let held = |shared: &SharedClosures| {
        shared
            .closures
            .get(&decoded.hash)
            .and_then(std::sync::Weak::upgrade)
    };
    let existing = held(&lock());
    if let Some(existing) = existing
        && *existing == **decoded
    {
        return Some(existing);
    }
    let (rows, signatures, pointees) = (
        decoded.rows.clone(),
        decoded.signatures.clone(),
        decoded.pointees.clone(),
    );
    if hirsel_core_ir::Closure::new(rows, signatures, pointees).hash != decoded.hash {
        return None;
    }
    let mut shared = lock();
    if let Some(existing) = held(&shared) {
        drop(shared);
        return Some(if *existing == **decoded {
            existing
        } else {
            decoded.clone()
        });
    }
    if shared.closures.len() >= 2 * shared.pruned.max(1024) {
        shared.closures.retain(|_, weak| weak.strong_count() > 0);
        shared.pruned = shared.closures.len();
    }
    shared
        .closures
        .insert(decoded.hash, std::sync::Arc::downgrade(decoded));
    Some(std::sync::Arc::clone(decoded))
}

/// The blobs a part record's (`instance` false) or an instance record's
/// payload names, which travel with it to a remote cache.
pub(crate) fn blobs(payload: &[u8], instance: bool) -> Option<Vec<Bare>> {
    let (object, debug, defs) = match instance {
        true => self::instance(payload).map(|r| (r.object, r.debug, r.definitions))?,
        false => decode::<Root>(payload)
            .filter(|root| root.schema == SCHEMA)
            .map(|root| (root.object, root.debug, root.definitions))?,
    };
    Some(
        [object]
            .into_iter()
            .chain(debug)
            .chain(defs.into_iter().map(|(_, blob)| blob))
            .collect(),
    )
}

/// Stored debug rows by their blob; a damaged or foreign blob is none.
pub fn load_debug(store: &Store, rows: Bare) -> io::Result<Option<NativeDebug>> {
    Ok(store
        .get_blob(rows)?
        .and_then(|bytes| decode::<(u32, NativeDebug)>(&bytes))
        .filter(|(schema, _)| *schema == DEBUG_SCHEMA)
        .map(|(_, debug)| debug))
}

pub(crate) fn load_debug_shared(
    store: &Store,
    rows: Bare,
) -> io::Result<Option<std::sync::Arc<NativeDebug>>> {
    if let Some(debug) = crate::working_sets::get_link_debug(rows) {
        return Ok(Some(debug));
    }
    let Some(debug) = load_debug(store, rows)? else {
        return Ok(None);
    };
    let debug = std::sync::Arc::new(debug);
    crate::working_sets::insert_link_debug(rows, std::sync::Arc::clone(&debug));
    Ok(Some(debug))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_ir::source::*;
    /// Write each of the blobs `a` and `b` under the other's name.
    fn swap(store: &Store, a: Bare, b: Bare) {
        let (x, y) = (
            store.get_blob(a).unwrap().unwrap(),
            store.get_blob(b).unwrap().unwrap(),
        );
        store.write_blob(a, &y).unwrap();
        store.write_blob(b, &x).unwrap();
    }
    /// Law: a record, object blob or debug-row blob swapped for another
    /// key's, or a blob whose bytes are damaged, is a miss: an object record
    /// or instance record never reads through to bytes that are not the
    /// ones it was published with, and publishing again makes it a hit.
    /// Frames carry their key and schema; a blob's check travels in the
    /// record that names it. Bug: a blob read that skipped the check (or a
    /// record read that skipped the frame's key) would hand the linker the
    /// other object's bytes.
    #[test]
    fn records_stored_under_each_others_names_are_misses() {
        let object = |bytes: &[u8]| NativeObject {
            bytes: bytes.to_vec(),
            debug: Some(NativeDebug {
                items: vec![hirsel_core_ids::DefPath::core(
                    std::str::from_utf8(bytes).unwrap(),
                )],
                sections: vec![],
                sequences: vec![],
                scopes: vec![],
            }),
            coverage: None,
        };
        let instance = |name: &str| Instance {
            schema: INSTANCE_SCHEMA,
            identity: hirsel_core_ir::Identity::plain(hirsel_core_ids::DefPath::core(name)),
            own: None,
            body: ContentHash::of_bytes(b"body"),
            pass: std::sync::Arc::new(crate::test_inputs::PassFacts::of(
                &hirsel_core_ir::Module::default(),
            )),
            env: ContentHash::of_bytes(b"env"),
            object: Default::default(),
            debug: None,
            definitions: vec![],
            children: vec![],
            slots: vec![],
            signatures: Default::default(),
            adapters: vec![],
            described: vec![],
            items: vec![],
            closures: vec![],
        };
        let (a, b) = (ContentHash::of_bytes(b"a"), ContentHash::of_bytes(b"b"));
        let fresh = || {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::cas(dir.path()).unwrap();
            (dir, store)
        };
        // A pack's Mac binds every entry to its name, so only a write under
        // a blob's name can put other bytes there.
        let kinds: [(&str, fn((Bare, Option<Bare>)) -> Bare); 2] = [
            ("object blob", |(o, _)| o),
            ("debug blob", |(_, d)| d.unwrap()),
        ];
        let damage = |store: &Store, at: Bare| {
            let mut bytes = store.get_blob(at).unwrap().unwrap().to_vec();
            bytes[0] ^= 1;
            store.write_blob(at, &bytes).unwrap();
        };
        let read_instance = |store: &Store, key| {
            load_instance(store, key).unwrap().is_some_and(|r| {
                store.get_blob(r.object).unwrap().is_some()
                    && load_debug(store, r.debug.unwrap()).unwrap().is_some()
            })
        };
        for (kind, part) in kinds {
            // Object records: the link reads the object and debug rows.
            let (_dir, store) = fresh();
            let parts = |key, bytes: &[u8]| {
                let object = object(bytes);
                let bare = publish(&store, key, &object).unwrap();
                (
                    bare,
                    Some(
                        store
                            .put_blob(&encode(&(DEBUG_SCHEMA, object.debug.unwrap())).unwrap())
                            .unwrap(),
                    ),
                )
            };
            let (pa, pb) = (parts(a, b"a"), parts(b, b"b"));
            swap(&store, part(pa), part(pb));
            assert!(
                load(&store, a).unwrap().is_none(),
                "object {kind} a swapped"
            );
            assert!(
                load(&store, b).unwrap().is_none(),
                "object {kind} b swapped"
            );
            publish(&store, a, &object(b"a")).unwrap();
            damage(&store, part(pa));
            assert!(
                load(&store, a).unwrap().is_none(),
                "object {kind} a damaged"
            );
            publish(&store, a, &object(b"a")).unwrap();
            assert!(load(&store, a).unwrap().is_some(), "object a rebuilt");
            // Instance records: a hit names the object and debug rows, which
            // the link reads through the record's checks.
            let (_dir, store) = fresh();
            let pa = publish_instance(&store, a, &object(b"a"), instance("a")).unwrap();
            let pb = publish_instance(&store, b, &object(b"b"), instance("b")).unwrap();
            swap(&store, part(pa), part(pb));
            for key in [a, b] {
                assert!(!read_instance(&store, key), "instance {kind} {key:?}");
            }
            publish_instance(&store, a, &object(b"a"), instance("a")).unwrap();
            damage(&store, part(pa));
            assert!(!read_instance(&store, a), "instance {kind} damaged");
        }
    }
    #[test]
    fn native_object_caches_unchanged_code_and_optional_rows_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::cas(dir.path()).unwrap();
        for enabled in [false, true] {
            let key = ContentHash::of_bytes(if enabled { b"on" } else { b"off" });
            let object = NativeObject {
                bytes: b"unchanged ELF bytes".to_vec(),
                debug: enabled.then(|| NativeDebug {
                    items: vec![hirsel_core_ids::DefPath::core("rows")],
                    sections: vec![CodeSection {
                        symbol: debug_symbol(key, 0),
                        size: 1,
                    }],
                    sequences: vec![LineSequence {
                        range: CodeRange {
                            section: 0,
                            begin: 0,
                            end: 1,
                        },
                        rows: vec![LineRow {
                            offset: 0,
                            source: Some(NativeLocation { item: 0, start: 7 }),
                        }],
                    }],
                    scopes: vec![],
                }),
                coverage: None,
            };
            let identity = publish(&store, key, &object).unwrap();
            let (loaded, warm) = load(&store, key).unwrap().unwrap();
            assert_eq!(identity, loaded);
            assert_eq!(object, warm);
            assert_eq!(
                &*store.get_blob(loaded).unwrap().unwrap(),
                &object.bytes[..]
            );
            publish(&store, key, &object).unwrap();
            assert_eq!(load(&store, key).unwrap().unwrap().1, object);
        }
    }

    /// Law: decoded instance records that name one closure hold one copy of
    /// it, and a record whose closure's rows are not the ones its hash names
    /// is a miss even while the sound copy is held. A walk loads every
    /// instance's record. Bug (Figments `packages/mcp`, 3.9 to 6.3 GB peak
    /// at `-j1`): each record decoded its own copy of every closure, which
    /// since closures state their signatures is most of a record.
    #[test]
    fn decoded_records_share_one_copy_of_each_closure() {
        use hirsel_core_layout::{Body, Carried, Field, FieldTy, Repr, Scalar, Shape};
        let row = |name: &str| hirsel_core_ir::ClosureRow {
            shape: Shape {
                presentation: Default::default(),
                name: name.into(),
                repr: Repr::Scoped,
                carried: Carried::Address,
                body: Body::Record(vec![Field {
                    name: "word".into(),
                    ty: FieldTy::Scalar(Scalar::U64),
                }]),
                finalizer: None,
                clone: None,
                codec: None,
                key_codec: None,
                grant: 0,
                send: false,
                held: None,
            },
            hooks: [const { None }; 4],
        };
        let closure = hirsel_core_ir::Closure::new(vec![row("shared.root")], vec![], vec![]);
        let payload = |name: &str, closure: &hirsel_core_ir::Closure| {
            encode(&Instance {
                schema: INSTANCE_SCHEMA,
                identity: hirsel_core_ir::Identity::plain(hirsel_core_ids::DefPath::core(name)),
                own: None,
                body: ContentHash::of_bytes(name.as_bytes()),
                pass: std::sync::Arc::new(crate::test_inputs::PassFacts::of(
                    &hirsel_core_ir::Module::default(),
                )),
                env: ContentHash::of_bytes(b"env"),
                object: Default::default(),
                debug: None,
                definitions: vec![],
                children: vec![],
                slots: vec![],
                signatures: Default::default(),
                adapters: vec![],
                described: vec![],
                items: vec![],
                closures: vec![std::sync::Arc::new(closure.clone())],
            })
            .unwrap()
        };
        let a = instance(&payload("a", &closure)).unwrap();
        let b = instance(&payload("b", &closure)).unwrap();
        assert!(
            std::sync::Arc::ptr_eq(&a.closures[0], &b.closures[0]),
            "two decoded records hold one closure twice"
        );
        let mut distinct = closure.clone();
        distinct.rows[0].shape.presentation.value = hirsel_core_layout::show::Hint::String;
        let c = instance(&payload("distinct", &distinct)).unwrap();
        assert_eq!(*c.closures[0], distinct);
        let mut forged = closure.clone();
        forged.rows[0].shape.name = "forged.root".into();
        assert!(
            instance(&payload("forged", &forged)).is_none(),
            "a forged closure under a held closure's hash decoded"
        );
    }
}
