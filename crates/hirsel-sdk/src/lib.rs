//! TypeScript bindings from the runner's describe output and codec schemas.
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

type Error = Box<dyn std::error::Error>;
pub const RUNTIME: &str = include_str!("sdk_codec.js");
const DECLARATIONS: &str = include_str!("sdk_codec.d.ts");

pub mod compute;
mod describe;
mod http;
mod manifest;
mod stubs;
pub mod swift;

pub use http::HttpBinding;
pub use manifest::manifest_json;
use stubs::StubTypes;
pub use stubs::{entry_path, path_collision, stub_paths};

pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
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
    fn ty(&mut self, key: bool) -> Result<Value, Error> {
        let op = self.byte()?;
        Ok(match op {
            0..=13 | 20 => json!([op]),
            14 | 16 => json!([op, self.ty(key)?]),
            21 if key => json!([op, self.ty(key)?]),
            15 | 17 => json!([op, self.ty(key)?, self.ty(key)?]),
            18 => {
                let n = self.count()?;
                let mut types = Vec::new();
                for _ in 0..n {
                    types.push(self.ty(key)?);
                }
                json!([op, types])
            }
            19 => json!([op, self.count()?]),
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
        let mut r = Reader { bytes, at: 0 };
        let key = match r.byte()? {
            3 => false,
            4 => true,
            _ => return Err("Malformed: schema version".into()),
        };
        let n = r.count()?;
        let mut definitions = Vec::new();
        for _ in 0..n {
            let name = r.name()?;
            let count = r.count()?;
            let mut arguments = Vec::new();
            for _ in 0..count {
                arguments.push(r.ty(key)?);
            }
            let kind = r.byte()?;
            let body = match kind {
                0 => {
                    let n = r.count()?;
                    let mut fields = Vec::new();
                    for _ in 0..n {
                        fields.push(
                            json!({"removed":r.removed()?,"name":r.name()?,"type":r.ty(key)?}),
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
                            fields.push(r.ty(key)?);
                        }
                        variants.push(json!({"removed":removed,"name":name,"fields":fields}));
                    }
                    json!(variants)
                }
                2 => r.ty(key)?,
                _ => return Err("Malformed: schema definition kind".into()),
            };
            definitions.push(json!({"name":name,"arguments":arguments,"kind":kind,"body":body}));
        }
        let root = r.ty(key)?;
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
            let mut ty = match d["kind"].as_u64().unwrap() {
                0 => format!(
                    "{{ {} }}",
                    d["body"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|f| f["removed"] == false)
                        .map(|f| format!("{}: {}", f["name"], Self::typescript(&f["type"], name)))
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
                            1 => format!("; value: {}", Self::typescript(&fields[0], name)),
                            _ => format!(
                                "; values: [{}]",
                                fields
                                    .iter()
                                    .map(|f| Self::typescript(f, name))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        };
                        format!("{{ tag: {}{payload} }}", v["name"])
                    })
                    .collect::<Vec<_>>()
                    .join(" | "),
                _ => Self::typescript(&d["body"], name),
            };
            if ty.is_empty() {
                ty = "never".into();
            }
            out.push_str(&format!("export type {name}Def{i} = {ty};\n"));
        }
        out.push_str(&format!(
            "export type {name} = {};\n",
            Self::typescript(&self.root, name)
        ));
        out
    }
    fn typescript(t: &Value, prefix: &str) -> String {
        let op = t[0].as_u64().unwrap();
        match op {
            0 => "undefined".into(),
            1 => "boolean".into(),
            2 | 13 => "string".into(),
            6 | 10 => "bigint".into(),
            3..=12 => "number".into(),
            14 if t[1] == json!([3]) => "Uint8Array".into(),
            14 => format!("Array<{}>", Self::typescript(&t[1], prefix)),
            15 => format!(
                "ReadonlyMap<{}, {}>",
                Self::typescript(&t[1], prefix),
                Self::typescript(&t[2], prefix)
            ),
            16 => format!("Option<{}>", Self::typescript(&t[1], prefix)),
            17 => format!(
                "Result<{}, {}>",
                Self::typescript(&t[1], prefix),
                Self::typescript(&t[2], prefix)
            ),
            18 => format!(
                "[{}]",
                t[1].as_array()
                    .unwrap()
                    .iter()
                    .map(|t| Self::typescript(t, prefix))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            19 => format!("{prefix}Def{}", t[1]),
            20 => "never".into(),
            21 => format!("{{ value: {} }}", Self::typescript(&t[1], prefix)),
            _ => unreachable!(),
        }
    }
}

pub struct Exported {
    pub kind: u32,
    pub identity: Vec<u8>,
    pub args: Vec<u8>,
    pub result: Vec<u8>,
    pub recovery: Option<Recovery>,
    pub args_fp: u64,
    pub result_fp: u64,
    pub revision: Vec<u8>,
    pub slots: Vec<ExportedSlot>,
    pub value: Vec<u8>,
}

#[derive(Clone, Copy, serde::Serialize)]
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

#[derive(serde::Serialize)]
pub struct DeclaredCollection {
    pub name: String,
    pub id: u32,
    pub owner: u32,
    pub kind: u8,
}

#[derive(PartialEq, Eq)]
pub struct ExportedSlot {
    pub name: String,
    pub kind: u32,
    pub key: Vec<u8>,
    pub key_json: Vec<u8>,
    pub value: Vec<u8>,
}

pub struct QuerySchemas {
    value: Schema,
    slots: Vec<QuerySlot>,
}

pub struct EventSchemas {
    query: QuerySchemas,
    payload: Schema,
}

impl EventSchemas {
    pub fn describe_types(self, name: impl Fn(&Schema) -> String) -> (String, Vec<Schema>) {
        let payload = name(&self.payload);
        let (mut description, mut schemas) = self.query.describe_types(name);
        description.push_str(&format!(", event: {payload}"));
        schemas.push(self.payload);
        (description, schemas)
    }
}

impl QuerySchemas {
    pub fn describe_types(self, name: impl Fn(&Schema) -> String) -> (String, Vec<Schema>) {
        let mut description = name(&self.value);
        let mut schemas = vec![self.value];
        for slot in self.slots {
            description.push_str(&format!(
                ", {}: rows[{}, {}]",
                slot.name,
                name(&slot.key),
                name(&slot.row)
            ));
            schemas.extend([slot.key, slot.row]);
        }
        (description, schemas)
    }
}

/// A Room entry's schemas: the admission view's Grant value and slots, then
/// the room's State and Message codecs and its bounds (runner.room).
pub struct RoomSchemas {
    query: QuerySchemas,
    state: Schema,
    message: Schema,
    peers: u32,
    state_max: u32,
    message_max: u32,
}

impl RoomSchemas {
    pub fn describe_types(self, name: impl Fn(&Schema) -> String) -> (String, Vec<Schema>) {
        let types = format!(
            ", state: {}, message: {}",
            name(&self.state),
            name(&self.message)
        );
        let (mut description, mut schemas) = self.query.describe_types(name);
        description.push_str(&types);
        schemas.extend([self.state, self.message]);
        (description, schemas)
    }
}

pub(crate) struct QuerySlot {
    pub name: String,
    pub key: Schema,
    pub row: Schema,
}

impl Exported {
    pub fn event_schemas(&self) -> Result<EventSchemas, Error> {
        if self.args_fp != codec_fingerprint(&self.args)
            || self.result_fp != codec_fingerprint(&self.result)
        {
            return Err("Malformed: event schema fingerprint".into());
        }
        let mut r = Reader::new(&self.result);
        if r.name()? != "hirsel.event.v1" || r.bytes()? != self.value {
            return Err("Malformed: event domain or value schema".into());
        }
        if r.count()? != self.slots.len() {
            return Err("Malformed: event slot count".into());
        }
        for slot in &self.slots {
            if &describe::read_slot(&mut r)? != slot {
                return Err("Malformed: event slot schema".into());
            }
        }
        let payload = Schema::read(&r.bytes()?)?;
        r.done()?;
        if payload.key {
            return Err("Malformed: event payload needs a value schema".into());
        }
        if Schema::read(&self.args)?.key {
            return Err("Malformed: event topic needs a value schema".into());
        }
        Ok(EventSchemas {
            query: self.query_schemas()?,
            payload,
        })
    }

    pub fn query_schemas(&self) -> Result<QuerySchemas, Error> {
        let value = Schema::read(&self.value)?;
        if value.key {
            return Err("Malformed: query result needs a value schema".into());
        }
        let mut slots = Vec::new();
        for slot in &self.slots {
            let key = match slot.kind {
                0 | 2 => Schema::read(&slot.key)?,
                1 if slot.key.is_empty() => Schema::read(&[4, 0, 0, 0, 0, 0])?,
                _ => return Err("Malformed: query slot kind or key schema".into()),
            };
            let row = Schema::read(&slot.value)?;
            if !key.key || row.key {
                return Err(
                    "Malformed: slot needs an ordered key schema and a value schema".into(),
                );
            }
            slots.push(QuerySlot {
                name: slot.name.clone(),
                key,
                row,
            });
        }
        Ok(QuerySchemas { value, slots })
    }

    /// The Room `Described.result`: the codec of (value, slots, state schema,
    /// message schema, peers, state bound, message bound).
    pub fn room_schemas(&self) -> Result<RoomSchemas, Error> {
        let mut r = Reader {
            bytes: &self.result,
            at: 0,
        };
        if r.bytes()? != self.value {
            return Err("Malformed: room result disagrees with its value schema".into());
        }
        r.bytes()?;
        let state = Schema::read(&r.bytes()?)?;
        let message = Schema::read(&r.bytes()?)?;
        let (peers, state_max, message_max) =
            (r.count()? as u32, r.count()? as u32, r.count()? as u32);
        r.done()?;
        if state.key || message.key {
            return Err("Malformed: room state and message need value schemas".into());
        }
        Ok(RoomSchemas {
            query: self.query_schemas()?,
            state,
            message,
            peers,
            state_max,
            message_max,
        })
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
}

pub struct Hook {
    pub role: &'static str,
    pub identity: Vec<u8>,
    pub revision: Vec<u8>,
    pub byte_limit: u64,
    pub step_limit: u64,
}

pub fn place_error(bytes: &[u8]) -> Result<String, Error> {
    let mut r = Reader { bytes, at: 0 };
    let message = match r.count()? {
        0 => format!(
            "PlaceCapacity(Room {{ requested: {}, available: {} }})",
            r.word()?,
            r.word()?
        ),
        1 => format!("AlreadyRegistered({:?})", r.bytes()?),
        2 => "Bounds".to_owned(),
        3 => http::bind_error(&mut r)?,
        _ => return Err("Malformed: describe error tag".into()),
    };
    r.done()?;
    Ok(message)
}

/// Complete all generation before touching the requested output directory.
pub fn generate(describe: &Describe) -> Result<BTreeMap<String, String>, Error> {
    let paths = stub_paths(describe)?;
    let mut js = RUNTIME.to_owned();
    let mut dts = DECLARATIONS.to_owned();
    let mut entries = "import * as codec from './codec.js';\n".to_owned();
    entries.push_str(&format!("export const identity = Object.freeze({{digest:Uint8Array.from({}),target:{},n_place:{}n}});\n",json!(describe.digest),json!(describe.target),describe.n_place));
    entries.push_str(&format!(
        "export const tables = Object.freeze({});\n",
        json!(describe.tables)
    ));
    entries.push_str("export const want = [\n");
    for entry in &describe.exported {
        let recovery = match entry.recovery {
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
    entries.push_str("];\nexport const recovery = Object.freeze(want.map(entry => entry.recovery.tag === 'None' ? null : entry.recovery.value.tag.toLowerCase()));\nexport const kind = Object.freeze([");
    for entry in &describe.exported {
        let kind = match entry.kind {
            0 => "compute",
            1 => "transact",
            2 => "query",
            3 => "granted",
            4 => "room",
            5 => "event",
            _ => return Err("Malformed: exported entry kind".into()),
        };
        entries.push_str(&format!("{},", json!(kind)));
    }
    entries.push_str("]);\nexport function bind(client) {\nconst call = Object.create(null), subscribe = Object.create(null), subscribeDecoded = Object.create(null), room = Object.create(null);\nconst ns = (root, path) => path.reduce((o, k) => o[k] ??= Object.create(null), root);\n");
    let mut calls = StubTypes::default();
    let mut subscriptions = StubTypes::default();
    let mut decoded = StubTypes::default();
    let mut rooms = StubTypes::default();
    let mut has_events = false;
    for (i, entry) in describe.exported.iter().enumerate() {
        let args = Schema::read(&entry.args)?;
        let arg_name = format!("Args{i}");
        js.push_str(&args.javascript(&arg_name));
        dts.push_str(&args.declarations(&arg_name));
        let path = &paths[i];
        let (name, module) = path.split_last().expect("stub path has a module");
        let at = |root: &str| format!("ns({root},{})[{}]", json!(module), json!(name));
        if matches!(entry.kind, 2 | 4 | 5) {
            let room_schemas = if entry.kind == 4 {
                Some(entry.room_schemas()?)
            } else {
                None
            };
            let (query, payload) = if entry.kind == 5 {
                let event = entry.event_schemas()?;
                (event.query, Some(event.payload))
            } else {
                (entry.query_schemas()?, None)
            };
            if entry.kind == 2 {
                entries.push_str(&format!("{} = (args,onChange,onEnd) => client.subscribe(want[{i}],codec.{arg_name}.encode(args),onChange,onEnd);\n", at("subscribe")));
                subscriptions.insert(path, format!(
                    "(args: codec.{arg_name}, onChange: (sub: Subscription, change: Change<Uint8Array, Record<number, SlotRow>>) => void, onEnd?: (reason: SubscriptionEnd) => void) => Subscription"
                ));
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
            if let Some(payload) = payload {
                has_events = true;
                let payload_name = format!("Payload{i}");
                js.push_str(&payload.javascript(&payload_name));
                dts.push_str(&payload.declarations(&payload_name));
                js.push_str(&format!(
                    "export const EventGroup{i} = makeEventGroup({}, {}, {}, {});\n",
                    query.value.root,
                    json!(query.value.definitions),
                    payload.root,
                    json!(payload.definitions),
                ));
                entries.push_str(&format!(
                    "{} = (topic,handlers) => client.subscribeEvent(want[{i}],codec.{arg_name}.encode(topic),handlers ?? {{}},bytes => codec.EventGroup{i}(bytes,true));\n",
                    at("subscribe")
                ));
                entries.push_str(&format!(
                    "{} = (topic,handlers) => client.subscribeEvent(want[{i}],codec.{arg_name}.encode(topic),handlers ?? {{}},codec.EventGroup{i},{decode});\n",
                    at("subscribeDecoded")
                ));
                subscriptions.insert(path, format!(
                    "(topic: codec.{arg_name}, handlers?: EventHandlers<Uint8Array, Uint8Array, Record<number, SlotRow>, Record<number, Uint8Array>>) => Subscription"
                ));
                decoded.insert(path, format!(
                    "(topic: codec.{arg_name}, handlers?: EventHandlers<codec.{payload_name}, codec.{value}, {slots}, {keys}>) => Subscription<codec.{value}, {slots}, {keys}>"
                ));
                continue;
            }
            if let Some(live) = room_schemas {
                let (state, message) = (format!("State{i}"), format!("Message{i}"));
                js.push_str(&live.state.javascript(&state));
                js.push_str(&live.message.javascript(&message));
                dts.push_str(&live.state.declarations(&state));
                dts.push_str(&live.message.declarations(&message));
                entries.push_str(&format!(
                    "{} = (args,handlers) => client.room(want[{i}],codec.{arg_name}.encode(args),handlers ?? {{}},{decode},{{state:codec.{state},message:codec.{message},peers:{},stateMax:{},messageMax:{}}});\n",
                    at("room"), live.peers, live.state_max, live.message_max
                ));
                let types =
                    format!("codec.{state}, codec.{message}, codec.{value}, {slots}, {keys}");
                rooms.insert(
                    path,
                    format!("(args: codec.{arg_name}, handlers?: RoomHandlers<{types}>) => LiveRoom<{types}>"),
                );
                continue;
            }
            entries.push_str(&format!(
                "{} = (args,onChange,onEnd) => client.subscribe(want[{i}],codec.{arg_name}.encode(args),onChange,onEnd,{decode});\n",
                at("subscribeDecoded")
            ));
            let sub = format!("Subscription<codec.{value}, {slots}, {keys}>");
            decoded.insert(path, format!("(args: codec.{arg_name}, onChange: (sub: {sub}, change: Change<codec.{value}, {slots}>) => void, onEnd?: (reason: SubscriptionEnd) => void) => {sub}"));
        } else {
            let result = Schema::read(&entry.result)?;
            let result_name = format!("Result{i}");
            js.push_str(&result.javascript(&result_name));
            dts.push_str(&result.declarations(&result_name));
            entries.push_str(&format!("{} = (args,options) => client.call(want[{i}],codec.{arg_name}.encode(args),codec.{result_name}.decode,options);\n", at("call")));
            calls.insert(
                path,
                format!("(args: codec.{arg_name}, options?: CallOptions) => Promise<Outcome<codec.{result_name}>>"),
            );
        }
    }
    entries.push_str("return {call,subscribe,subscribeDecoded,room};\n}\n");
    if !decoded.is_empty() || !rooms.is_empty() {
        entries.push_str(r#"export function queryCodec(value,names,keys,rows,keyPrefixBytes = 4) {
    const positions = new Map(names.map((name, i) => [name, i]));
    const slot = position => {
        if (names[position] === undefined) throw new codec.Malformed('unknown row slot');
        return names[position];
    };
    const decodeRow = (i, key, value) => ({slot:slot(i),key:keys[i].decode(key),
        value:value.tag === 'Some' ? {tag:'Some',value:rows[i].decode(value.value)} : value});
    return {
        value: value.decode, slot, keyPrefixBytes,
        key: (name, key) => keys[positions.get(name)].encode(key),
        encodeValue: value.encode,
        encodeRow(name, key, row) {
            const i = positions.get(name);
            if (row.slot !== name || row.value.tag !== 'Some') throw new codec.Malformed('invalid Draft row');
            const actual = keys[i].encode(row.key);
            if (actual.length !== key.length || actual.some((byte, j) => byte !== key[j])) {
                throw new codec.Malformed('Draft row key mismatch');
            }
            const raw = rows[i].encode(row.value.value);
            return {raw, decoded:decodeRow(i,key,{tag:'Some',value:raw})};
        },
        row(row) {
            if (row.key.length < keyPrefixBytes) throw new codec.Malformed('truncated collection key');
            return decodeRow(row.slot,row.key.subarray(keyPrefixBytes),row.value);
        },
    };
}
"#);
    }
    if has_events {
        js.push_str(include_str!("sdk_event.js"));
    }
    let (transport, event_import, event_kind) = if has_events {
        ("EventTransport", ", EventHandlers", " | 'event'")
    } else {
        ("Transport", "", "")
    };
    let entry_dts = format!(
        "import type * as codec from './codec.js';\nimport type {{CallOptions, Change, Option, Outcome, LiveRoom, RoomHandlers, SlotRow, Subscription, SubscriptionEnd, {transport}, Want{event_import}}} from './client.js';\nexport const identity: {{readonly digest: Uint8Array; readonly target: string; readonly n_place: bigint}};\nexport const want: Want[];\nexport const recovery: ReadonlyArray<'recovered' | 'unrecovered' | 'participating' | null>;\nexport const kind: ReadonlyArray<'compute' | 'transact' | 'query' | 'granted' | 'room'{event_kind}>;\nexport const tables: ReadonlyArray<{{name: string; id: number; owner: number; kind: number}}>;\nexport type DecodedRow<S, K, V> = {{slot: S; key: K; value: Option<V>}};\nexport function bind(client: {transport}): {{call: {}; subscribe: {}; subscribeDecoded: {}; room: {} }};\n",
        calls.render(),
        subscriptions.render(),
        decoded.render(),
        rooms.render()
    );
    let mut files = BTreeMap::from([
        ("package.json".into(), "{\"type\":\"module\"}\n".into()),
        ("codec.js".into(), js),
        ("codec.d.ts".into(), dts),
        ("entries.js".into(), entries),
        ("entries.d.ts".into(), entry_dts),
        (
            "client.ts".into(),
            include_str!("../../../sdk/client/client.ts").into(),
        ),
        (
            "client-api.ts".into(),
            include_str!("../../../sdk/client/client-api.ts").into(),
        ),
        (
            "subscriptions.ts".into(),
            include_str!("../../../sdk/client/subscriptions.ts").into(),
        ),
        (
            "delivery.ts".into(),
            include_str!("../../../sdk/client/delivery.ts").into(),
        ),
        (
            "image.ts".into(),
            include_str!("../../../sdk/client/image.ts").into(),
        ),
        (
            "event.ts".into(),
            include_str!("../../../sdk/client/event.ts").into(),
        ),
        (
            "lanes.ts".into(),
            include_str!("../../../sdk/client/lanes.ts").into(),
        ),
        (
            "browser.ts".into(),
            include_str!("../../../sdk/client/browser.ts").into(),
        ),
        (
            "memory.ts".into(),
            include_str!("../../../sdk/client/memory.ts").into(),
        ),
        (
            "node.ts".into(),
            include_str!("../../../sdk/client/node.ts").into(),
        ),
        (
            "persistence.ts".into(),
            include_str!("../../../sdk/client/persistence.ts").into(),
        ),
        (
            "room.ts".into(),
            include_str!("../../../sdk/client/room.ts").into(),
        ),
        (
            "state.ts".into(),
            include_str!("../../../sdk/client/state.ts").into(),
        ),
        (
            "wire.ts".into(),
            include_str!("../../../sdk/client/wire.ts").into(),
        ),
    ]);
    http::generate(describe, &mut files)?;
    let http_import = if describe.bindings.is_empty() {
        "const bindHttp = (_client: Client, _options: {url: string; fetch: typeof fetch}) => ({});"
    } else {
        "import {bindHttp} from './http.js';"
    };
    let place = format!("{http_import}\n{}", include_str!("sdk_place.ts"));
    files.insert("place.ts".into(), place);
    files.insert("manifest.json".into(), manifest::render(describe, &paths)?);
    Ok(files)
}
pub fn write(describe: &Describe, out: &Path) -> Result<(), Error> {
    let files = generate(describe)?;
    write_files(files, out)
}

pub fn write_with_frame(describe: &Describe, frame_schema: &[u8], out: &Path) -> Result<(), Error> {
    let mut files = generate(describe)?;
    let schema = Schema::read(frame_schema)?;
    files
        .get_mut("codec.js")
        .unwrap()
        .push_str(&schema.javascript("Frame"));
    files
        .get_mut("codec.d.ts")
        .unwrap()
        .push_str(&schema.declarations("Frame"));
    for name in ["Outcome", "Fault", "Refusal", "StreamId", "Part"] {
        let index = schema
            .definitions
            .iter()
            .position(|d| {
                d["name"]
                    .as_str()
                    .is_some_and(|path| path.rsplit(['.', '/']).next() == Some(name))
            })
            .ok_or_else(|| format!("Frame schema has no {name}"))?;
        if name == "Outcome"
            && let Some(http) = files.get_mut("http.js")
        {
            http.push_str(&format!(
                "const outcomeSchema = [[19,{index}],{}];\n",
                json!(schema.definitions)
            ));
        }
        files.get_mut("codec.js").unwrap().push_str(&format!(
            "export const {name} = makeCodec([19,{index}],{});\n",
            json!(schema.definitions)
        ));
        files.get_mut("codec.d.ts").unwrap().push_str(&format!(
            "export type {name} = FrameDef{index};\nexport const {name}: Codec<{name}>;\n"
        ));
    }
    files.insert("frame.js".into(),"export {Frame,Outcome,Fault,Refusal,StreamId,Part} from './codec.js';\nexport const subprotocol = 'hirsel.5';\nexport const Raised = Object.freeze({Overflow:1,Bounds:2,Division:3,Unwrap:4,Fail:5,Cancelled:6,Capacity:7,OutOfTime:8,Stack:10});\nexport const BadKind = Object.freeze({Truncated:0,Invalid:1,Utf8:2,Duplicate:3,Trailing:4,Schema:5,Value:6});\n".into());
    files.insert("frame.d.ts".into(),"export {Frame,Outcome,Fault,Refusal,StreamId,Part} from './codec.js';\nexport const subprotocol: 'hirsel.5';\nexport const Raised: Readonly<{Overflow:1; Bounds:2; Division:3; Unwrap:4; Fail:5; Cancelled:6; Capacity:7; OutOfTime:8; Stack:10}>;\nexport const BadKind: Readonly<{Truncated:0; Invalid:1; Utf8:2; Duplicate:3; Trailing:4; Schema:5; Value:6}>;\n".into());
    write_files(files, out)
}

fn write_files(files: BTreeMap<String, String>, out: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(out)?;
    for (name, content) in files {
        std::fs::write(out.join(name), content)?;
    }
    Ok(())
}

#[cfg(test)]
hirsel_guard::install!();

#[cfg(test)]
mod tests;
