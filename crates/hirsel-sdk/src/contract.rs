//! Codec vocabulary shared by ports and the independent client transcript driver.
use super::{Error, Schema};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Runner's scalar diagnostic codes (RUNNER-SPEC §1.1). The Frame encodes these
/// as open u32 values, so they have no nominal variant in its reflected schema.
pub const RAISED: &[(&str, u32)] = &[
    ("Overflow", 1),
    ("Bounds", 2),
    ("Division", 3),
    ("Unwrap", 4),
    ("Fail", 5),
    ("Cancelled", 6),
    ("Capacity", 7),
    ("OutOfTime", 8),
    ("Stack", 10),
];
pub const BAD_KIND: &[(&str, u32)] = &[
    ("Truncated", 0),
    ("Invalid", 1),
    ("Utf8", 2),
    ("Duplicate", 3),
    ("Trailing", 4),
    ("Schema", 5),
    ("Value", 6),
];

/// CLIENT-SPEC section 7. `core/tools/client_corpus.py --check` recomputes this from the
/// spec, the frame schema, the step schema and the executed corpus manifest.
pub const CLIENT_CONTRACT_DIGEST: Option<[u8; 32]> = Some([
    0xce, 0xeb, 0x37, 0x3b, 0x15, 0x8b, 0x01, 0x6a, 0xd8, 0x59, 0xab, 0xd9, 0x3f, 0x5e, 0x17, 0x3b,
    0x34, 0x50, 0xef, 0xb2, 0xbc, 0xcd, 0x7a, 0xad, 0x5f, 0x46, 0x50, 0x7c, 0xd3, 0xb2, 0x7b, 0x64,
]);

pub struct ClientSchema {
    pub frame: Schema,
    pub step: Schema,
}

pub(super) fn short_name(definition: &Value) -> &str {
    match definition["name"].as_str().unwrap() {
        "store.store.Position" => "StorePosition",
        name => nominal_name(name),
    }
}

pub(super) fn nominal_name(name: &str) -> &str {
    name.rsplit(['.', '/']).next().unwrap()
}

pub(super) const SUBPROTOCOL: &str = "hirsel.11";
/// CLIENT-SPEC section 7, Row keys.
pub(super) const ROW_KEY_TABLE_ID: u8 = 5;

pub(super) fn nominal(definitions: &[Value], name: &str) -> Result<usize, Error> {
    let mut matches = definitions
        .iter()
        .enumerate()
        .filter(|(_, d)| short_name(d) == name);
    let index = matches
        .next()
        .ok_or_else(|| format!("Frame schema has no {name}"))?
        .0;
    if matches.next().is_some() {
        return Err(format!("Frame schema has ambiguous {name}").into());
    }
    Ok(index)
}

fn define(defs: &mut Vec<Value>, name: &str, kind: u8, body: Value) -> Value {
    let index = defs.len();
    defs.push(json!({"name":name, "arguments":[], "kind":kind, "body":body}));
    json!([19, index])
}

macro_rules! record {
    ($defs:ident, $name:literal, $($field:literal : $ty:expr),+ $(,)?) => {
        define(&mut $defs, $name, 0, json!([$( {"name":$field,"removed":false,"type":$ty} ),+]))
    }
}
macro_rules! sum {
    ($defs:ident, $name:literal, $($variant:literal [$($field:expr),*]),+ $(,)?) => {
        define(&mut $defs, $name, 1, json!([$( {"name":$variant,"removed":false,"fields":[$($field),*]} ),+]))
    }
}

impl ClientSchema {
    /// Extend the reflected Frame definition table, keeping all its nominal
    /// references intact. Both products use std.codec's schema AST.
    pub fn from_frame(bytes: &[u8]) -> Result<Self, Error> {
        let frame = Schema::read(bytes)?;
        let reference =
            |name| -> Result<Value, Error> { Ok(json!([19, nominal(frame.definitions(), name)?])) };
        let frame_ty = reference("Frame")?;
        if frame.is_key() || frame.root() != &frame_ty {
            return Err("Malformed: expected Runner Frame value root".into());
        }
        let (caller, want, outcome, group, part, stream) = (
            reference("Caller")?,
            reference("Want")?,
            reference("Outcome")?,
            reference("Group")?,
            reference("Part")?,
            reference("StreamId")?,
        );
        let mut defs = frame.definitions.clone();
        let u32_ty = json!([5]);
        let u64_ty = json!([6]);
        let bytes = json!([14, [3]]);
        let list = |ty: &Value| json!([14, ty]);
        let option = |ty: &Value| json!([16, ty]);
        let capability = sum!(defs, "Capability", "SessionMemory"[], "CrashDurable"[], "Live"[]);
        let budget = record!(defs, "Budget", "bytes":u64_ty, "work":u64_ty);
        let config =
            record!(defs, "Open", "required":list(&capability), "hard":budget, "reserve":budget);
        let scope = record!(defs, "Scope", "place":bytes, "history":bytes, "principal":caller);
        let position = record!(defs, "Position", "stream":stream, "p":u64_ty);
        // Runner(outcome, deliveryVersion): only a delivered outcome has a version.
        let verdict = sum!(defs, "FateOutcome", "Runner"[outcome, u64_ty], "LocallyUnknown"[],
            "LocalRefusal"[json!([13])]);
        // A persisted or sent intent holds a position on its queue's stream. A retained one
        // keeps the outcome that ended it.
        let lifecycle = sum!(defs, "IntentPhase", "Queued"[], "Preparing"[], "Persisted"[u64_ty], "Sent"[u64_ty],
            "Retained"[verdict]);
        // `queue` is the 128-bit token of the intent's queue, empty for a call that is not stored.
        let pending = record!(defs, "PendingIntent", "intent":bytes, "queue":bytes, "order":u64_ty, "entry":want,
            "arguments":bytes, "phase":lifecycle);
        let fate = record!(defs, "Fate", "intent":bytes, "outcome":verdict);
        let recovery =
            record!(defs, "RecoveryIdentity", "scope":scope, "intent":bytes, "position":position);
        let capacity =
            record!(defs, "CapacityEnd", "required":budget, "hard":budget, "owed":list(&recovery));
        let reason = sum!(defs, "EndReason", "Subscription"[u32_ty, outcome], "Closed"[], "Capacity"[capacity],
            "CapabilityUnavailable"[capability], "Malformed"[], "Fenced"[], "StorageUnavailable"[]);
        let batch = record!(defs, "PublishedBatch", "version":option(&u64_ty), "groups":list(&group),
            "fates":list(&fate));
        let gap = record!(defs, "PublishedGap", "after":option(&u64_ty), "handles":list(&u32_ty), "fates":list(&fate));
        let ended = record!(defs, "PublishedEnd", "reason":reason, "fates":list(&fate));
        let publication = sum!(
            defs,
            "Publication",
            "Batch"[batch],
            "Gap"[gap],
            "Ended"[ended],
            "Room"[list(&part)],
            "Latest"[stream, option(&json!([18, [u64_ty, bytes]]))]
        );
        let page = record!(defs, "Page", "id":u64_ty, "unit":publication);
        let pull = sum!(defs, "PullResult", "Empty"[], "NeedBudget"[budget], "Page"[page]);
        let host = sum!(defs, "HostCommand", "Open"[config], "Call"[bytes,want,bytes,option(&u32_ty),bytes],
            "Subscribe"[u32_ty,want,bytes], "Unsubscribe"[u32_ty], "Set"[u32_ty,option(&bytes)],
            "Send"[u32_ty,option(&u32_ty),bytes], "Detach"[bytes], "Pull"[budget], "Release"[u64_ty], "Close"[], "Reconnect"[],
            "Acknowledge"[bytes], "Latest"[stream]);
        let stream_state = record!(defs, "StreamState", "stream":stream, "next":u64_ty, "retired":json!([1]), "pending":option(&pending));
        let snapshot =
            record!(defs, "RecoverySnapshot", "generation":u64_ty, "streams":list(&stream_state));
        let write = record!(defs, "StorageWrite", "lease":u64_ty, "streams":list(&stream_state));
        let storage = sum!(defs, "StoreRequest", "Acquire"[scope], "Persist"[write], "Settle"[write,list(&fate)], "Release"[u64_ty]);
        let request = sum!(defs, "DriverRequest", "Connect"[], "Send"[frame_ty], "Hangup"[], "Clock"[],
            "WaitUntil"[u64_ty], "Credential"[], "Storage"[storage]);
        let effect = record!(defs, "StepEffect", "operation":u64_ty, "request":request);
        let completion = sum!(defs, "Completion", "Done"[], "Time"[u64_ty], "Credential"[option(&bytes)],
            "Acquired"[u64_ty,snapshot], "Fenced"[], "Failed"[json!([13])]);
        let input = sum!(defs, "StepInput", "Host"[host], "Received"[u64_ty,frame_ty], "Lost"[u64_ty,u32_ty],
            "Completed"[u64_ty,completion], "LeaseLost"[u64_ty]);
        let output = record!(defs, "StepOutput", "effects":list(&effect), "pull":option(&pull), "refusal":option(&reason));
        let root = json!([18, [input, output]]);
        let mut names = BTreeSet::new();
        for definition in &defs {
            let name = short_name(definition);
            if !name.starts_with(|c: char| c.is_ascii_uppercase())
                || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                || !names.insert(name)
            {
                return Err(format!("Malformed: ambiguous or invalid protocol type {name}").into());
            }
        }
        Ok(Self {
            frame,
            step: Schema::value(root, defs),
        })
    }
}
