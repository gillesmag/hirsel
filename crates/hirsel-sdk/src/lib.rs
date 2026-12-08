//! TypeScript bindings from the runner's describe output and codec schemas.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

type Error = Box<dyn std::error::Error>;
pub const RUNTIME: &str = include_str!("sdk_codec.js");
const DECLARATIONS: &str = include_str!("sdk_codec.d.ts");
const ESM: &str = "{\"type\":\"module\"}\n";
// Match code_admission/limits.rs DECODER_NESTING; hirsel-sdk sits below hirsel-core-driver in the crate graph.
const MAX_SCHEMA_DEPTH: usize = 512;

pub mod binding;
mod browser;
pub mod compute;
pub mod contract;
pub mod hirsel;
mod protocol;
mod publish;
mod rust;
use binding::{BindingIr, EntryBinding, QueryBinding, RoomBinding};
pub use binding::{CollectionKind, EntryKind, HookRole, SlotKind};
mod describe;
mod http;
mod manifest;
mod stubs;
pub mod swift;

pub use http::{HttpBinding, HttpMethod, HttpMode, HttpSource};
pub use manifest::manifest_json;
use stubs::StubTypes;
pub use stubs::{entry_path, path_collision, stub_paths};

pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
    depth: usize,
}
struct DepthGuard<'r, 'a>(&'r mut Reader<'a>);
impl<'a> std::ops::Deref for DepthGuard<'_, 'a> {
    type Target = Reader<'a>;
    fn deref(&self) -> &Self::Target {
        self.0
    }
}
impl std::ops::DerefMut for DepthGuard<'_, '_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}
impl Drop for DepthGuard<'_, '_> {
    fn drop(&mut self) {
        self.0.depth -= 1;
    }
}
impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            at: 0,
            depth: 0,
        }
    }

    fn enter(&mut self) -> Result<DepthGuard<'_, 'a>, Error> {
        if self.depth > MAX_SCHEMA_DEPTH {
            return Err("Malformed: schema nesting exceeds limit".into());
        }
        self.depth += 1;
        Ok(DepthGuard(self))
    }

    pub fn position(&self) -> usize {
        self.at
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.at.checked_add(n).ok_or("Malformed: length")?;
        let out = self.bytes.get(self.at..end).ok_or("Malformed: truncated")?;
        self.at = end;
        Ok(out)
    }
    pub fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn half(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    pub fn count(&mut self) -> Result<usize, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?) as usize)
    }
    pub fn word(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    pub fn bytes(&mut self) -> Result<Vec<u8>, Error> {
        let n = self.count()?;
        Ok(self.take(n)?.to_vec())
    }
    pub fn name(&mut self) -> Result<String, Error> {
        Ok(String::from_utf8(self.bytes()?)?)
    }
    pub fn done(&self) -> Result<(), Error> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err("Malformed: trailing bytes".into())
        }
    }
    fn ty(&mut self, key: bool, definitions: usize) -> Result<Value, Error> {
        let mut r = self.enter()?;
        let op = r.byte()?;
        Ok(match op {
            0..=13 | 20 => json!([op]),
            14 | 16 => json!([op, r.ty(key, definitions)?]),
            21 if key => json!([op, r.ty(key, definitions)?]),
            15 | 17 => json!([op, r.ty(key, definitions)?, r.ty(key, definitions)?]),
            18 => {
                let n = r.count()?;
                let mut types = Vec::new();
                for _ in 0..n {
                    types.push(r.ty(key, definitions)?);
                }
                json!([op, types])
            }
            19 => {
                let index = r.count()?;
                if index >= definitions {
                    return Err("Malformed: schema definition reference".into());
                }
                json!([op, index])
            }
            _ => return Err(format!("Malformed: schema opcode {op}").into()),
        })
    }
    fn removed(&mut self) -> Result<bool, Error> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("Malformed: schema tombstone".into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Schema {
    root: Value,
    definitions: Vec<Value>,
    key: bool,
}
impl Schema {
    /// The codec schema for a checked value type and its nominal definitions.
    pub fn value(root: Value, definitions: Vec<Value>) -> Self {
        Self {
            root,
            definitions,
            key: false,
        }
    }

    pub fn root(&self) -> &Value {
        &self.root
    }

    pub fn definitions(&self) -> &[Value] {
        &self.definitions
    }

    pub fn is_key(&self) -> bool {
        self.key
    }

    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        let key = match r.byte()? {
            3 => false,
            4 => true,
            _ => return Err("Malformed: schema version".into()),
        };
        let def_count = r.count()?;
        let mut definitions = Vec::new();
        for _ in 0..def_count {
            let name = r.name()?;
            let count = r.count()?;
            let mut arguments = Vec::new();
            for _ in 0..count {
                arguments.push(r.ty(key, def_count)?);
            }
            let kind = r.byte()?;
            let body = match kind {
                0 => {
                    let n = r.count()?;
                    let mut fields = Vec::new();
                    for _ in 0..n {
                        fields.push(
                            json!({"removed":r.removed()?,"name":r.name()?,"type":r.ty(key, def_count)?}),
                        );
                    }
                    json!(fields)
                }
                1 => {
                    let n = r.count()?;
                    let mut variants = Vec::new();
                    for _ in 0..n {
                        let removed = r.removed()?;
                        let name = r.name()?;
                        let n = r.count()?;
                        let mut fields = Vec::new();
                        for _ in 0..n {
                            fields.push(r.ty(key, def_count)?);
                        }
                        variants.push(json!({"removed":removed,"name":name,"fields":fields}));
                    }
                    json!(variants)
                }
                2 => r.ty(key, def_count)?,
                _ => return Err("Malformed: schema definition kind".into()),
            };
            definitions.push(json!({"name":name,"arguments":arguments,"kind":kind,"body":body}));
        }
        let root = r.ty(key, def_count)?;
        r.done()?;
        Ok(Self {
            root,
            definitions,
            key,
        })
    }
    pub fn javascript(&self, name: &str) -> String {
        format!(
            "export const {name} = makeCodec({}, {}, {});\n",
            self.root,
            json!(self.definitions),
            self.key
        )
    }
    pub fn declarations(&self, name: &str) -> String {
        let mut out = self.type_declarations(name);
        out.push_str(&format!("export const {name}: Codec<{name}>;\n"));
        out
    }

    fn type_declarations(&self, name: &str) -> String {
        let mut out = String::new();
        for (i, d) in self.definitions.iter().enumerate() {
            let ty = Self::definition_type(d, &|index| format!("{name}Def{index}"));
            out.push_str(&format!("export type {name}Def{i} = {ty};\n"));
        }
        out.push_str(&format!(
            "export type {name} = {};\n",
            Self::typescript(&self.root, &|index| format!("{name}Def{index}"))
        ));
        out
    }
    fn definition_type(d: &Value, reference: &dyn Fn(usize) -> String) -> String {
        let ty = match d["kind"].as_u64().unwrap() {
            0 => format!(
                "{{ {} }}",
                d["body"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|f| f["removed"] == false)
                    .map(|f| format!("{}: {}", f["name"], Self::typescript(&f["type"], reference)))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            1 => d["body"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v["removed"] == false)
                .map(|v| {
                    let fields = v["fields"].as_array().unwrap();
                    let payload = match fields.len() {
                        0 => String::new(),
                        1 => format!("; value: {}", Self::typescript(&fields[0], reference)),
                        _ => format!(
                            "; values: [{}]",
                            fields
                                .iter()
                                .map(|f| Self::typescript(f, reference))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    };
                    format!("{{ tag: {}{payload} }}", v["name"])
                })
                .collect::<Vec<_>>()
                .join(" | "),
            _ => Self::typescript(&d["body"], reference),
        };
        if ty.is_empty() { "never".into() } else { ty }
    }
    fn typescript(t: &Value, reference: &dyn Fn(usize) -> String) -> String {
        let op = t[0].as_u64().unwrap();
        match op {
            0 => "undefined".into(),
            1 => "boolean".into(),
            2 | 13 => "string".into(),
            6 | 10 => "bigint".into(),
            3..=12 => "number".into(),
            14 if t[1] == json!([3]) => "Uint8Array".into(),
            14 => format!("Array<{}>", Self::typescript(&t[1], reference)),
            15 => format!(
                "ReadonlyMap<{}, {}>",
                Self::typescript(&t[1], reference),
                Self::typescript(&t[2], reference)
            ),
            16 => format!("Option<{}>", Self::typescript(&t[1], reference)),
            17 => format!(
                "Result<{}, {}>",
                Self::typescript(&t[1], reference),
                Self::typescript(&t[2], reference)
            ),
            18 => format!(
                "[{}]",
                t[1].as_array()
                    .unwrap()
                    .iter()
                    .map(|t| Self::typescript(t, reference))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            19 => reference(t[1].as_u64().unwrap() as usize),
            20 => "never".into(),
            21 => format!("{{ value: {} }}", Self::typescript(&t[1], reference)),
            _ => unreachable!(),
        }
    }
}

pub struct Exported {
    pub kind: EntryKind,
    pub identity: Vec<u8>,
    pub args: Vec<u8>,
    pub result: Vec<u8>,
    pub recovery: Option<Recovery>,
    pub reply_max: u64,
    pub reads: Option<Reads>,
    pub args_fp: u64,
    pub result_fp: u64,
    pub revision: Vec<u8>,
    pub slots: Vec<ExportedSlot>,
    pub value: Vec<u8>,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Recovery {
    Recovered,
    Unrecovered,
    Participating,
}

impl Recovery {
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Recovered => "Recovered",
            Self::Unrecovered => "Unrecovered",
            Self::Participating => "Participating",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reads {
    Primary,
    Follower(u64),
}

#[derive(serde::Serialize)]
pub struct DeclaredCollection {
    pub name: String,
    pub id: u32,
    pub owner: u32,
    pub kind: CollectionKind,
}

pub struct ExportedSlot {
    pub name: String,
    pub kind: SlotKind,
    pub key: Vec<u8>,
    pub key_json: Vec<u8>,
    pub value: Vec<u8>,
}

#[derive(serde::Serialize)]
pub struct QuerySlot {
    pub kind: SlotKind,
    pub key_json: Schema,
    pub name: String,
    pub key: Schema,
    #[serde(rename = "value")]
    pub row: Schema,
}

impl Exported {
    /// The Event `Described.result`: the codec of (domain, value, slots,
    /// payload schema). Describe derives `value` and `slots` from this tuple.
    pub fn event_schemas(&self) -> Result<(QueryBinding, Schema), Error> {
        let mut r = self.event_schema_reader()?;
        r.bytes()?;
        describe::read_slots(&mut r)?;
        Ok((self.query_schemas()?, self.event_payload(r)?))
    }

    fn event_schema_reader(&self) -> Result<Reader<'_>, Error> {
        if self.args_fp != codec_fingerprint(&self.args)
            || self.result_fp != codec_fingerprint(&self.result)
        {
            return Err("Malformed: event schema fingerprint".into());
        }
        let mut r = Reader::new(&self.result);
        if r.name()? != "hirsel.event.v1" {
            return Err("Malformed: event domain".into());
        }
        Ok(r)
    }

    fn event_payload(&self, mut r: Reader<'_>) -> Result<Schema, Error> {
        let payload = Schema::read(&r.bytes()?)?;
        r.done()?;
        if payload.key {
            return Err("Malformed: event payload needs a value schema".into());
        }
        if Schema::read(&self.args)?.key {
            return Err("Malformed: event topic needs a value schema".into());
        }
        Ok(payload)
    }

    pub fn query_schemas(&self) -> Result<QueryBinding, Error> {
        let value = Schema::read(&self.value)?;
        if value.key {
            return Err("Malformed: query result needs a value schema".into());
        }
        let mut slots = Vec::new();
        for slot in &self.slots {
            let key = match slot.kind {
                SlotKind::Table | SlotKind::Log | SlotKind::Groups | SlotKind::SeqTable => {
                    Schema::read(&slot.key)?
                }
                SlotKind::Cell if slot.key.is_empty() => Schema::read(&[4, 0, 0, 0, 0, 0])?,
                SlotKind::Cell => return Err("Malformed: cell slot carries a key schema".into()),
            };
            let row = Schema::read(&slot.value)?;
            let key_json = Schema::read(&slot.key_json)?;
            if !key.key || row.key || key_json.key {
                return Err(
                    "Malformed: slot needs an ordered key schema and a value schema".into(),
                );
            }
            slots.push(QuerySlot {
                kind: slot.kind,
                key_json,
                name: slot.name.clone(),
                key,
                row,
            });
        }
        Ok(QueryBinding { value, slots })
    }

    /// The Room `Described.result`: the codec of (value, slots, state schema,
    /// message schema, peers, spokes, state bound, message bound). Describe derives
    /// `value` and `slots` from this tuple.
    pub fn room_schemas(&self) -> Result<(QueryBinding, RoomBinding), Error> {
        let mut r = Reader::new(&self.result);
        r.bytes()?;
        r.bytes()?;
        let state = Schema::read(&r.bytes()?)?;
        let message = Schema::read(&r.bytes()?)?;
        let (peers, spokes, state_max, message_max) = (
            r.count()? as u32,
            r.count()? as u32,
            r.count()? as u32,
            r.count()? as u32,
        );
        r.done()?;
        if state.key || message.key {
            return Err("Malformed: room state and message need value schemas".into());
        }
        let room = RoomBinding {
            state,
            message,
            peers,
            spokes,
            state_max,
            message_max,
        };
        Ok((self.query_schemas()?, room))
    }
}

// std.codec.fingerprint_of uses the reflected CRC-64-AVRO polynomial.
fn codec_fingerprint(bytes: &[u8]) -> u64 {
    const POLYNOMIAL: u64 = 0xc15d213aa4d7a795;
    let mut fingerprint = POLYNOMIAL;
    for &byte in bytes {
        fingerprint ^= u64::from(byte);
        for _ in 0..8 {
            let bit = fingerprint & 1;
            fingerprint = (fingerprint >> 1) ^ (POLYNOMIAL & 0u64.wrapping_sub(bit));
        }
    }
    fingerprint
}

pub struct Describe {
    pub digest: Vec<u8>,
    pub target: String,
    pub n_place: u64,
    pub revision: Vec<u8>,
    pub exported: Vec<Exported>,
    pub tables: Vec<DeclaredCollection>,
    pub bindings: Vec<HttpBinding>,
    pub hooks: Vec<Hook>,
    pub host_entries: Vec<HubExport>,
    pub sizing: Option<Vec<u8>>,
}

pub struct HubExport {
    pub entry: hirsel_core_ids::launch::HubEntryBinding,
    pub revision: Vec<u8>,
}

pub struct Hook {
    pub role: HookRole,
    pub identity: Vec<u8>,
    pub revision: Vec<u8>,
    pub byte_limit: u64,
    pub step_limit: u64,
}

pub fn place_error(bytes: &[u8]) -> Result<String, Error> {
    let mut r = Reader::new(bytes);
    let message = match r.count()? {
        0 => format!(
            "PlaceCapacity(Room {{ requested: {}, available: {} }})",
            r.word()?,
            r.word()?
        ),
        1 => format!("AlreadyRegistered({:?})", r.bytes()?),
        2 => "Bounds".to_owned(),
        3 => http::bind_error(&mut r)?,
        4 => {
            let entry = r.bytes()?;
            let entry = String::from_utf8_lossy(entry.get(1..).unwrap_or_default()).into_owned();
            format!(
                "UnservableView({entry}, Room {{ requested: {}, available: {} }})",
                r.word()?,
                r.word()?
            )
        }
        5 => format!("Migrate: {}", String::from_utf8_lossy(&r.bytes()?)),
        _ => return Err("Malformed: describe error tag".into()),
    };
    r.done()?;
    Ok(message)
}

/// Complete all generation before touching the requested output directory.
pub fn generate(describe: &Describe) -> Result<BTreeMap<String, String>, Error> {
    generate_with_frame(
        describe,
        include_bytes!("../../../core/programs/runner/frame-schema.bin"),
    )
}

fn generate_with_frame(
    describe: &Describe,
    frame_schema: &[u8],
) -> Result<BTreeMap<String, String>, Error> {
    let ir = BindingIr::from_describe(describe)?;
    let mut js = RUNTIME.to_owned();
    let mut dts = DECLARATIONS.to_owned();
    let mut entries = "import * as codec from './codec.js';\n".to_owned();
    let has_events = ir
        .entries
        .iter()
        .any(|entry| matches!(entry.binding, EntryBinding::Event { .. }));
    let (transport, event_kind) = if has_events {
        ("EventTransport", " | 'event'")
    } else {
        ("Transport", "")
    };
    entries.push_str(&format!("export const identity = Object.freeze({{digest:Uint8Array.from({}),target:{},n_place:{}n}});\n",json!(ir.digest),json!(ir.target),ir.n_place));
    entries.push_str(&format!(
        "/** @type {{typeof import('./entries.js').tables}} */\nexport const tables = Object.freeze({});\n",
        json!(ir.tables)
    ));
    entries.push_str("/** @type {import('../client/live.js').Want[]} */\nexport const want = [\n");
    for entry in &ir.entries {
        let recovery = match entry.recovery() {
            Some(kind) => format!("{{tag:'Some',value:{{tag:'{}'}}}}", kind.wire_name()),
            None => "{tag:'None'}".into(),
        };
        entries.push_str(&format!(
            "{{identity:Uint8Array.from({}),args_fp:{}n,result_fp:{}n,recovery:{recovery}}},\n",
            json!(entry.identity),
            entry.args_fp,
            entry.result_fp
        ));
    }
    entries.push_str("];\nexport const recovery = Object.freeze(want.map(entry => entry.recovery.tag === 'None' ? null : entry.recovery.value.tag.toLowerCase()));\n/** @type {typeof import('./entries.js').kind} */\nexport const kind = Object.freeze([");
    for entry in &ir.entries {
        entries.push_str(&format!("{},", json!(entry.kind())));
    }
    // Each entry's stub path and argument codec, so a preview registry keyed by stub path can
    // decode a stored intent that no caller of this process submitted (sdk.md "L3 reconciliation").
    entries.push_str("]);\n/** @type {typeof import('./entries.js').stub} */\nexport const stub = Object.freeze([");
    for (i, entry) in ir.entries.iter().enumerate() {
        entries.push_str(&format!(
            "{{path:{},args:codec.Args{i}}},",
            json!(entry.path.join("."))
        ));
    }
    entries.push_str(&format!(
        "]);\n/** @param {{import('../client/live.js').{transport}}} client */\nexport function bind(client) {{\n"
    ));
    entries.push_str("const call = Object.create(null), subscribe = Object.create(null), subscribeDecoded = Object.create(null), room = Object.create(null);\n/** @param {{[name: string]: unknown}} root @param {string[]} path */\nconst ns = (root, path) => path.reduce((o, k) => /** @type {{[name: string]: unknown}} */ (o[k] ??= Object.create(null)), root);\n");
    let mut calls = StubTypes::default();
    let mut subscriptions = StubTypes::default();
    let mut decoded = StubTypes::default();
    let mut rooms = StubTypes::default();
    for (i, entry) in ir.entries.iter().enumerate() {
        let args = &entry.args;
        let arg_name = format!("Args{i}");
        js.push_str(&args.javascript(&arg_name));
        dts.push_str(&args.declarations(&arg_name));
        let path = &entry.path;
        let (name, module) = path.split_last().expect("stub path has a module");
        let at = |root: &str| format!("ns({root},{})[{}]", json!(module), json!(name));
        let query = match &entry.binding {
            EntryBinding::Compute { result }
            | EntryBinding::Transact { result, .. }
            | EntryBinding::Granted { result } => {
                let result_name = format!("Result{i}");
                js.push_str(&result.javascript(&result_name));
                dts.push_str(&result.declarations(&result_name));
                entries.push_str(&format!("{} = (/** @type {{codec.{arg_name}}} */ args, /** @type {{import('../client/live.js').CallOptions | undefined}} */ options) => client.call(want[{i}],codec.{arg_name}.encode(args),codec.{result_name}.decode,options);\n", at("call")));
                calls.insert(
                    path,
                    format!("(args: codec.{arg_name}, options?: CallOptions) => PendingCall<Outcome<codec.{result_name}>>"),
                );
                continue;
            }
            EntryBinding::Query(query)
            | EntryBinding::Room { query, .. }
            | EntryBinding::Event { query, .. } => query,
        };
        {
            if let EntryBinding::Query(_) = entry.binding {
                entries.push_str(&format!(
                    "{} = (/** @type {{codec.{arg_name}}} */ args) => client.subscribe(want[{i}],codec.{arg_name}.encode(args));\n",
                    at("subscribe")
                ));
                subscriptions.insert(path, format!("(args: codec.{arg_name}) => Subscription"));
            }
            let value = format!("Value{i}");
            js.push_str(&query.value.javascript(&value));
            dts.push_str(&query.value.declarations(&value));
            let mut names = Vec::new();
            let mut key_codecs = Vec::new();
            let mut row_codecs = Vec::new();
            let mut slot_types = Vec::new();
            let mut slot_keys = Vec::new();
            for (s, slot) in query.slots.iter().enumerate() {
                let key = format!("Key{i}_{s}");
                let row = format!("RowValue{i}_{s}");
                js.push_str(&slot.key.javascript(&key));
                js.push_str(&slot.row.javascript(&row));
                dts.push_str(&slot.key.declarations(&key));
                dts.push_str(&slot.row.declarations(&row));
                let slot_name = json!(slot.name);
                slot_types.push(format!(
                    "{slot_name}: DecodedRow<{slot_name}, codec.{key}, codec.{row}>"
                ));
                slot_keys.push(format!("{slot_name}: codec.{key}"));
                names.push(slot_name);
                key_codecs.push(format!("codec.{key}"));
                row_codecs.push(format!("codec.{row}"));
            }
            let decode = format!(
                "queryCodec(codec.{value}, {}, [{}], [{}])",
                json!(names),
                key_codecs.join(","),
                row_codecs.join(",")
            );
            let slots = format!("{{ {} }}", slot_types.join("; "));
            let keys = format!("{{ {} }}", slot_keys.join("; "));
            if let EntryBinding::Event { payload, .. } = &entry.binding {
                let payload_name = format!("Payload{i}");
                js.push_str(&payload.javascript(&payload_name));
                dts.push_str(&payload.declarations(&payload_name));
                entries.push_str(&format!(
                    "{} = (/** @type {{codec.{arg_name}}} */ topic) => client.subscribeEvent(want[{i}],codec.{arg_name}.encode(topic),bytes => bytes.slice());\n",
                    at("subscribe")
                ));
                entries.push_str(&format!(
                    "{} = (/** @type {{codec.{arg_name}}} */ topic) => client.subscribeEvent(want[{i}],codec.{arg_name}.encode(topic),codec.{payload_name}.decode,{decode});\n",
                    at("subscribeDecoded")
                ));
                subscriptions.insert(path, format!("(topic: codec.{arg_name}) => Subscription"));
                decoded.insert(
                    path,
                    format!(
                        "(topic: codec.{arg_name}) => Subscription<codec.{value}, {slots}, {keys}>"
                    ),
                );
                continue;
            }
            if let EntryBinding::Room { room: live, .. } = &entry.binding {
                let (state, message) = (format!("State{i}"), format!("Message{i}"));
                js.push_str(&live.state.javascript(&state));
                js.push_str(&live.message.javascript(&message));
                dts.push_str(&live.state.declarations(&state));
                dts.push_str(&live.message.declarations(&message));
                entries.push_str(&format!(
                    "{} = (/** @type {{codec.{arg_name}}} */ args, /** @type {{import('../client/live.js').RoomHandlers<codec.{state}, codec.{message}> | undefined}} */ handlers) => client.room(want[{i}],codec.{arg_name}.encode(args),handlers ?? {{}},{decode},{{state:codec.{state},message:codec.{message},peers:{},spokes:{},stateMax:{},messageMax:{}}});\n",
                    at("room"), live.peers, live.spokes, live.state_max, live.message_max
                ));
                let types =
                    format!("codec.{state}, codec.{message}, codec.{value}, {slots}, {keys}");
                rooms.insert(
                    path,
                    format!("(args: codec.{arg_name}, handlers?: RoomHandlers<codec.{state}, codec.{message}>) => LiveRoom<{types}>"),
                );
                continue;
            }
            entries.push_str(&format!(
                "{} = (/** @type {{codec.{arg_name}}} */ args, /** @type {{(() => void) | undefined}} */ changed = undefined, /** @type {{((reason: ViewEnd) => void) | undefined}} */ ended = undefined) => observeView(client,client.subscribe(want[{i}],codec.{arg_name}.encode(args),{decode}),changed,ended);\n",
                at("subscribeDecoded")
            ));
            let sub = format!("Subscription<codec.{value}, {slots}, {keys}>");
            decoded.insert(path, format!("(args: codec.{arg_name}, changed?: () => void, ended?: (reason: ViewEnd) => void) => {sub}"));
        }
    }
    entries.push_str("return {call,subscribe,subscribeDecoded,room};\n}\n");
    if !decoded.is_empty() || !rooms.is_empty() {
        entries.push_str(include_str!("sdk_query_codec.js"));
    }
    let query_codec = if decoded.is_empty() && rooms.is_empty() {
        ""
    } else {
        "export type ViewEnd = import('../client/live.js').SubscriptionEnd | {tag: string};\n\
         type ProjectionRow = DecodedRow<string, unknown, unknown>;\n\
         export function queryCodec<V>(value: codec.Codec<V>, names: string[], keys: codec.Codec<unknown>[], rows: codec.Codec<unknown>[], keyPrefixBytes?: number):\n\
           import('../client/live.js').SubscriptionCodec<V, Record<string, ProjectionRow>, Record<string, unknown>>;\n"
    };
    let entry_dts = format!(
        "import type * as codec from './codec.js';\nimport type {{CallOptions, Option, Outcome, LiveRoom, RoomHandlers, Subscription, PendingCall, {transport}, Want}} from '../client/live.js';\nexport const identity: {{readonly digest: Uint8Array; readonly target: string; readonly n_place: bigint}};\nexport const want: Want[];\nexport const recovery: ReadonlyArray<'recovered' | 'unrecovered' | 'participating' | null>;\nexport const kind: ReadonlyArray<'compute' | 'transact' | 'query' | 'granted' | 'room'{event_kind}>;\nexport const tables: ReadonlyArray<{{name: string; id: number; owner: number; kind: 'table' | 'index' | 'cell' | 'log' | 'blobs' | 'seqtable'}}>;\nexport const stub: ReadonlyArray<{{readonly path: string; readonly args: {{decode(bytes: Uint8Array): unknown}}}}>;\nexport type DecodedRow<S, K, V> = {{slot: S; key: K; value: Option<V>}};\n{query_codec}export function bind(client: {transport}): {{call: {}; subscribe: {}; subscribeDecoded: {}; room: {} }};\n",
        calls.render(),
        subscriptions.render(),
        decoded.render(),
        rooms.render()
    );
    let mut files = BTreeMap::from([
        ("codec.js".into(), js),
        ("codec.d.ts".into(), dts),
        ("entries.js".into(), entries),
        ("entries.d.ts".into(), entry_dts),
    ]);
    http::generate(&ir, &mut files)?;
    let (http_import, http_type) = if ir.bindings.is_empty() {
        (
            "/** @type {(client: Client, options: import('../client/live.js').Options['http']) => object} */\nconst bindHttp = (_client, _options) => ({});",
            "type PlaceHttp = Record<never, never>;",
        )
    } else {
        (
            "import {bindHttp} from './http.js';",
            "type PlaceHttp = ReturnType<typeof import('./http.js').bindHttp>;",
        )
    };
    files.insert(
        "place.js".into(),
        format!("{http_import}\n{}", include_str!("sdk_place.js")),
    );
    files.insert(
        "place.d.ts".into(),
        format!("{http_type}\n{}", include_str!("sdk_place.d.ts")),
    );
    files.insert("manifest.json".into(), manifest::render(&ir)?);
    let schema = contract::ClientSchema::from_frame(frame_schema)?;
    files.insert("package.json".into(), ESM.into());
    protocol::emit_http_outcome(&schema, &mut files)?;
    browser::manifest(&mut files)?;
    Ok(files)
}
/// How to publish a TypeScript SDK. Browser-only output is plain ESM with no
/// package metadata or Node entry point.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TsOutput {
    #[default]
    Packaged,
    BrowserOnly,
}

/// Generate the shared TypeScript protocol sources independently of any Place.
pub fn write_ts_protocol(frame_schema: &[u8], out: &Path) -> Result<(), Error> {
    write_ts_protocol_as(frame_schema, out, TsOutput::Packaged)
}

pub fn write_ts_protocol_as(
    frame_schema: &[u8],
    out: &Path,
    format: TsOutput,
) -> Result<(), Error> {
    let mut files = BTreeMap::from([
        ("codec.js".into(), RUNTIME.into()),
        ("codec.d.ts".into(), DECLARATIONS.into()),
    ]);
    protocol::emit(frame_schema, &mut files)?;
    if format == TsOutput::BrowserOnly {
        require_browser_output(out, &["package.json"])?;
        files.remove("package.json");
    }
    write_files(&files, out)
}

pub fn write(describe: &Describe, out: &Path) -> Result<(), Error> {
    let files = generate(describe)?;
    write_place(&files, out, TsOutput::Packaged)
}

pub fn write_with_frame(describe: &Describe, frame_schema: &[u8], out: &Path) -> Result<(), Error> {
    write_with_frame_as(describe, frame_schema, out, TsOutput::Packaged)
}

pub fn write_with_frame_as(
    describe: &Describe,
    frame_schema: &[u8],
    out: &Path,
    format: TsOutput,
) -> Result<(), Error> {
    let mut files = generate_with_frame(describe, frame_schema)?;
    if format == TsOutput::BrowserOnly {
        require_browser_output(out, &["package.json"])?;
        files.remove("package.json");
    }
    write_place(&files, out, format)
}

fn require_browser_output(dir: &Path, absent: &[&str]) -> Result<(), Error> {
    for name in absent {
        let path = dir.join(name);
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
            Ok(_) => {
                return Err(format!(
                    "{}: use a fresh output tree for --browser-only",
                    path.display()
                )
                .into());
            }
        }
    }
    Ok(())
}

fn write_place(
    files: &BTreeMap<String, String>,
    out: &Path,
    format: TsOutput,
) -> Result<(), Error> {
    let name = out
        .file_name()
        .ok_or("SDK output must name a Place directory")?;
    if name == "client" {
        return Err(
            "SDK output directory name 'client' is reserved for the shared browser client".into(),
        );
    }
    if out.join("client").try_exists()? {
        return Err(format!(
            "{} contains an old SDK client tree; generate into a fresh Place directory",
            out.display()
        )
        .into());
    }
    let parent = out
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    browser::write_client(parent, format)?;
    publish::place(out, files, &["http.js", "http.d.ts"])
}

/// Generate a source-only Swift Place binding and its shared kernel from Describe.
pub fn write_swift_remote(
    describe: &Describe,
    frame_schema: &[u8],
    out: &Path,
) -> Result<(), Error> {
    swift::remote::write(&BindingIr::from_describe(describe)?, frame_schema, out)
}

/// Generate the Rust kernel's protocol module independently of any Place.
pub fn write_rust_protocol(frame_schema: &[u8], out: &Path) -> Result<(), Error> {
    let files = BTreeMap::from([("protocol.rs".to_owned(), rust::protocol(frame_schema)?)]);
    write_files(&files, out)
}

/// Generate a source-only Rust Place binding and its shared kernel from Describe.
pub fn write_rust_remote(
    describe: &Describe,
    frame_schema: &[u8],
    out: &Path,
) -> Result<(), Error> {
    rust::write(&BindingIr::from_describe(describe)?, frame_schema, out)
}

/// Generate a typed native Hirsel Place binding package in memory from Describe.
pub fn generate_hirsel(
    describe: &Describe,
    package_name: &str,
) -> Result<BTreeMap<String, String>, Error> {
    hirsel::generate(describe, package_name)
}

/// Write a typed native Hirsel Place binding package atomically to `out`.
pub fn write_hirsel(describe: &Describe, out: &Path) -> Result<(), Error> {
    hirsel::write(describe, out)
}

fn write_files(files: &BTreeMap<String, String>, out: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(out)?;
    for (name, content) in files {
        let path = out.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)?;
    }
    Ok(())
}

#[cfg(test)]
hirsel_guard::install!();

#[cfg(test)]
mod schema_tests;
#[cfg(test)]
mod tests;
