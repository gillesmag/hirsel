//! `DeskHost`: the read-only (and optional CoW `--what-if` overlay) Store host
//! for `hirsel eval --dev` / `--store`.
//!
//! `desk@1` exposes `desk.exchange(db, request: Bytes) -> Bytes` for reads and
//! `desk.write_frame(db, frame: Bytes)` for speculative CoW overlay writes.
//! Without `--what-if`, `write_frame` stops the run with uncatchable
//! `PureStop::WorldOperation` (Law L-D7). With `--what-if`, writes mutate ONLY
//! the in-memory overlay; zero bytes are ever written to the live Store.
//! Row and byte limits stop the run via uncatchable `PureStop::Capacity` (Law E-L2).
use super::desk_frame::{
    Collection, DeskReply, DeskRequest, DeskWriteOp, KeyBound, PageLimits, Row,
};
use super::render::render_json;
use super::wire::OverlayDiffEntry;
use crate::launcher::session::DeskTarget;
use hirsel_client::codec::{decode, encode};
use hirsel_core_eval::PureStop;
use hirsel_core_eval::eval_host::{EvalHost, EvalHostCall, EvalHostResult};
use hirsel_core_ids::{DefPath, hex};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;

pub(crate) use super::desk_package::{desk_package, schema_module_source};

pub(crate) const DESK_EXCHANGE_DEF: &str = "desk@1/desk/exchange";
pub(crate) const DESK_WRITE_DEF: &str = "desk@1/desk/write_frame";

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

/// Accounting, transport, and optional CoW what-if overlay state when a Store
/// is bound to `hirsel eval`.
pub(crate) struct DeskState<'a> {
    transport: &'a mut dyn DeskTransport,
    target: DeskTarget,
    pin: u64,
    row_limit: u64,
    read_limit: u64,
    record_trace: bool,
    what_if: bool,
    overlay: BTreeMap<(String, Vec<u8>), Option<Vec<u8>>>,
    base_values: BTreeMap<(String, Vec<u8>), Option<Vec<u8>>>,
    pub(crate) rows_read: u64,
    pub(crate) bytes_read: u64,
    pub(crate) exchanges: u64,
    pub(crate) serial_gets: u64,
    pub(crate) capped: Option<&'static str>,
    pub(crate) trace: Vec<String>,
}

fn key_ge_lo(key: &[u8], lo: &KeyBound) -> bool {
    match lo {
        KeyBound::Unbounded => true,
        KeyBound::Included(b) => key >= b.as_slice(),
        KeyBound::Excluded(b) => key > b.as_slice(),
    }
}

fn key_lt_hi(key: &[u8], hi: &KeyBound) -> bool {
    match hi {
        KeyBound::Unbounded => true,
        KeyBound::Included(b) => key <= b.as_slice(),
        KeyBound::Excluded(b) => key < b.as_slice(),
    }
}

fn in_bounds(key: &[u8], lo: &KeyBound, hi: &KeyBound) -> bool {
    key_ge_lo(key, lo) && key_lt_hi(key, hi)
}

impl<'a> DeskState<'a> {
    pub(crate) fn new(
        transport: &'a mut dyn DeskTransport,
        target: DeskTarget,
        row_limit: u64,
        read_limit: u64,
        record_trace: bool,
        what_if: bool,
    ) -> Self {
        Self {
            transport,
            target,
            pin: 0,
            row_limit,
            read_limit,
            record_trace,
            what_if,
            overlay: BTreeMap::new(),
            base_values: BTreeMap::new(),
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

    /// Deterministic `+`/`~`/`-` row diff across every table modified in the CoW
    /// overlay, omitting no-ops (`before == after`).
    pub(crate) fn overlay_diff(&self) -> Vec<OverlayDiffEntry> {
        let mut out = Vec::new();
        for ((collection, key), after) in &self.overlay {
            let before = self
                .base_values
                .get(&(collection.clone(), key.clone()))
                .and_then(|v| v.as_deref());
            let after_slice = after.as_deref();
            if before == after_slice {
                continue;
            }
            let kind = match (before, after_slice) {
                (None, Some(_)) => "added",
                (Some(_), Some(_)) => "changed",
                (Some(_), None) => "removed",
                (None, None) => continue,
            };
            out.push(OverlayDiffEntry {
                collection: collection.clone(),
                kind: kind.to_owned(),
                key_hex: hex::encode(key),
                before_hex: before.map(hex::encode),
                after_hex: after_slice.map(hex::encode),
            });
        }
        out
    }

    fn has_overlay_for(&self, source: &str) -> bool {
        self.overlay
            .range((source.to_owned(), Vec::new())..)
            .next()
            .is_some_and(|((s, _), _)| s == source)
    }

    fn transport_exchange(&mut self, request: &DeskRequest) -> Result<DeskReply, PureStop> {
        let req_bytes = encode(request).map_err(|_| PureStop::WorldOperation)?;
        let (answered, reply_bytes) = self
            .transport
            .exchange(self.pin, self.target, &req_bytes)
            .map_err(|_| PureStop::WorldOperation)?;
        if answered != 0 {
            self.pin = answered;
        }
        self.exchanges = self.exchanges.saturating_add(1);
        decode::<DeskReply>(&reply_bytes).map_err(|_| PureStop::WorldOperation)
    }

    fn charge_delivered(
        &mut self,
        delivered_rows: u64,
        delivered_bytes: u64,
        trace_head: &str,
    ) -> Result<(), PureStop> {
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
        Ok(())
    }

    fn snapshot_base(&mut self, source: &str, key: &[u8]) -> Result<(), PureStop> {
        let map_key = (source.to_owned(), key.to_vec());
        if self.base_values.contains_key(&map_key) {
            return Ok(());
        }
        let reply = self.transport_exchange(&DeskRequest::Get {
            source: source.to_owned(),
            keys: vec![key.to_vec()],
        })?;
        let base = match reply {
            DeskReply::Got(mut vals) => vals.pop().flatten(),
            // A freshly created or unknown backing collection has no base row.
            DeskReply::Refused(_) => None,
            _ => return Err(PureStop::WorldOperation),
        };
        self.base_values.insert(map_key, base);
        Ok(())
    }

    /// Apply one speculative CoW write to the in-memory overlay.
    /// Refuses with uncatchable `PureStop::WorldOperation` unless `--what-if` is active.
    fn apply_write_frame(&mut self, frame_bytes: &[u8]) -> Result<u64, PureStop> {
        if !self.what_if {
            return Err(PureStop::WorldOperation);
        }
        let op = decode::<DeskWriteOp>(frame_bytes).map_err(|_| PureStop::WorldOperation)?;
        match op {
            DeskWriteOp::Put { source, key, value } => {
                self.snapshot_base(&source, &key)?;
                let cost = 1u64.saturating_add((key.len() + value.len()) as u64);
                if self.record_trace {
                    self.trace.push(format!(
                        "put {source} key_bytes={} val_bytes={}",
                        key.len(),
                        value.len()
                    ));
                }
                self.overlay.insert((source, key), Some(value));
                Ok(cost)
            }
            DeskWriteOp::Delete { source, key } => {
                self.snapshot_base(&source, &key)?;
                let cost = 1u64.saturating_add(key.len() as u64);
                if self.record_trace {
                    self.trace
                        .push(format!("delete {source} key_bytes={}", key.len()));
                }
                self.overlay.insert((source, key), None);
                Ok(cost)
            }
        }
    }

    fn exchange_get_overlay(
        &mut self,
        source: &str,
        keys: &[Vec<u8>],
        trace_head: &str,
    ) -> Result<(Vec<u8>, u64), PureStop> {
        let mut results: Vec<Option<Vec<u8>>> = vec![None; keys.len()];
        let mut missing_indices: Vec<usize> = Vec::new();
        let mut missing_keys: Vec<Vec<u8>> = Vec::new();
        for (i, key) in keys.iter().enumerate() {
            if let Some(val) = self.overlay.get(&(source.to_owned(), key.clone())) {
                results[i] = val.clone();
            } else {
                missing_indices.push(i);
                missing_keys.push(key.clone());
            }
        }
        if !missing_keys.is_empty() {
            let reply = self.transport_exchange(&DeskRequest::Get {
                source: source.to_owned(),
                keys: missing_keys,
            })?;
            match reply {
                DeskReply::Got(vals) => {
                    for (idx, val) in missing_indices.into_iter().zip(vals) {
                        results[idx] = val;
                    }
                }
                refusal @ DeskReply::Refused(_) => {
                    let bytes = encode(&refusal).map_err(|_| PureStop::WorldOperation)?;
                    let step_cost = 1u64.saturating_add(bytes.len() as u64);
                    return Ok((bytes, step_cost));
                }
                _ => return Err(PureStop::WorldOperation),
            }
        }
        let mut delivered_rows = 0u64;
        let mut delivered_bytes = 0u64;
        for (i, val) in results.iter().enumerate() {
            if let Some(v) = val {
                delivered_rows = delivered_rows.saturating_add(1);
                delivered_bytes = delivered_bytes.saturating_add((keys[i].len() + v.len()) as u64);
            }
        }
        self.charge_delivered(delivered_rows, delivered_bytes, trace_head)?;
        let reply_bytes = encode(&DeskReply::Got(results)).map_err(|_| PureStop::WorldOperation)?;
        let step_cost = 1u64.saturating_add(delivered_bytes.max(reply_bytes.len() as u64));
        Ok((reply_bytes, step_cost))
    }

    fn exchange_page_overlay(
        &mut self,
        source: &str,
        lo: KeyBound,
        hi: KeyBound,
        limits: PageLimits,
        resume: Option<Vec<u8>>,
        trace_head: &str,
    ) -> Result<(Vec<u8>, u64), PureStop> {
        let max_rows = limits.rows.max(1);
        let max_bytes = limits.byte_limit.max(1);
        let eff_lo = match &resume {
            Some(r) => match &lo {
                KeyBound::Included(b) if b.as_slice() > r.as_slice() => lo.clone(),
                KeyBound::Excluded(b) if b.as_slice() >= r.as_slice() => lo.clone(),
                _ => KeyBound::Included(r.clone()),
            },
            None => lo.clone(),
        };

        let ov_entries: Vec<(Vec<u8>, Option<Vec<u8>>)> = self
            .overlay
            .range((source.to_owned(), Vec::new())..)
            .take_while(|((s, _), _)| s == source)
            .filter(|((_, k), _)| in_bounds(k, &eff_lo, &hi))
            .map(|((_, k), v)| (k.clone(), v.clone()))
            .collect();

        let mut ov_idx = 0usize;
        let mut backing_buf: Vec<Row> = Vec::new();
        let mut backing_idx = 0usize;
        let mut backing_resume = resume;
        let mut backing_done = false;

        let mut out_rows: Vec<Row> = Vec::new();
        let mut page_bytes: u64 = 0;
        let mut next_key: Option<Vec<u8>> = None;

        loop {
            if backing_idx >= backing_buf.len() && !backing_done {
                let batch_rows = max_rows.saturating_add(1).min(1024);
                let reply = self.transport_exchange(&DeskRequest::Page {
                    source: source.to_owned(),
                    lo: lo.clone(),
                    hi: hi.clone(),
                    limits: PageLimits {
                        rows: batch_rows,
                        byte_limit: max_bytes.max(1024 * 1024),
                    },
                    resume: backing_resume.take(),
                })?;
                match reply {
                    DeskReply::Paged { rows, next } => {
                        backing_buf = rows;
                        backing_idx = 0;
                        backing_resume = next;
                        if backing_resume.is_none() {
                            backing_done = true;
                        }
                        if backing_buf.is_empty() && backing_done {
                            // No more backing rows.
                        }
                    }
                    refusal @ DeskReply::Refused(_) => {
                        let bytes = encode(&refusal).map_err(|_| PureStop::WorldOperation)?;
                        let step_cost = 1u64.saturating_add(bytes.len() as u64);
                        return Ok((bytes, step_cost));
                    }
                    _ => return Err(PureStop::WorldOperation),
                }
            }

            let next_live: Option<Row> =
                match (backing_buf.get(backing_idx), ov_entries.get(ov_idx)) {
                    (None, None) => None,
                    (Some(b), None) => {
                        backing_idx += 1;
                        Some(b.clone())
                    }
                    (None, Some((ok, ov))) => {
                        ov_idx += 1;
                        ov.as_ref().map(|v| Row {
                            key: ok.clone(),
                            value: v.clone(),
                        })
                    }
                    (Some(b), Some((ok, ov))) => match b.key.cmp(ok) {
                        Ordering::Less => {
                            backing_idx += 1;
                            Some(b.clone())
                        }
                        Ordering::Greater => {
                            ov_idx += 1;
                            ov.as_ref().map(|v| Row {
                                key: ok.clone(),
                                value: v.clone(),
                            })
                        }
                        Ordering::Equal => {
                            backing_idx += 1;
                            ov_idx += 1;
                            ov.as_ref().map(|v| Row {
                                key: ok.clone(),
                                value: v.clone(),
                            })
                        }
                    },
                };

            let Some(row) = next_live else {
                if backing_idx >= backing_buf.len() && backing_done && ov_idx >= ov_entries.len() {
                    break;
                }
                continue;
            };

            let row_bytes = (row.key.len() + row.value.len()) as u64;
            let hits_rows = out_rows.len() as u64 >= max_rows;
            let hits_bytes =
                !out_rows.is_empty() && page_bytes.saturating_add(row_bytes) > max_bytes;
            if hits_rows || hits_bytes {
                next_key = Some(row.key);
                break;
            }
            page_bytes = page_bytes.saturating_add(row_bytes);
            out_rows.push(row);
        }

        let delivered_rows = out_rows.len() as u64;
        self.charge_delivered(delivered_rows, page_bytes, trace_head)?;
        let reply_bytes = encode(&DeskReply::Paged {
            rows: out_rows,
            next: next_key,
        })
        .map_err(|_| PureStop::WorldOperation)?;
        let step_cost = 1u64.saturating_add(page_bytes.max(reply_bytes.len() as u64));
        Ok((reply_bytes, step_cost))
    }

    fn exchange_count_overlay(
        &mut self,
        source: &str,
        lo: KeyBound,
        hi: KeyBound,
        trace_head: &str,
    ) -> Result<(Vec<u8>, u64), PureStop> {
        let reply = self.transport_exchange(&DeskRequest::Count {
            source: source.to_owned(),
            lo: lo.clone(),
            hi: hi.clone(),
        })?;
        let mut count = match reply {
            DeskReply::Counted(n) => n,
            refusal @ DeskReply::Refused(_) => {
                let bytes = encode(&refusal).map_err(|_| PureStop::WorldOperation)?;
                let step_cost = 1u64.saturating_add(bytes.len() as u64);
                return Ok((bytes, step_cost));
            }
            _ => return Err(PureStop::WorldOperation),
        };
        for ((s, k), after) in self
            .overlay
            .range((source.to_owned(), Vec::new())..)
            .take_while(|((s, _), _)| s == source)
        {
            if !in_bounds(k, &lo, &hi) {
                continue;
            }
            let before = self
                .base_values
                .get(&(s.clone(), k.clone()))
                .and_then(Option::as_ref);
            match (before.is_some(), after.is_some()) {
                (false, true) => count = count.saturating_add(1),
                (true, false) => count = count.saturating_sub(1),
                _ => {}
            }
        }
        self.charge_delivered(0, 0, trace_head)?;
        let reply_bytes =
            encode(&DeskReply::Counted(count)).map_err(|_| PureStop::WorldOperation)?;
        let step_cost = 1u64.saturating_add(reply_bytes.len() as u64);
        Ok((reply_bytes, step_cost))
    }

    fn exchange_stats_overlay(&mut self, trace_head: &str) -> Result<(Vec<u8>, u64), PureStop> {
        let reply = self.transport_exchange(&DeskRequest::Stats)?;
        let (identity, mut cols, lines) = match reply {
            DeskReply::Sized(id, cols, lines) => (id, cols, lines),
            refusal @ DeskReply::Refused(_) => {
                let bytes = encode(&refusal).map_err(|_| PureStop::WorldOperation)?;
                let step_cost = 1u64.saturating_add(bytes.len() as u64);
                return Ok((bytes, step_cost));
            }
            _ => return Err(PureStop::WorldOperation),
        };
        for col in &mut cols {
            for ((s, k), after) in self
                .overlay
                .range((col.name.clone(), Vec::new())..)
                .take_while(|((s, _), _)| s == &col.name)
            {
                let before = self
                    .base_values
                    .get(&(s.clone(), k.clone()))
                    .and_then(Option::as_ref);
                let before_bytes = before.map_or(0u64, |v| (k.len() + v.len()) as u64);
                let after_bytes = after.as_ref().map_or(0u64, |v| (k.len() + v.len()) as u64);
                match (before.is_some(), after.is_some()) {
                    (false, true) => col.rows = col.rows.saturating_add(1),
                    (true, false) => col.rows = col.rows.saturating_sub(1),
                    _ => {}
                }
                if after_bytes >= before_bytes {
                    col.charge = col.charge.saturating_add(after_bytes - before_bytes);
                } else {
                    col.charge = col.charge.saturating_sub(before_bytes - after_bytes);
                }
            }
        }
        self.charge_delivered(0, 0, trace_head)?;
        let reply_bytes = encode(&DeskReply::Sized(identity, cols, lines))
            .map_err(|_| PureStop::WorldOperation)?;
        let step_cost = 1u64.saturating_add(reply_bytes.len() as u64);
        Ok((reply_bytes, step_cost))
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

        if self.what_if && !self.overlay.is_empty() {
            match request {
                DeskRequest::Get {
                    ref source,
                    ref keys,
                } if self.has_overlay_for(source) => {
                    return self.exchange_get_overlay(source, keys, &trace_head);
                }
                DeskRequest::Page {
                    source,
                    lo,
                    hi,
                    limits,
                    resume,
                } if self.has_overlay_for(&source) => {
                    return self.exchange_page_overlay(
                        &source,
                        lo,
                        hi,
                        limits,
                        resume,
                        &trace_head,
                    );
                }
                DeskRequest::Count { source, lo, hi } if self.has_overlay_for(&source) => {
                    return self.exchange_count_overlay(&source, lo, hi, &trace_head);
                }
                DeskRequest::Stats => {
                    return self.exchange_stats_overlay(&trace_head);
                }
                _ => {}
            }
        }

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
        self.charge_delivered(delivered_rows, delivered_bytes, &trace_head)?;
        let step_cost = 1u64.saturating_add(delivered_bytes.max(reply_bytes.len() as u64));
        Ok((reply_bytes, step_cost))
    }
}

/// Host bridging `__eval_sink` (value capture) and optional `desk@1/desk/exchange`
/// + `desk@1/desk/write_frame`.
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
        if self.desk.is_none() {
            return false;
        }
        let name = def.to_string();
        name == DESK_EXCHANGE_DEF || name == DESK_WRITE_DEF
    }

    fn call(&mut self, call: &EvalHostCall<'_>) -> Result<(EvalHostResult, u64), PureStop> {
        if *call.def == self.sink_def {
            let (show, base, mem) = call.show_arg(0);
            let text = show.render(base, &mem);
            let json = render_json(&show, base, &mem);
            self.captured = Some((text, json));
            return Ok((EvalHostResult::Unit, 0));
        }
        let def_name = call.def.to_string();
        if def_name == DESK_EXCHANGE_DEF {
            let Some(desk) = self.desk.as_mut() else {
                return Err(PureStop::WorldOperation);
            };
            let req_index = call.params.len().saturating_sub(1);
            let req_bytes = call.read_bytes(req_index).ok_or(PureStop::WorldOperation)?;
            let (reply_bytes, steps) = desk.exchange_frame(&req_bytes)?;
            return Ok((EvalHostResult::Bytes(reply_bytes), steps));
        }
        if def_name == DESK_WRITE_DEF {
            let Some(desk) = self.desk.as_mut() else {
                return Err(PureStop::WorldOperation);
            };
            let frame_index = call.params.len().saturating_sub(1);
            let frame_bytes = call
                .read_bytes(frame_index)
                .ok_or(PureStop::WorldOperation)?;
            let steps = desk.apply_write_frame(&frame_bytes)?;
            return Ok((EvalHostResult::Unit, steps));
        }
        Err(PureStop::Foreign)
    }
}
