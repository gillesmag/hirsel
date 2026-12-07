//! `DeskHost`: the read-only Store host for `hirsel eval --dev` / `--store`.
//!
//! `desk@1` exposes `desk.exchange(db, request: Bytes) -> Bytes` as its sole
//! bodiless host function plus pure Hirsel helpers built on `store.desk_frame`
//! wire encoding. Row and byte limits stop the run via uncatchable
//! `PureStop::Capacity` (Law E-L2).
use super::desk_frame::{Collection, DeskReply, DeskRequest, Form, State};
use super::render::render_json;
use crate::launcher::session::DeskTarget;
use hirsel_client::codec::{decode, encode};
use hirsel_core_eval::PureStop;
use hirsel_core_eval::eval_host::{EvalHost, EvalHostCall, EvalHostResult};
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_core_resolve::{CapturedSource, ModuleSource, PackageManifest};
use serde_json::Value;
use std::path::PathBuf;

pub(crate) const DESK_EXCHANGE_DEF: &str = "desk@1/desk/exchange";

/// Transport backing `DeskHost` exchanges.
pub(crate) trait DeskTransport {
    fn exchange(
        &mut self,
        pin: u64,
        target: DeskTarget,
        frame: &[u8],
    ) -> Result<(u64, Vec<u8>), String>;
}

/// Live `hirsel dev` control-socket transport.
pub(crate) struct DevDeskTransport {
    pub(crate) directory: String,
}

impl DeskTransport for DevDeskTransport {
    fn exchange(
        &mut self,
        pin: u64,
        target: DeskTarget,
        frame: &[u8],
    ) -> Result<(u64, Vec<u8>), String> {
        crate::request::launch::dev::control::desk_exchange(&self.directory, pin, target, frame)
            .map_err(|(why, _)| why)
    }
}

/// Accounting and transport state when a Store is bound to `hirsel eval`.
pub(crate) struct DeskState<'a> {
    transport: &'a mut dyn DeskTransport,
    target: DeskTarget,
    pin: u64,
    row_limit: u64,
    read_limit: u64,
    record_trace: bool,
    pub(crate) rows_read: u64,
    pub(crate) bytes_read: u64,
    pub(crate) exchanges: u64,
    pub(crate) serial_gets: u64,
    pub(crate) capped: Option<&'static str>,
    pub(crate) trace: Vec<String>,
}

impl<'a> DeskState<'a> {
    pub(crate) fn new(
        transport: &'a mut dyn DeskTransport,
        target: DeskTarget,
        row_limit: u64,
        read_limit: u64,
        record_trace: bool,
    ) -> Self {
        Self {
            transport,
            target,
            pin: 0,
            row_limit,
            read_limit,
            record_trace,
            rows_read: 0,
            bytes_read: 0,
            exchanges: 0,
            serial_gets: 0,
            capped: None,
            trace: Vec::new(),
        }
    }

    /// Fetch the live catalog once before checking so `schema` tokens can be
    /// generated for public tables.
    pub(crate) fn fetch_catalog(&mut self) -> Result<Vec<Collection>, String> {
        let req = encode(&DeskRequest::Catalog).map_err(|e| e.to_string())?;
        let (answered, reply_bytes) = self.transport.exchange(self.pin, self.target, &req)?;
        if answered != 0 {
            self.pin = answered;
        }
        match decode::<DeskReply>(&reply_bytes).map_err(|e| e.to_string())? {
            DeskReply::Cataloged(_, collections) => Ok(collections),
            DeskReply::Refused(refusal) => Err(format!("desk refused catalog: {refusal:?}")),
            _ => Err("malformed desk catalog reply".into()),
        }
    }

    fn exchange_frame(&mut self, request_bytes: &[u8]) -> Result<(Vec<u8>, u64), PureStop> {
        let request = decode::<DeskRequest>(request_bytes).map_err(|_| PureStop::WorldOperation)?;
        let trace_head = match &request {
            DeskRequest::Catalog => "catalog".to_owned(),
            DeskRequest::Stats => "stats".to_owned(),
            DeskRequest::Get { source, keys } => {
                if keys.len() == 1 {
                    self.serial_gets = self.serial_gets.saturating_add(1);
                }
                format!("get {source} keys={}", keys.len())
            }
            DeskRequest::Page { source, limits, .. } => {
                format!("page {source} limit={}", limits.rows)
            }
            DeskRequest::Count { source, .. } => format!("count {source}"),
            DeskRequest::ChangesPage { source, limits, .. } => {
                format!("changes {source} limit={}", limits.rows)
            }
        };
        let (answered, reply_bytes) = self
            .transport
            .exchange(self.pin, self.target, request_bytes)
            .map_err(|_| PureStop::WorldOperation)?;
        if answered != 0 {
            self.pin = answered;
        }
        self.exchanges = self.exchanges.saturating_add(1);
        let reply = decode::<DeskReply>(&reply_bytes).map_err(|_| PureStop::WorldOperation)?;
        let mut delivered_rows = 0u64;
        let mut delivered_bytes = 0u64;
        match &reply {
            DeskReply::Got(values) => {
                let keys = match &request {
                    DeskRequest::Get { keys, .. } => keys.as_slice(),
                    _ => &[],
                };
                for (i, val) in values.iter().enumerate() {
                    if let Some(v) = val {
                        delivered_rows = delivered_rows.saturating_add(1);
                        let klen = keys.get(i).map_or(0, Vec::len) as u64;
                        delivered_bytes = delivered_bytes.saturating_add(klen + v.len() as u64);
                    }
                }
            }
            DeskReply::Paged { rows, .. } => {
                for row in rows {
                    delivered_rows = delivered_rows.saturating_add(1);
                    delivered_bytes =
                        delivered_bytes.saturating_add((row.key.len() + row.value.len()) as u64);
                }
            }
            DeskReply::Changed { changes, .. } => {
                for ch in changes {
                    delivered_rows = delivered_rows.saturating_add(1);
                    let size = match ch {
                        super::desk_frame::Change::Upserted(k, v) => k.len() + v.len(),
                        super::desk_frame::Change::Deleted(k) => k.len(),
                        super::desk_frame::Change::Trimmed(a, b) => a.len() + b.len(),
                    };
                    delivered_bytes = delivered_bytes.saturating_add(size as u64);
                }
            }
            _ => {}
        }
        self.rows_read = self.rows_read.saturating_add(delivered_rows);
        self.bytes_read = self.bytes_read.saturating_add(delivered_bytes);
        if self.rows_read > self.row_limit {
            self.capped = Some("row-limit");
            return Err(PureStop::Capacity);
        }
        if self.bytes_read > self.read_limit {
            self.capped = Some("read-limit");
            return Err(PureStop::Capacity);
        }
        if self.record_trace {
            self.trace.push(format!(
                "{trace_head} rows={delivered_rows} bytes={delivered_bytes}"
            ));
        }
        let step_cost = 1u64.saturating_add(delivered_bytes.max(reply_bytes.len() as u64));
        Ok((reply_bytes, step_cost))
    }
}

/// Host bridging `__eval_sink` (value capture) and optional `desk@1/desk/exchange`.
pub(crate) struct DeskHost<'a> {
    pub(crate) sink_def: DefPath,
    pub(crate) captured: Option<(String, Value)>,
    pub(crate) desk: Option<DeskState<'a>>,
}

impl<'a> DeskHost<'a> {
    pub(crate) fn pure(sink_def: DefPath) -> Self {
        Self {
            sink_def,
            captured: None,
            desk: None,
        }
    }

    pub(crate) fn with_desk(sink_def: DefPath, desk: DeskState<'a>) -> Self {
        Self {
            sink_def,
            captured: None,
            desk: Some(desk),
        }
    }
}

impl EvalHost for DeskHost<'_> {
    fn handles(&self, def: &DefPath) -> bool {
        if *def == self.sink_def {
            return true;
        }
        self.desk.is_some() && def.to_string() == DESK_EXCHANGE_DEF
    }

    fn call(&mut self, call: &EvalHostCall<'_>) -> Result<(EvalHostResult, u64), PureStop> {
        if *call.def == self.sink_def {
            let (show, base, mem) = call.show_arg(0);
            let text = show.render(base, &mem);
            let json = render_json(&show, base, &mem);
            self.captured = Some((text, json));
            return Ok((EvalHostResult::Unit, 0));
        }
        if call.def.to_string() == DESK_EXCHANGE_DEF {
            let Some(desk) = self.desk.as_mut() else {
                return Err(PureStop::WorldOperation);
            };
            // `desk.Db` is zero-sized, so `request: Bytes` is param 0 (or last param).
            let req_index = call.params.len().saturating_sub(1);
            let req_bytes = call.read_bytes(req_index).ok_or(PureStop::WorldOperation)?;
            let (reply_bytes, steps) = desk.exchange_frame(&req_bytes)?;
            return Ok((EvalHostResult::Bytes(reply_bytes), steps));
        }
        Err(PureStop::Foreign)
    }
}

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
