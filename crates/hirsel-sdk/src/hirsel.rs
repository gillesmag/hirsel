//! Typed native Hirsel Place client bindings from Describe.
//!
//! Emits a standalone Hirsel library package depending only on `std@1` and `runner@1`
//! (authority `[]`), never linking server table selectors, registry construction, or granted
//! entry bodies.
use crate::binding::{BindingEntry, BindingIr, EntryBinding, QueryBinding, SlotKeyIndex};
use crate::{Describe, Error, QuerySlot, Recovery, SlotKind};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::Path;

mod ordered_key;
mod schema;
use schema::{
    TypePool, hirsel_bytes_literal, hirsel_string_literal, sanitize_lower_ident,
    sanitize_upper_ident,
};

const RESERVED_FUNCS: &[&str] = &[
    "acknowledge",
    "close",
    "entry_keys",
    "last_close_code",
    "notify",
    "open_dial",
    "open_route",
    "pending",
    "place_digest",
    "place_target",
    "poll_finished",
    "poll_finished_visiting",
    "raw_client",
    "reopen",
    "resume_at",
    "wait_for",
    "wait_visiting",
    "wrap_client",
];

/// Generate the files of a native Hirsel Place binding package in memory.
pub fn generate(
    describe: &Describe,
    package_name: &str,
) -> Result<BTreeMap<String, String>, Error> {
    let ir = BindingIr::from_describe(describe)?;
    generate_ir(&ir, package_name)
}

/// Write a native Hirsel Place binding package atomically to `out`.
pub fn write(describe: &Describe, out: &Path) -> Result<(), Error> {
    let dir_name = out
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("SDK output must name a Place package directory")?;
    let package_name = validate_package_name(dir_name)?;
    let ir = BindingIr::from_describe(describe)?;
    let files = generate_ir(&ir, &package_name)?;
    crate::publish::place(out, &files, &[])
}

fn validate_package_name(raw: &str) -> Result<String, Error> {
    let name: String = raw
        .chars()
        .map(|c| {
            if c == '-' {
                '_'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    if name.is_empty()
        || !name.starts_with(|c: char| c.is_ascii_lowercase())
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        || matches!(name.as_str(), "core" | "std" | "store" | "runner")
    {
        return Err("expected a Hirsel Place package directory with a valid package name".into());
    }
    Ok(name)
}

struct PlannedEntry {
    fn_name: String,
    type_prefix: String,
    slot_stems: Vec<String>,
}

fn plan_names(entries: &[BindingEntry<'_>]) -> Vec<PlannedEntry> {
    let mut leaf_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut slot_counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in entries {
        *leaf_counts
            .entry(sanitize_lower_ident(entry.entry_name()))
            .or_default() += 1;
        for slot in entry.slots() {
            *slot_counts
                .entry(sanitize_lower_ident(&slot.name))
                .or_default() += 1;
        }
    }

    let mut used_fns: BTreeSet<String> = RESERVED_FUNCS.iter().map(|s| (*s).to_owned()).collect();
    let mut used_types: BTreeSet<String> = BTreeSet::new();
    let mut planned = Vec::with_capacity(entries.len());

    for (i, entry) in entries.iter().enumerate() {
        let leaf = sanitize_lower_ident(entry.entry_name());
        let base_fn = if leaf_counts[&leaf] == 1 && !used_fns.contains(&leaf) {
            leaf
        } else {
            let mut parts: Vec<String> = entry
                .module_path()
                .iter()
                .map(|m| sanitize_lower_ident(m))
                .collect();
            parts.push(leaf);
            parts.join("_")
        };
        let mut fn_name = base_fn.clone();
        if !used_fns.insert(fn_name.clone()) {
            fn_name = format!("{base_fn}_{i}");
            let mut suffix = i;
            while !used_fns.insert(fn_name.clone()) {
                suffix += 1;
                fn_name = format!("{base_fn}_{suffix}");
            }
        }

        let base_ty = sanitize_upper_ident(&fn_name);
        let mut type_prefix = base_ty.clone();
        if !used_types.insert(type_prefix.clone()) {
            type_prefix = format!("{base_ty}{i}");
            let mut suffix = i;
            while !used_types.insert(type_prefix.clone()) {
                suffix += 1;
                type_prefix = format!("{base_ty}{suffix}");
            }
        }

        let mut used_slot_stems: BTreeSet<String> = BTreeSet::new();
        let mut slot_stems = Vec::with_capacity(entry.slots().len());
        for (s, slot) in entry.slots().iter().enumerate() {
            let slot_leaf = sanitize_lower_ident(&slot.name);
            let candidate = if slot_counts[&slot_leaf] == 1
                && !used_slot_stems.contains(&slot_leaf)
                && !used_fns.contains(&format!("{slot_leaf}_rows"))
                && !used_fns.contains(&format!("{slot_leaf}_map"))
                && !used_fns.contains(&format!("get_{slot_leaf}"))
            {
                slot_leaf
            } else {
                format!("{fn_name}_{slot_leaf}")
            };
            let mut stem = candidate.clone();
            if !used_slot_stems.insert(stem.clone())
                || used_fns.contains(&format!("{stem}_rows"))
                || used_fns.contains(&format!("{stem}_map"))
                || used_fns.contains(&format!("get_{stem}"))
            {
                stem = format!("{candidate}_{s}");
            }
            used_fns.insert(format!("{stem}_rows"));
            used_fns.insert(format!("{stem}_map"));
            used_fns.insert(format!("get_{stem}"));
            slot_stems.push(stem);
        }

        planned.push(PlannedEntry {
            fn_name,
            type_prefix,
            slot_stems,
        });
    }
    planned
}

fn generate_ir(ir: &BindingIr<'_>, package_name: &str) -> Result<BTreeMap<String, String>, Error> {
    let manifest = format!(
        "pkg_v1.Package(\n\
         \x20   name: \"local/{package_name}\",\n\
         \x20   version: \"1.0.0\",\n\
         \x20   min_hirsel: \"0.4.4\",\n\
         \x20   charge: ChargeV1,\n\
         \x20   sources: [(\"place.hirsel\", \"place\")],\n\
         \x20   dependencies: [\n\
         \x20       (\"std\", Toolchain(package: \"std\", major: 1, authority: [])),\n\
         \x20       (\"runner\", Toolchain(package: \"runner\", major: 1, authority: [])),\n\
         \x20   ],\n\
         )\n"
    );
    let place = render_place(ir)?;
    Ok(BTreeMap::from([
        ("hirsel.hcfg".to_owned(), manifest),
        ("place.hirsel".to_owned(), place),
    ]))
}

fn render_place(ir: &BindingIr<'_>) -> Result<String, Error> {
    let planned = plan_names(&ir.entries);
    let mut reserved_types = BTreeSet::new();
    for (entry, plan) in ir.entries.iter().zip(&planned) {
        let p = &plan.type_prefix;
        reserved_types.insert(format!("{p}Args"));
        reserved_types.insert(format!("{p}Result"));
        reserved_types.insert(format!("{p}Value"));
        reserved_types.insert(format!("{p}Handle"));
        reserved_types.insert(format!("{p}Image"));
        reserved_types.insert(format!("{p}State"));
        reserved_types.insert(format!("{p}Payload"));
        reserved_types.insert(format!("{p}RoomState"));
        reserved_types.insert(format!("{p}RoomMessage"));
        for s in 0..entry.slots().len() {
            reserved_types.insert(format!("{p}Slot{s}Key"));
            reserved_types.insert(format!("{p}Slot{s}Row"));
        }
    }

    let mut pool = TypePool::new(reserved_types);
    let mut custom_key_code = String::new();
    let mut entry_code = String::new();

    for (i, (entry, plan)) in ir.entries.iter().zip(&planned).enumerate() {
        let p = &plan.type_prefix;
        let f = &plan.fn_name;
        let args_ty = format!("{p}Args");
        pool.emit_schema(&entry.args, &args_ty)?;
        let identity_lit = hirsel_bytes_literal(entry.identity);

        match &entry.binding {
            EntryBinding::Compute { result } => {
                let res_ty = format!("{p}Result");
                pool.emit_schema(result, &res_ty)?;
                emit_call_entry(
                    &mut entry_code,
                    f,
                    &args_ty,
                    entry.args.is_moving(),
                    &res_ty,
                    &identity_lit,
                    entry.args_fp,
                    entry.result_fp,
                    "Compute",
                    None,
                )?;
            }
            EntryBinding::Granted { result } => {
                let res_ty = format!("{p}Result");
                pool.emit_schema(result, &res_ty)?;
                emit_call_entry(
                    &mut entry_code,
                    f,
                    &args_ty,
                    entry.args.is_moving(),
                    &res_ty,
                    &identity_lit,
                    entry.args_fp,
                    entry.result_fp,
                    "Granted",
                    None,
                )?;
            }
            EntryBinding::Transact { result, recovery } => {
                let res_ty = format!("{p}Result");
                pool.emit_schema(result, &res_ty)?;
                emit_call_entry(
                    &mut entry_code,
                    f,
                    &args_ty,
                    entry.args.is_moving(),
                    &res_ty,
                    &identity_lit,
                    entry.args_fp,
                    entry.result_fp,
                    "Transact",
                    Some(*recovery),
                )?;
            }
            EntryBinding::Query(query) => {
                emit_subscribable_entry(
                    &mut pool,
                    &mut custom_key_code,
                    &mut entry_code,
                    i,
                    entry,
                    plan,
                    query,
                    SubscribableKind::Query,
                )?;
            }
            EntryBinding::Event { query, payload } => {
                let payload_ty = format!("{p}Payload");
                pool.emit_schema(payload, &payload_ty)?;
                emit_subscribable_entry(
                    &mut pool,
                    &mut custom_key_code,
                    &mut entry_code,
                    i,
                    entry,
                    plan,
                    query,
                    SubscribableKind::Event(payload_ty),
                )?;
            }
            EntryBinding::Room { query, room } => {
                let state_ty = format!("{p}RoomState");
                let msg_ty = format!("{p}RoomMessage");
                pool.emit_schema(&room.state, &state_ty)?;
                pool.emit_schema(&room.message, &msg_ty)?;
                emit_subscribable_entry(
                    &mut pool,
                    &mut custom_key_code,
                    &mut entry_code,
                    i,
                    entry,
                    plan,
                    query,
                    SubscribableKind::Room,
                )?;
            }
        }
    }

    let mut out = String::new();
    writeln!(
        out,
        "// Generated by `hirsel sdk hirsel`. Do not edit.\n\
         // Depends only on `std@1` and `runner@1` (authority `[]`).\n"
    )?;
    writeln!(out, "pub const PLACE_N_PLACE: u64 = {}u64\n", ir.n_place)?;
    writeln!(
        out,
        "pub fn place_digest() -> Bytes {{\n    clone({})\n}}\n",
        hirsel_bytes_literal(ir.digest)
    )?;
    writeln!(
        out,
        "pub fn place_target() -> String {{\n    string.from({})\n}}\n",
        hirsel_string_literal(ir.target)
    )?;

    writeln!(out, "pub fn entry_keys() -> List[Bytes] {{")?;
    writeln!(
        out,
        "    let mut keys: List[Bytes] = list.with_capacity({}u64)",
        ir.entries.len()
    )?;
    for entry in &ir.entries {
        let rec = recovery_expr(entry.recovery());
        writeln!(
            out,
            "    list.push(mut keys, runner.client.remote_entry_key({}, {}u64, {}u64, {rec}))",
            hirsel_bytes_literal(entry.identity),
            entry.args_fp,
            entry.result_fp
        )?;
    }
    writeln!(out, "    take keys\n}}\n")?;

    out.push_str(
        "pub opaque type Api {\n\
         \x20   client: runner.client.Client,\n\
         \x20   pending: runner.client.PendingBook\n\
         }\n\n\
         pub fn open_route(tasks: Tasks, budget: runner.client.WorkerBudget,\n\
         \x20   take route: runner.wire_client.Route, clock: Clock, random: Random,\n\
         \x20   socket: std.wsock.Config, take source: runner.credential.Credential,\n\
         \x20   resume: Option[runner.wire_client.Resume], within_ms: u64) -> Result[Api,\n\
         \x20   runner.client.CallError] waits {\n\
         \x20   let client = runner.client.client_route(tasks, budget, take route, clock, random,\n\
         \x20       entry_keys(), socket, take source, resume, within_ms)?\n\
         \x20   Ok(Api(client: take client, pending: runner.client.pending_book()))\n\
         }\n\n\
         pub fn open_dial(tasks: Tasks, budget: runner.client.WorkerBudget,\n\
         \x20   dialer: std.wsock.Dialer, clock: Clock, random: Random, socket: std.wsock.Config,\n\
         \x20   take source: runner.credential.Credential,\n\
         \x20   resume: Option[runner.wire_client.Resume]) -> Result[Api,\n\
         \x20   runner.client.CallError] waits {\n\
         \x20   let client = runner.client.client_dial(tasks, budget, dialer, clock, random,\n\
         \x20       entry_keys(), socket, take source, resume)?\n\
         \x20   Ok(Api(client: take client, pending: runner.client.pending_book()))\n\
         }\n\n\
         pub fn wrap_client(take client: runner.client.Client) -> Api {\n\
         \x20   Api(client: take client, pending: runner.client.pending_book())\n\
         }\n\n\
         pub fn raw_client(api: Api) -> View[runner.client.Client] in api noalloc {\n\
         \x20   view api.client\n\
         }\n\n\
         pub fn close(take api: Api) waits {\n\
         \x20   let Api(client: take client, ..) = take api\n\
         \x20   runner.client.close(take client)\n\
         }\n\n\
         pub fn last_close_code(api: Api) -> Option[u16] {\n\
         \x20   runner.client.last_close_code(api.client)\n\
         }\n\n\
         pub fn resume_at(api: Api) -> runner.wire_client.Resume {\n\
         \x20   runner.client.resume_at(api.client)\n\
         }\n\n\
         pub fn notify(mut api: Api, to: Sender[u64], note: u64) -> bool {\n\
         \x20   runner.client.notify(mut api.client, to, note)\n\
         }\n\n\
         pub fn reopen(mut api: Api, within_ms: u64) -> Result[(), runner.client.CallError] waits {\n\
         \x20   runner.client.reopen(mut api.client, within_ms)\n\
         }\n\n\
         pub fn wait_for(mut api: Api, tasks: Tasks, at: u64) -> Result[bool,\n\
         \x20   runner.client.CallError] waits {\n\
         \x20   runner.client.wait_for(mut api.client, tasks, at)\n\
         }\n\n\
         pub fn wait_visiting(mut api: Api, tasks: Tasks, at: u64,\n\
         \x20   visit: runner.client.EventVisitor) -> Result[bool, runner.client.CallError] waits {\n\
         \x20   runner.client.wait_visiting(mut api.client, tasks, at, visit)\n\
         }\n\n\
         pub fn pending(api: Api) -> View[List[runner.client.PendingSummary]] in api noalloc {\n\
         \x20   runner.client.pending_list(api.pending)\n\
         }\n\n\
         pub fn acknowledge(mut api: Api, intent: runner.client.IntentId) -> Result[(),\n\
         \x20   runner.client.AcknowledgeError] {\n\
         \x20   runner.client.acknowledge_intent(mut api.pending, intent)\n\
         }\n\n\
         pub fn poll_finished(mut api: Api) -> Option[runner.client.Settlement] waits {\n\
         \x20   runner.client.poll_tracked(mut api.client, mut api.pending)\n\
         }\n\n\
         pub fn poll_finished_visiting(mut api: Api,\n\
         \x20   visit: runner.client.EventVisitor) -> Option[runner.client.Settlement] waits {\n\
         \x20   runner.client.poll_tracked_visiting(mut api.client, mut api.pending, visit)\n\
         }\n\n",
    );

    out.push_str(&pool.defs);
    if !pool.aliases.is_empty() {
        out.push_str(&pool.aliases);
        out.push('\n');
    }
    out.push_str(&custom_key_code);
    out.push_str(&entry_code);
    Ok(out)
}

fn recovery_expr(recovery: Option<Recovery>) -> String {
    match recovery {
        None => "(None : Option[runner.Recovery])".into(),
        Some(r) => format!("Some(({} : runner.Recovery))", r.wire_name()),
    }
}

fn param_mode(name: &str, ty: &str, moving: bool) -> String {
    if moving {
        format!("take {name}: {ty}")
    } else {
        format!("{name}: {ty}")
    }
}

fn arg_pass(name: &str, moving: bool) -> String {
    if moving {
        format!("take {name}")
    } else {
        name.to_owned()
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_call_entry(
    out: &mut String,
    fn_name: &str,
    args_ty: &str,
    args_moving: bool,
    res_ty: &str,
    identity_lit: &str,
    args_fp: u64,
    result_fp: u64,
    kind_variant: &str,
    recovery: Option<Recovery>,
) -> Result<(), Error> {
    let rec = recovery_expr(recovery);
    let arg_param = param_mode("arg", args_ty, args_moving);
    let arg_fwd = arg_pass("arg", args_moving);
    writeln!(
        out,
        "pub fn {fn_name}_entry() -> runner.client.Callee[{args_ty}, {res_ty}] {{\n\
         \x20   runner.client.remote_callee({identity_lit}, {args_fp}u64, {result_fp}u64,\n\
         \x20       ({kind_variant} : runner.Kind), {rec})\n\
         }}\n"
    )?;
    writeln!(
        out,
        "pub fn {fn_name}(mut api: Api, {arg_param}, deadline_ms: u32) -> Result[\n\
         \x20   runner.client.Replied[{res_ty}], runner.client.CallError] waits {{\n\
         \x20   runner.client.call(mut api.client, {fn_name}_entry(), {arg_fwd}, deadline_ms)\n\
         }}\n"
    )?;
    writeln!(
        out,
        "pub fn decode_{fn_name}_outcome(outcome: runner.Outcome) -> Result[\n\
         \x20   runner.client.Answer[{res_ty}], std.codec.DecodeError] {{\n\
         \x20   let codec: std.codec.Codec[{res_ty}] = std.codec.of()\n\
         \x20   runner.client.decode_outcome(codec, outcome)\n\
         }}\n"
    )?;
    if recovery.is_some() {
        let name_lit = hirsel_string_literal(fn_name);
        writeln!(
            out,
            "pub fn start_{fn_name}(mut api: Api, {arg_param}, deadline_ms: u32) -> Result[\n\
             \x20   runner.client.IntentId, runner.client.CallError] waits {{\n\
             \x20   runner.client.start_tracked(mut api.client, mut api.pending, {fn_name}_entry(),\n\
             \x20       string.from({name_lit}), {arg_fwd}, deadline_ms)\n\
             }}\n"
        )?;
        writeln!(
            out,
            "pub fn settle_{fn_name}(mut api: Api, intent: runner.client.IntentId,\n\
             \x20   deadline_ms: u32) -> Result[runner.client.Replied[{res_ty}],\n\
             \x20   runner.client.CallError] waits {{\n\
             \x20   runner.client.settle_tracked(mut api.client, mut api.pending, {fn_name}_entry(),\n\
             \x20       intent, deadline_ms)\n\
             }}\n"
        )?;
    }
    Ok(())
}

enum SubscribableKind {
    Query,
    Event(String),
    Room,
}

#[allow(clippy::too_many_arguments)]
fn emit_subscribable_entry(
    pool: &mut TypePool,
    custom_key_code: &mut String,
    out: &mut String,
    entry_index: usize,
    entry: &BindingEntry<'_>,
    plan: &PlannedEntry,
    query: &QueryBinding,
    kind: SubscribableKind,
) -> Result<(), Error> {
    let p = &plan.type_prefix;
    let f = &plan.fn_name;
    let args_ty = format!("{p}Args");
    let val_ty = format!("{p}Value");
    let handle_ty = format!("{p}Handle");
    let image_ty = format!("{p}Image");
    let state_ty = format!("{p}State");
    pool.emit_schema(&query.value, &val_ty)?;

    struct SlotPlan {
        ordinal: u16,
        stem: String,
        key_ty: String,
        row_ty: String,
        is_cell: bool,
        index_kind: SlotKeyIndex,
        uses_key_of: bool,
        custom_stem: String,
    }

    let mut slots = Vec::with_capacity(query.slots.len());
    for (s, slot) in query.slots.iter().enumerate() {
        let key_ty = format!("{p}Slot{s}Key");
        let row_ty = format!("{p}Slot{s}Row");
        pool.emit_schema(&slot.key, &key_ty)?;
        pool.emit_schema(&slot.row, &row_ty)?;
        let is_cell = slot.kind == SlotKind::Cell;
        let index_kind = slot.key_index();
        let uses_key_of = !is_cell && slot.key.supports_ordered_key_of();
        let custom_stem = format!("e{entry_index}_s{s}");
        if !is_cell && !uses_key_of {
            let helpers = pool.emit_custom_ordered_key(&slot.key, &key_ty, &custom_stem)?;
            custom_key_code.push_str(&helpers);
            writeln!(
                custom_key_code,
                "fn check_slot_{custom_stem}(row: runner.Row) -> Result[(),\n\
                 \x20   std.codec.DecodeError] {{\n\
                 \x20   if list.len(row.key) < 4u64 {{\n\
                 \x20       return Error(Invalid(0u64))\n\
                 \x20   }}\n\
                 \x20   let _ = decode_key_{custom_stem}(list.slice(row.key, 4u64, list.len(row.key)))?\n\
                 \x20   let codec: std.codec.Codec[{row_ty}] = std.codec.of()\n\
                 \x20   runner.client.validate_row_value(codec, row)\n\
                 }}\n"
            )?;
        }
        slots.push(SlotPlan {
            ordinal: u16::try_from(s).map_err(|_| "too many query slots")?,
            stem: plan.slot_stems[s].clone(),
            key_ty,
            row_ty,
            is_cell,
            index_kind,
            uses_key_of,
            custom_stem,
        });
    }

    // Image & State types
    writeln!(out, "pub opaque type {image_ty}: shareable + send {{")?;
    writeln!(out, "    version: Option[u64],")?;
    writeln!(out, "    value: {val_ty},")?;
    for sp in &slots {
        let slot_ty = match sp.index_kind {
            SlotKeyIndex::TypedKey => {
                format!("runner.client.KeyedSlot[{}, {}]", sp.key_ty, sp.row_ty)
            }
            SlotKeyIndex::EncodedSuffix => {
                format!("runner.client.SuffixSlot[{}, {}]", sp.key_ty, sp.row_ty)
            }
        };
        writeln!(out, "    slot_{}: {slot_ty},", sp.ordinal)?;
    }
    writeln!(out, "}}\n")?;
    writeln!(
        out,
        "pub type {state_ty} = runner.client.SubscriptionState[{image_ty}]\n"
    )?;

    // Decode functions (pure: works on live Seen and restored snapshots with version: None)
    let val_moving = query.value.is_moving();
    let val_param = param_mode("value", &val_ty, val_moving);
    let val_fwd = arg_pass("value", val_moving);
    let seen_val_pat = if val_moving {
        "value: take value"
    } else {
        "value"
    };
    let args_moving = entry.args.is_moving();
    let arg_param = param_mode("arg", &args_ty, args_moving);
    let arg_fwd = arg_pass("arg", args_moving);
    let topic_param = param_mode("topic", &args_ty, args_moving);
    let topic_fwd = arg_pass("topic", args_moving);
    writeln!(
        out,
        "pub fn {f}_decode_rows({val_param}, rows: List[runner.Row],\n\
         \x20   version: Option[u64]) -> Result[{image_ty}, std.codec.DecodeError] {{"
    )?;
    for sp in &slots {
        if sp.is_cell {
            writeln!(
                out,
                "    let slot_{}: runner.client.KeyedSlot[(), {}] = runner.client.decode_cell_slot(rows, {}u16)?",
                sp.ordinal, sp.row_ty, sp.ordinal
            )?;
        } else if sp.uses_key_of && sp.index_kind == SlotKeyIndex::TypedKey {
            writeln!(
                out,
                "    let slot_{}: runner.client.KeyedSlot[{}, {}] = runner.client.decode_keyed_slot(rows, {}u16)?",
                sp.ordinal, sp.key_ty, sp.row_ty, sp.ordinal
            )?;
        } else if sp.index_kind == SlotKeyIndex::TypedKey {
            writeln!(
                out,
                "    let slot_{}: runner.client.KeyedSlot[{}, {}] = runner.client.decode_keyed_slot_with(rows, {}u16, decode_key_{})?",
                sp.ordinal, sp.key_ty, sp.row_ty, sp.ordinal, sp.custom_stem
            )?;
        } else {
            writeln!(
                out,
                "    let slot_{}: runner.client.SuffixSlot[{}, {}] = runner.client.decode_suffix_slot(rows, {}u16, decode_key_{})?",
                sp.ordinal, sp.key_ty, sp.row_ty, sp.ordinal, sp.custom_stem
            )?;
        }
    }
    write!(out, "    Ok({image_ty}(version: version, value: {val_fwd}")?;
    for sp in &slots {
        write!(out, ", slot_{0}: take slot_{0}", sp.ordinal)?;
    }
    writeln!(out, "))\n}}\n")?;

    writeln!(
        out,
        "pub fn {f}_decode(take seen: runner.client.Seen[{val_ty}]) -> Result[{image_ty},\n\
         \x20   std.codec.DecodeError] {{\n\
         \x20   let runner.client.Seen(version, {seen_val_pat}, rows: take rows) = take seen\n\
         \x20   {f}_decode_rows({val_fwd}, rows, Some(version))\n\
         }}\n"
    )?;

    writeln!(
        out,
        "pub fn {f}_version(i: {image_ty}) -> Option[u64] noalloc {{\n    i.version\n}}\n"
    )?;
    writeln!(
        out,
        "pub fn {f}_value(i: {image_ty}) -> View[{val_ty}] in i noalloc {{\n    view i.value\n}}\n"
    )?;

    for sp in &slots {
        let stem = &sp.stem;
        let k = &sp.key_ty;
        let v = &sp.row_ty;
        let field = format!("i.slot_{}", sp.ordinal);
        match sp.index_kind {
            SlotKeyIndex::TypedKey => {
                writeln!(
                    out,
                    "pub fn {stem}_rows(i: {image_ty}) -> View[List[Arc[runner.client.Row[{k},\n\
                     \x20   {v}]]]] in i noalloc {{\n\
                     \x20   runner.client.keyed_slot_rows({field})\n\
                     }}\n"
                )?;
                writeln!(
                    out,
                    "pub fn {stem}_map(i: {image_ty}) -> View[Map[{k}, Arc[runner.client.Row[{k},\n\
                     \x20   {v}]]]] in i noalloc {{\n\
                     \x20   runner.client.keyed_slot_map({field})\n\
                     }}\n"
                )?;
                writeln!(
                    out,
                    "pub fn get_{stem}(i: {image_ty}, key: {k}) -> Option[View[{v}]] in i noalloc {{\n\
                     \x20   runner.client.keyed_slot_get({field}, key)\n\
                     }}\n"
                )?;
            }
            SlotKeyIndex::EncodedSuffix => {
                writeln!(
                    out,
                    "pub fn {stem}_rows(i: {image_ty}) -> View[List[Arc[runner.client.Row[{k},\n\
                     \x20   {v}]]]] in i noalloc {{\n\
                     \x20   runner.client.suffix_slot_rows({field})\n\
                     }}\n"
                )?;
                writeln!(
                    out,
                    "pub fn {stem}_map(i: {image_ty}) -> View[Map[Bytes, Arc[runner.client.Row[{k},\n\
                     \x20   {v}]]]] in i noalloc {{\n\
                     \x20   runner.client.suffix_slot_map({field})\n\
                     }}\n"
                )?;
                writeln!(
                    out,
                    "pub fn get_{stem}(i: {image_ty}, key: {k}) -> Option[View[{v}]] in i {{\n\
                     \x20   runner.client.suffix_slot_get({field}, encode_key_{}(key))\n\
                     }}\n",
                    sp.custom_stem
                )?;
            }
        }
    }

    if matches!(kind, SubscribableKind::Room) {
        return Ok(());
    }

    // Handle + row checks + live subscription helpers for Query and Event entries
    let identity_lit = hirsel_bytes_literal(entry.identity);
    writeln!(
        out,
        "pub opaque type {handle_ty}: shareable + send {{\n\
         \x20   sub: runner.client.Subscription[{val_ty}]\n\
         }}\n\n\
         pub fn {f}_subscription_id(handle: {handle_ty}) -> u32 {{\n\
         \x20   runner.client.subscription_id(handle.sub)\n\
         }}\n"
    )?;

    let mut checks_body = String::new();
    writeln!(
        checks_body,
        "    let mut checks: List[runner.RowCheck] = list.with_capacity({}u64)",
        slots.len()
    )?;
    for sp in &slots {
        if sp.is_cell {
            writeln!(
                checks_body,
                "    list.push(mut checks, runner.client.cell_row_check((std.codec.of() : std.codec.Codec[{}])))",
                sp.row_ty
            )?;
        } else if sp.uses_key_of {
            writeln!(
                checks_body,
                "    list.push(mut checks, runner.client.keyed_row_check((std.codec.key_of() : std.codec.Key[{}]), (std.codec.of() : std.codec.Codec[{}])))",
                sp.key_ty, sp.row_ty
            )?;
        } else {
            writeln!(
                checks_body,
                "    list.push(mut checks, check_slot_{})",
                sp.custom_stem
            )?;
        }
    }

    match kind {
        SubscribableKind::Query => {
            writeln!(
                out,
                "pub fn {f}_entry() -> runner.client.ViewEntry[{args_ty}, {val_ty}] {{\n\
                 {checks_body}\
                 \x20   runner.client.remote_view_entry({identity_lit}, {}u64, {}u64, take checks)\n\
                 }}\n",
                entry.args_fp, entry.result_fp
            )?;
            writeln!(
                out,
                "pub fn subscribe_{f}(mut api: Api, {arg_param}, within_ms: u64) -> Result[\n\
                 \x20   {handle_ty}, runner.client.CallError] waits {{\n\
                 \x20   let sub = runner.client.subscribe(mut api.client, {f}_entry(), {arg_fwd}, within_ms)?\n\
                 \x20   Ok({handle_ty}(sub: take sub))\n\
                 }}\n"
            )?;
            writeln!(
                out,
                "pub fn subscribe_{f}_visiting(mut api: Api, {arg_param}, within_ms: u64,\n\
                 \x20   visit: runner.client.EventVisitor) -> Result[{handle_ty},\n\
                 \x20   runner.client.CallError] waits {{\n\
                 \x20   let sub = runner.client.subscribe_query_visiting(mut api.client, {f}_entry(),\n\
                 \x20       {arg_fwd}, within_ms, visit)?\n\
                 \x20   Ok({handle_ty}(sub: take sub))\n\
                 }}\n"
            )?;
            writeln!(
                out,
                "pub fn {f}_fence(mut api: Api, {arg_param}, tasks: Tasks,\n\
                 \x20   within_ms: u64) -> Result[{image_ty}, runner.client.CallError] waits {{\n\
                 \x20   let seen = runner.client.fence(mut api.client, {f}_entry(), {arg_fwd}, tasks, within_ms)?\n\
                 \x20   let image = {f}_decode(take seen) ?=> Decode\n\
                 \x20   Ok(take image)\n\
                 }}\n"
            )?;
        }
        SubscribableKind::Event(payload_ty) => {
            writeln!(
                out,
                "pub fn {f}_entry() -> runner.client.EventEntry[{args_ty}, {val_ty}, {payload_ty}] {{\n\
                 {checks_body}\
                 \x20   runner.client.remote_event_entry({identity_lit}, {}u64, {}u64, take checks)\n\
                 }}\n",
                entry.args_fp, entry.result_fp
            )?;
            writeln!(
                out,
                "pub fn subscribe_{f}(mut api: Api, {topic_param}, within_ms: u64) -> Result[\n\
                 \x20   {handle_ty}, runner.client.CallError] waits {{\n\
                 \x20   let sub = runner.client.subscribe_event(mut api.client, {f}_entry(), {topic_fwd},\n\
                 \x20       within_ms)?\n\
                 \x20   Ok({handle_ty}(sub: take sub))\n\
                 }}\n"
            )?;
            writeln!(
                out,
                "pub fn subscribe_{f}_visiting(mut api: Api, {topic_param}, within_ms: u64,\n\
                 \x20   visit: runner.client.EventVisitor) -> Result[{handle_ty},\n\
                 \x20   runner.client.CallError] waits {{\n\
                 \x20   let sub = runner.client.subscribe_event_visiting(mut api.client, {f}_entry(),\n\
                 \x20       {topic_fwd}, within_ms, visit)?\n\
                 \x20   Ok({handle_ty}(sub: take sub))\n\
                 }}\n"
            )?;
            writeln!(
                out,
                "pub fn decode_{f}_event(payload: Bytes) -> Result[{payload_ty},\n\
                 \x20   runner.client.CallError] {{\n\
                 \x20   runner.client.event_payload({f}_entry(), payload)\n\
                 }}\n"
            )?;
        }
        SubscribableKind::Room => unreachable!(),
    }

    writeln!(
        out,
        "pub fn unsubscribe_{f}(mut api: Api, handle: {handle_ty}) waits {{\n\
         \x20   runner.client.unsubscribe(mut api.client, handle.sub)\n\
         }}\n"
    )?;
    writeln!(
        out,
        "pub fn {f}_image(api: Api, handle: {handle_ty}, version: u64) -> Result[Option[\n\
         \x20   {image_ty}], runner.client.CallError] {{\n\
         \x20   let Some(take seen) = runner.client.current(api.client, handle.sub, version)? else {{\n\
         \x20       return Ok(None)\n\
         \x20   }}\n\
         \x20   let image = {f}_decode(take seen) ?=> Decode\n\
         \x20   Ok(Some(take image))\n\
         }}\n"
    )?;
    writeln!(
        out,
        "pub fn {f}_state(api: Api, handle: {handle_ty}, version: u64) -> Result[{state_ty},\n\
         \x20   runner.client.CallError] {{\n\
         \x20   match runner.client.current_state(api.client, handle.sub, version)? {{\n\
         \x20       Pending => Ok(Pending),\n\
         \x20       Ready(currency, take seen) => {{\n\
         \x20           let image = {f}_decode(take seen) ?=> Decode\n\
         \x20           Ok(Ready(currency, take image))\n\
         \x20       }},\n\
         \x20       Ended(take why) => Ok(Ended(take why)),\n\
         \x20   }}\n\
         }}\n"
    )?;
    writeln!(
        out,
        "pub fn {f}_changed(mut api: Api, handle: {handle_ty}, after: u64, within_ms: u64) -> Result[\n\
         \x20   {image_ty}, runner.client.CallError] waits {{\n\
         \x20   let seen = runner.client.changed(mut api.client, handle.sub, after, within_ms)?\n\
         \x20   let image = {f}_decode(take seen) ?=> Decode\n\
         \x20   Ok(take image)\n\
         }}\n"
    )?;
    Ok(())
}
