//! Synthetic `desk@1` package and generated `schema` module for `hirsel eval --dev` / `--store`.
use super::desk_frame::{Collection, Form, State};
use hirsel_core_ids::PackageId;
use hirsel_core_resolve::{CapturedSource, ModuleSource, PackageManifest};
use std::path::PathBuf;

/// Synthetic `desk@1` package injected ONLY into `hirsel eval --dev` / `--store` closures.
pub(crate) fn desk_package() -> PackageManifest {
    let id = PackageId::v1("desk");
    PackageManifest {
        package: id,
        sources: vec![ModuleSource {
            file: PathBuf::from("desk.hirsel"),
            package_path: None,
            modules: vec!["desk".into()],
            signatures: true,
            foreign: None,
            captured: Some(CapturedSource {
                on_disk: false,
                bytes: DESK_HIRSEL.as_bytes().to_vec().into(),
                name: Some("desk.hirsel".into()),
                test: false,
            }),
        }],
        dependencies: vec![PackageId::v1("core"), PackageId::v1("std")],
        namespace: None,
        toolchain: true,
    }
}

/// Synthetic `schema` module source naming every public non-reserved table in `collections`.
pub(crate) fn schema_module_source(collections: &[Collection]) -> String {
    let mut out = String::from("// Generated from the live Store catalog for hirsel eval.\n");
    let mut emitted = std::collections::BTreeSet::new();
    for col in collections {
        if col.state != State::Public || col.name.starts_with("hirsel.") {
            continue;
        }
        if !matches!(col.form, Form::Table | Form::SeqTable) {
            continue;
        }
        let ident = mangle_ident(&col.name);
        if !emitted.insert(ident.clone()) {
            continue;
        }
        let escaped = col.name.replace('\\', "\\\\").replace('"', "\\\"");
        out.push_str(&format!(
            "pub fn {ident}() -> desk.Table[Bytes, Bytes] {{\n    desk.table(\"{escaped}\")\n}}\n"
        ));
    }
    out
}

fn mangle_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    for (i, ch) in name.chars().enumerate() {
        let ok = ch.is_ascii_alphanumeric() || ch == '_';
        if i == 0 && (ch.is_ascii_digit() || !ok) {
            out.push('t');
            out.push('_');
        }
        out.push(if ok { ch } else { '_' });
    }
    if out.is_empty() {
        out.push_str("table_0");
    }
    out
}

const DESK_HIRSEL: &str = r#"
pub type Db {
    id: u64,
}

pub type Table[K, V] {
    name: String,
}

pub type KeyBound: codec + send = Unbounded | Included(Bytes) | Excluded(Bytes)

pub type PageLimits: codec + send {
    rows: u64,
    byte_limit: u64,
}

pub type Request: codec + send =
    Catalog
    | Get(source: String, keys: List[Bytes])
    | Page(source: String, lo: KeyBound, hi: KeyBound, limits: PageLimits, resume: Option[Bytes])
    | Count(source: String, lo: KeyBound, hi: KeyBound)
    | ChangesPage(source: String, lo: KeyBound, hi: KeyBound, limits: PageLimits)
    | Stats

pub type WriteOp: codec + send =
    Put(source: String, key: Bytes, value: Bytes)
    | Delete(source: String, key: Bytes)

pub type Form: codec + send =
    TableForm
    | SeqTableForm
    | ManyIndexForm
    | UniqueIndexForm
    | AggregateForm
    | CellForm
    | LogForm
    | BlobsForm

pub type State: codec + send = Public | Backfilling | Failed

pub type ValueSchema: codec + send {
    number: u16,
    fingerprint: u64,
    schema: Bytes,
}

pub type Collection: codec + send {
    name: String,
    table: String,
    form: Form,
    state: State,
    revision: Bytes,
    key: Bytes,
    values: List[ValueSchema],
    rows: u64,
    charge: u64,
    tiered: bool,
}

pub type Identity: codec + send {
    store_hi: u64,
    store_lo: u64,
    head: u64,
}

pub type Row: codec + send {
    key: Bytes,
    value: Bytes,
}

pub type Change: codec + send = Upserted(Bytes, Bytes) | Deleted(Bytes) | Trimmed(Bytes, Bytes)

pub type CollectionStats: codec + send {
    name: String,
    form: Form,
    state: State,
    revision: Bytes,
    rows: u64,
    charge: u64,
    tiered: bool,
}

pub type Refusal: codec + send =
    Unknown(String)
    | Limits
    | Malformed
    | Store(String)
    | Reserved(String)
    | Denied
    | Busy
    | SnapshotExpired

pub type Reply: codec + send =
    Cataloged(Identity, List[Collection])
    | Got(List[Option[Bytes]])
    | Paged(rows: List[Row], next: Option[Bytes])
    | Counted(u64)
    | Changed(changes: List[Change], next: Option[Bytes])
    | Sized(Identity, List[CollectionStats], List[String])
    | Refused(Refusal)

pub type DeskError: codec + send =
    Unknown(String)
    | Limits
    | Malformed
    | Store(String)
    | Reserved(String)
    | Denied
    | Busy
    | SnapshotExpired
    | Decode

pub fn exchange(_db: Db, _request: Bytes) -> Bytes {
    list.new()
}

pub fn write_frame(_db: Db, _frame: Bytes) {}

pub fn table[K, V](name: String) -> Table[K, V] {
    Table(name: clone(name))
}

fn call_frame(db: Db, take req: Request) -> Result[Reply, DeskError] {
    let mut buf: Bytes = list.new()
    std.codec.encode(std.codec.of(), mut buf, req) ?=> |_| Decode
    let raw = exchange(db, buf)
    let reply: Reply = std.codec.decode(std.codec.of(), raw) ?=> |_| Decode
    match take reply {
        Refused(Unknown(take s)) => Error(Unknown(take s)),
        Refused(Limits) => Error(Limits),
        Refused(Malformed) => Error(Malformed),
        Refused(Store(take s)) => Error(Store(take s)),
        Refused(Reserved(take s)) => Error(Reserved(take s)),
        Refused(Denied) => Error(Denied),
        Refused(Busy) => Error(Busy),
        Refused(SnapshotExpired) => Error(SnapshotExpired),
        take other => Ok(take other),
    }
}

fn send_write(db: Db, take op: WriteOp) -> Result[(), DeskError] {
    let mut buf: Bytes = list.new()
    std.codec.encode(std.codec.of(), mut buf, op) ?=> |_| Decode
    write_frame(db, buf)
    Ok(())
}

pub fn put_raw(db: Db, source: String, key: Bytes, value: Bytes) -> Result[(), DeskError] {
    send_write(db, Put(source: clone(source), key: clone(key), value: clone(value)))
}

pub fn delete_raw(db: Db, source: String, key: Bytes) -> Result[(), DeskError] {
    send_write(db, Delete(source: clone(source), key: clone(key)))
}

pub fn put_u64(db: Db, source: String, key: u64, value: Bytes) -> Result[(), DeskError] {
    let mut k: Bytes = list.new()
    std.codec.encode_key(std.codec.key_u64(), mut k, key)
    put_raw(db, source, k, value)
}

pub fn put_str(db: Db, source: String, key: String, value: Bytes) -> Result[(), DeskError] {
    let mut k: Bytes = list.new()
    std.codec.encode_key(std.codec.key_string(), mut k, key)
    put_raw(db, source, k, value)
}

pub fn delete_u64(db: Db, source: String, key: u64) -> Result[(), DeskError] {
    let mut k: Bytes = list.new()
    std.codec.encode_key(std.codec.key_u64(), mut k, key)
    delete_raw(db, source, k)
}

pub fn delete_str(db: Db, source: String, key: String) -> Result[(), DeskError] {
    let mut k: Bytes = list.new()
    std.codec.encode_key(std.codec.key_string(), mut k, key)
    delete_raw(db, source, k)
}

pub fn count(db: Db, source: String) -> Result[u64, DeskError] {
    match call_frame(db, Count(source: clone(source), lo: Unbounded, hi: Unbounded))? {
        Counted(n) => Ok(n),
        _ => Error(Malformed),
    }
}

pub fn count_at[K, V](db: Db, t: Table[K, V], lo: KeyBound, hi: KeyBound) -> Result[u64, DeskError] {
    match call_frame(db, Count(source: clone(t.name), lo: clone(lo), hi: clone(hi)))? {
        Counted(n) => Ok(n),
        _ => Error(Malformed),
    }
}

pub fn get_raw(db: Db, source: String, key: Bytes) -> Result[Option[Bytes], DeskError] {
    let mut keys: List[Bytes] = list.new()
    list.push(mut keys, clone(key))
    match call_frame(db, Get(source: clone(source), keys: take keys))? {
        Got(take vals) => {
            if list.len(vals) == 0u64 {
                Ok(None)
            } else {
                Ok(clone(vals[0u64]))
            }
        },
        _ => Error(Malformed),
    }
}

pub fn get_u64(db: Db, source: String, key: u64) -> Result[Option[Bytes], DeskError] {
    let mut k: Bytes = list.new()
    std.codec.encode_key(std.codec.key_u64(), mut k, key)
    get_raw(db, source, k)
}

pub fn get_str(db: Db, source: String, key: String) -> Result[Option[Bytes], DeskError] {
    let mut k: Bytes = list.new()
    std.codec.encode_key(std.codec.key_string(), mut k, key)
    get_raw(db, source, k)
}

pub fn get_many_raw(db: Db, source: String, keys: List[Bytes]) -> Result[List[Option[Bytes]], DeskError] {
    match call_frame(db, Get(source: clone(source), keys: clone(keys)))? {
        Got(take vals) => Ok(take vals),
        _ => Error(Malformed),
    }
}

pub fn scan_raw(db: Db, source: String, max: u64) -> Result[List[Row], DeskError] {
    let mut out: List[Row] = list.new()
    let mut resume: Option[Bytes] = None
    let mut left = max
    loop {
        if left == 0u64 {
            return Ok(take out)
        }
        let batch = if left < 1024u64 { left } else { 1024u64 }
        let req = Page(
            source: clone(source),
            lo: Unbounded,
            hi: Unbounded,
            limits: PageLimits(rows: batch, byte_limit: 1048576u64),
            resume: clone(resume),
        )
        match call_frame(db, take req)? {
            Paged(rows: take got, next: take next) => {
                let n = list.len(got)
                for i in 0u64 .. n {
                    list.push(mut out, clone(got[i]))
                }
                if n >= left {
                    return Ok(take out)
                }
                left = left - n
                resume = match take next {
                    Some(take k) => Some(take k),
                    None => return Ok(take out),
                }
            },
            _ => return Error(Malformed),
        }
    }
}

pub fn stats(db: Db) -> Result[List[CollectionStats], DeskError] {
    match call_frame(db, Stats)? {
        Sized(_, take cols, _) => Ok(take cols),
        _ => Error(Malformed),
    }
}

pub fn catalog(db: Db) -> Result[List[Collection], DeskError] {
    match call_frame(db, Catalog)? {
        Cataloged(_, take cols) => Ok(take cols),
        _ => Error(Malformed),
    }
}
"#;
