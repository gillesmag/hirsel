//! Per-connection call-ring observer plugged into `dev_session::Session`.
//! Captures wire `Call` (stored/local) and `Subscribe` invocations, decodes
//! arguments and outcomes with the Place's `Describe` schemas, and records them
//! into the dev session's bounded `CallRing`.
use super::super::calls::{CallRecord, SharedCallRing};
use crate::call::decode;
use hirsel_core_ids::hex;
use hirsel_sdk::{Describe, EntryKind, Schema, entry_path};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

struct SlotMeta {
    entry_path: String,
    entry_kind: String,
    args_schema: Option<Schema>,
    result_schema: Option<Schema>,
}

struct PendingCall {
    slot: u32,
    args_hex: String,
    trace_hex: Option<String>,
    started: Instant,
    pre_version: Option<u64>,
}

#[derive(Default)]
pub(super) struct CallTracker {
    ring: Option<SharedCallRing>,
    caller: (u8, String),
    slots: BTreeMap<u32, SlotMeta>,
    last_version: Option<u64>,
    pending_stored: BTreeMap<(u64, u64, u64), PendingCall>,
    pending_local: BTreeMap<u64, PendingCall>,
    pending_subs: BTreeMap<u32, PendingCall>,
}

fn entry_kind_label(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Query => "Query",
        EntryKind::Transact => "Transact",
        EntryKind::Granted => "Granted",
        EntryKind::Compute => "Compute",
        EntryKind::Room => "Room",
        EntryKind::Event => "Event",
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn decode_hex_with_schema(schema: Option<&Schema>, raw_hex: &str) -> Option<Value> {
    let schema = schema?;
    let bytes = hex::decode(raw_hex)?;
    decode(schema, &bytes).ok()
}

fn trace_hex_from_option(val: &Value) -> Option<String> {
    if val["tag"].as_str() != Some("Some") {
        return None;
    }
    let obj = val["value"].as_object()?;
    let mut bytes = Vec::with_capacity(25);
    for i in 0..25 {
        let key = format!("item{i}");
        let b = obj.get(&key)?.as_u64()? as u8;
        bytes.push(b);
    }
    Some(hex::encode(&bytes))
}

impl CallTracker {
    pub(super) fn new(ring: Option<SharedCallRing>) -> Self {
        Self {
            ring,
            ..Self::default()
        }
    }

    pub(super) fn on_hello(&mut self, frame: &Value, describe: Option<&Describe>) {
        if self.ring.is_none() {
            return;
        }
        self.slots.clear();
        let Some(wants) = frame["values"][0].as_array() else {
            return;
        };
        for (idx, want) in wants.iter().enumerate() {
            let Some(id_bytes) = want["identity"].as_str().and_then(hex::decode) else {
                continue;
            };
            let matched = describe.and_then(|desc| {
                desc.exported
                    .iter()
                    .find(|entry| entry.identity == id_bytes)
            });
            let meta = if let Some(entry) = matched {
                let path = entry_path(&entry.identity)
                    .map(|p| p.to_owned())
                    .unwrap_or_else(|_| format!("slot:{idx}"));
                let args_schema = (!entry.args.is_empty())
                    .then(|| Schema::read(&entry.args).ok())
                    .flatten();
                let res_bytes = if entry.kind == EntryKind::Query && !entry.value.is_empty() {
                    &entry.value
                } else {
                    &entry.result
                };
                let result_schema = (!res_bytes.is_empty())
                    .then(|| Schema::read(res_bytes).ok())
                    .flatten();
                SlotMeta {
                    entry_path: path,
                    entry_kind: entry_kind_label(entry.kind).to_owned(),
                    args_schema,
                    result_schema,
                }
            } else {
                let path = entry_path(&id_bytes)
                    .map(|p| p.to_owned())
                    .unwrap_or_else(|_| format!("slot:{idx}"));
                SlotMeta {
                    entry_path: path,
                    entry_kind: "Unknown".into(),
                    args_schema: None,
                    result_schema: None,
                }
            };
            self.slots.insert(idx as u32, meta);
        }
    }

    pub(super) fn on_welcome(&mut self, frame: &Value) {
        if self.ring.is_none() {
            return;
        }
        let caller = &frame["values"][0];
        let issuer = caller["issuer"].as_u64().unwrap_or(0) as u8;
        let subject = caller["subject"].as_str().unwrap_or("").to_owned();
        self.caller = (issuer, subject);
    }

    pub(super) fn on_stored_call(&mut self, key: (u64, u64, u64), item: &Value) {
        if self.ring.is_none() {
            return;
        }
        let Some(slot) = item["slot"].as_u64().and_then(|v| u32::try_from(v).ok()) else {
            return;
        };
        let args_hex = item["arg"].as_str().unwrap_or("").to_owned();
        let trace_hex = trace_hex_from_option(&item["trace"]);
        self.pending_stored.insert(
            key,
            PendingCall {
                slot,
                args_hex,
                trace_hex,
                started: Instant::now(),
                pre_version: self.last_version,
            },
        );
    }

    pub(super) fn on_local_call(&mut self, id: u64, item: &Value) {
        if self.ring.is_none() {
            return;
        }
        let Some(slot) = item["slot"].as_u64().and_then(|v| u32::try_from(v).ok()) else {
            return;
        };
        let args_hex = item["arg"].as_str().unwrap_or("").to_owned();
        let trace_hex = trace_hex_from_option(&item["trace"]);
        self.pending_local.insert(
            id,
            PendingCall {
                slot,
                args_hex,
                trace_hex,
                started: Instant::now(),
                pre_version: self.last_version,
            },
        );
    }

    pub(super) fn on_subscribe(&mut self, sub: u32, frame: &Value) {
        if self.ring.is_none() {
            return;
        }
        let values = &frame["values"];
        let Some(slot) = values[1].as_u64().and_then(|v| u32::try_from(v).ok()) else {
            return;
        };
        let args_hex = values[2].as_str().unwrap_or("").to_owned();
        let trace_hex = trace_hex_from_option(&values[5]);
        self.pending_subs.insert(
            sub,
            PendingCall {
                slot,
                args_hex,
                trace_hex,
                started: Instant::now(),
                pre_version: self.last_version,
            },
        );
    }

    pub(super) fn on_batch_or_reset(
        &mut self,
        frame: &Value,
        stored_key: fn(&Value) -> Option<(u64, u64, u64)>,
    ) {
        let Some(ring) = self.ring.as_ref().cloned() else {
            return;
        };
        let values = &frame["values"];
        let version = values[0].as_u64();
        let is_batch = frame["tag"] == "Batch";
        if is_batch {
            for group in values[3].as_array().into_iter().flatten() {
                if group["tag"] == "Complete"
                    && let Some(sub) = group["values"][0]
                        .as_u64()
                        .and_then(|v| u32::try_from(v).ok())
                    && let Some(pending) = self.pending_subs.remove(&sub)
                {
                    let val_hex = group["values"][1].as_str().map(str::to_owned);
                    self.emit_record(&ring, pending, version, "Returned".into(), val_hex, None);
                }
            }
        }
        let done_idx = if is_batch { 4 } else { 3 };
        for done in values[done_idx].as_array().into_iter().flatten() {
            if let Some(key) = stored_key(done)
                && let Some(pending) = self.pending_stored.remove(&key)
            {
                let (tag, hex_val, json_fallback) = outcome_parts(&done["outcome"]);
                self.emit_record(&ring, pending, version, tag, hex_val, json_fallback);
            }
        }
        for done in values[done_idx + 1].as_array().into_iter().flatten() {
            if let Some(id) = done["id"].as_u64()
                && let Some(pending) = self.pending_local.remove(&id)
            {
                let (tag, hex_val, json_fallback) = outcome_parts(&done["outcome"]);
                self.emit_record(&ring, pending, version, tag, hex_val, json_fallback);
            }
        }
        if let Some(v) = version {
            self.last_version = Some(v);
        }
    }

    pub(super) fn on_ended(&mut self, sub: u32, outcome: &Value) {
        let Some(ring) = self.ring.as_ref().cloned() else {
            return;
        };
        if let Some(pending) = self.pending_subs.remove(&sub) {
            let (tag, hex_val, json_fallback) = outcome_parts(outcome);
            self.emit_record(
                &ring,
                pending,
                self.last_version,
                tag,
                hex_val,
                json_fallback,
            );
        }
    }

    fn emit_record(
        &self,
        ring: &SharedCallRing,
        pending: PendingCall,
        post_version: Option<u64>,
        outcome_tag: String,
        outcome_hex: Option<String>,
        outcome_fallback: Option<Value>,
    ) {
        let (entry_path, entry_kind, args_json, outcome_json) = match self.slots.get(&pending.slot)
        {
            Some(meta) => {
                let args_json =
                    decode_hex_with_schema(meta.args_schema.as_ref(), &pending.args_hex);
                let out_json = outcome_hex
                    .as_deref()
                    .and_then(|h| decode_hex_with_schema(meta.result_schema.as_ref(), h))
                    .or(outcome_fallback);
                (
                    meta.entry_path.clone(),
                    meta.entry_kind.clone(),
                    args_json,
                    out_json,
                )
            }
            None => (
                format!("slot:{}", pending.slot),
                "Unknown".into(),
                None,
                outcome_fallback,
            ),
        };

        let is_transact = entry_kind == "Transact";
        let pre_call_version = pending.pre_version.or_else(|| {
            if is_transact && outcome_tag == "Returned" {
                post_version.and_then(|v| v.checked_sub(1))
            } else {
                post_version
            }
        });
        let record = CallRecord {
            seq: 0,
            entry_path,
            entry_kind,
            args_hex: pending.args_hex,
            args_json,
            pre_call_version,
            post_call_version: post_version,
            caller_issuer: self.caller.0,
            caller_subject_hex: self.caller.1.clone(),
            outcome_tag,
            outcome_hex,
            outcome_json,
            duration_ns: pending.started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            recorded_at_ms: now_unix_ms(),
            trace_hex: pending.trace_hex,
        };
        ring.lock().unwrap().record(record);
    }
}

fn outcome_parts(outcome: &Value) -> (String, Option<String>, Option<Value>) {
    let tag = outcome["tag"].as_str().unwrap_or("Unknown").to_owned();
    if tag == "Returned" {
        let raw_hex = outcome["value"].as_str().map(str::to_owned);
        (tag, raw_hex, None)
    } else if !outcome["value"].is_null() {
        (tag, None, Some(outcome["value"].clone()))
    } else {
        (tag, None, None)
    }
}
