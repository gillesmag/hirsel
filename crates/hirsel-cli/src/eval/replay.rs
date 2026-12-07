//! Speculative call replay helpers for `hirsel dev replay <SEQ|last> [--watch]`.
//!
//! Injects a synthetic pure helper into `store@1` (ONLY for replay requests,
//! never touching production or serving builds) so `Query`, `Transact`, and
//! `Compute` entries execute directly inside the warm `--dev-build-worker`
//! against `DeskHost`'s pinned `@pre_call_version` snapshot + CoW overlay.
use hirsel_core_ids::{PackageId, hex};
use hirsel_core_resolve::{CapturedSource, ModuleSource, PackageManifest};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Extra replay specification carried inside `EvalWireRequest` when invoked by
/// `hirsel dev replay`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EvalReplaySpec {
    pub(crate) entry_path: String,
    pub(crate) entry_kind: String,
    pub(crate) args_hex: String,
    pub(crate) caller_issuer: u8,
    pub(crate) caller_subject_hex: String,
}

/// Discovered `(target_module, target_fn, schema_ref, query_takes_caller)` for
/// synthesizing the replay entry point inside the target entry's own module.
pub(crate) struct ReplayTarget {
    pub(crate) module: String,
    pub(crate) func: String,
    pub(crate) schema_ref: Option<String>,
    pub(crate) query_takes_caller: bool,
}

/// Parse `<pkg>@<ver>/<mod>/<fn>` or `<mod>/<fn>` into `(module, fn_name)`.
pub(crate) fn split_entry_path(entry_path: &str) -> Result<(String, String), String> {
    let parts: Vec<&str> = entry_path.split('/').collect();
    match parts.as_slice() {
        [.., module, func] if !module.is_empty() && !func.is_empty() => {
            Ok(((*module).to_owned(), (*func).to_owned()))
        }
        _ => Err(format!("invalid entry path `{entry_path}`")),
    }
}

/// Locate the Place's `schema` function and check whether a `Query` entry takes
/// a `Caller` parameter by inspecting the head package's captured sources.
pub(crate) fn discover_replay_target(
    head: &PackageManifest,
    spec: &EvalReplaySpec,
) -> Result<ReplayTarget, String> {
    let (module, func) = split_entry_path(&spec.entry_path)?;
    let mut schema_ref: Option<String> = None;
    let mut query_takes_caller = false;

    for src in &head.sources {
        let Some(captured) = &src.captured else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&captured.bytes) else {
            continue;
        };
        let src_mod = src.modules.join(".");
        if schema_ref.is_none()
            && let Some(name) = find_schema_fn(text)
        {
            schema_ref = Some(if src_mod == module {
                name
            } else {
                format!("{src_mod}.{name}")
            });
        }
        if src_mod == module && spec.entry_kind == "Query" {
            if fn_signature_has_caller(text, &func) {
                query_takes_caller = true;
            }
        }
    }

    Ok(ReplayTarget {
        module,
        func,
        schema_ref,
        query_takes_caller,
    })
}

fn find_schema_fn(source: &str) -> Option<String> {
    // Match `fn <name>(... store.Declare)` across single or multi-line signatures.
    let bytes = source.as_bytes();
    let mut i = 0;
    while let Some(pos) = source[i..].find("fn ") {
        let start = i + pos + 3;
        let rest = &source[start..];
        let name_end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        if !name.is_empty() {
            let after_name = rest[name_end..].trim_start();
            if after_name.starts_with('(')
                && let Some(close) = after_name.find(')')
            {
                let params = &after_name[1..close];
                if params.contains("store.Declare") {
                    return Some(name.to_owned());
                }
            }
        }
        i = start.min(bytes.len());
    }
    None
}

fn fn_signature_has_caller(source: &str, func: &str) -> bool {
    let needle = format!("fn {func}(");
    let Some(pos) = source.find(&needle) else {
        return false;
    };
    let rest = &source[pos + needle.len()..];
    let Some(close) = rest.find(')') else {
        return false;
    };
    let params = &rest[..close];
    params.contains("Caller")
}

/// Format a byte slice as Hirsel `Bytes` list construction statements.
fn bytes_literal(var: &str, raw: &[u8]) -> String {
    let mut out = format!(
        "    let mut {var}: Bytes = list.with_capacity({}u64)\n",
        raw.len()
    );
    for b in raw {
        out.push_str(&format!("    list.push(mut {var}, {b}u8)\n"));
    }
    out
}

/// Build the synthetic wrapper injected into the target entry's module.
pub(crate) fn build_replay_wrapper(
    spec: &EvalReplaySpec,
    target: &ReplayTarget,
    entry_fn: &str,
    sink_fn: &str,
) -> Result<String, String> {
    let arg_bytes = hex::decode(&spec.args_hex)
        .ok_or_else(|| format!("malformed replay args hex `{}`", spec.args_hex))?;
    let subject_bytes = hex::decode(&spec.caller_subject_hex)
        .ok_or_else(|| format!("malformed caller subject hex `{}`", spec.caller_subject_hex))?;
    let mut body = String::new();
    body.push_str(&format!("pub fn {sink_fn}[T](_value: T) {{}}\n"));
    body.push_str(&format!("pub fn {entry_fn}() {{\n"));
    body.push_str(&bytes_literal("__replay_arg", &arg_bytes));

    match spec.entry_kind.as_str() {
        "Compute" => {
            body.push_str(&format!(
                "    let __decoded = std.codec.decode(std.codec.of(), __replay_arg)\n"
            ));
            body.push_str(&format!(
                "    match take __decoded {{\n        Ok(take __a) => {sink_fn}({}(take __a)),\n        Error(_) => {sink_fn}(\"replay arg decode failed\"),\n    }}\n",
                target.func
            ));
        }
        "Transact" => {
            let schema = target.schema_ref.as_deref().ok_or_else(|| {
                "could not locate a `fn(mut store.Declare) -> Result[_, store.Error]` schema function in this package".to_owned()
            })?;
            body.push_str(&bytes_literal("__replay_subject", &subject_bytes));
            body.push_str(&format!(
                "    let __db = desk.Db(id: 0u64)\n    let __caller = store.Caller(issuer: {}u8, subject: take __replay_subject)\n    {sink_fn}(store.dev_replay_transact(__db, {schema}, {}, __caller, __replay_arg))\n",
                spec.caller_issuer, target.func
            ));
        }
        "Query" => {
            let schema = target.schema_ref.as_deref().ok_or_else(|| {
                "could not locate a `fn(mut store.Declare) -> Result[_, store.Error]` schema function in this package".to_owned()
            })?;
            if target.query_takes_caller {
                body.push_str(&bytes_literal("__replay_subject", &subject_bytes));
                body.push_str(&format!(
                    "    let __db = desk.Db(id: 0u64)\n    let __caller = store.Caller(issuer: {}u8, subject: take __replay_subject)\n    {sink_fn}(store.dev_replay_query_as(__db, {schema}, {}, __caller, __replay_arg))\n",
                    spec.caller_issuer, target.func
                ));
            } else {
                body.push_str(&format!(
                    "    let __db = desk.Db(id: 0u64)\n    {sink_fn}(store.dev_replay_query(__db, {schema}, {}, __replay_arg))\n",
                    target.func
                ));
            }
        }
        other => {
            return Err(format!(
                "{other} entries cannot be speculatively replayed; use hirsel dev --record and tape replay"
            ));
        }
    }

    body.push_str("}\n");
    Ok(body)
}

/// Inject `dev_replay_store.hirsel` into `store@1` (and bind `desk@1` on `store@1`)
/// inside a replay `CheckRequest`.
pub(crate) fn inject_store_replay_helper(packages: &mut [PackageManifest], desk_id: &PackageId) {
    let store_id = PackageId::v1("store");
    let Some(store_pkg) = packages.iter_mut().find(|p| p.package == store_id) else {
        return;
    };
    if !store_pkg.dependencies.contains(desk_id) {
        store_pkg.dependencies.push(desk_id.clone());
    }
    if let Some(ns) = store_pkg.namespace.as_mut() {
        ns.aliases.insert("desk".into(), desk_id.clone());
    }
    store_pkg.sources.push(ModuleSource {
        file: PathBuf::from("__hirsel_dev_replay_store.hirsel"),
        package_path: None,
        modules: vec!["store".into()],
        signatures: false,
        foreign: None,
        captured: Some(CapturedSource {
            on_disk: false,
            bytes: DEV_REPLAY_STORE_HIRSEL.as_bytes().to_vec().into(),
            name: Some("__hirsel_dev_replay_store.hirsel".into()),
            test: false,
        }),
    });
}

const DEV_REPLAY_STORE_HIRSEL: &str = r#"
fn dev_replay_declare[H](
    db: desk.Db,
    schema: fn(mut Declare) -> Result[H, Error],
) -> Result[(H, pages.Roots, indexes.IndexRegistry, Map[u32, String]), String] {
    let empty = pages.empty_roots()
    let store_id = StoreId(hi: 0u64, lo: 0u64)
    let base = catalog.DeclarationBase(
        store: types.StoreKey(hi: 0u64, lo: 0u64),
        opened: 0u64,
        version: 0u64,
        stamp: 0u64,
        changes: 0u64,
        live: 0u64,
    )
    let plan = SchemaPlan(
        first_table: 1u32,
        row_builds: None,
        read_indexes: map.new(),
        minimum_at: 0u64,
        schema: catalog.schema_plan(
            pages.share_roots(empty),
            1u64,
            1u32,
            0u64,
            1074790400u64,
            false,
            VALUE_LIMIT,
        ),
        store: store_id,
        bindings: indexes.empty_bindings(),
        chunk_freed: None,
        step_rows: list.new(),
        step_drift: false,
        migrate_sources: list.new(),
        pending_indexes: list.new(),
        evolution: no_evolution(),
        staged_map: pages.share_page_tree(empty.collections),
    )
    let mut declared = new_declaration(Migrate, base, take plan, false)
    declared.describing = true
    let handles = schema(mut declared) ?=> |_| "replay schema failed"
    complete_declaration(declared) ?=> |_| "replay schema incomplete"
    let descriptions = catalog_descriptions(declared.plan.schema.roots.catalog)
        ?=> |_| "replay catalog failed"
    let mut roots = pages.share_roots(declared.plan.schema.roots)
    let registry = indexes.declared_index_registry(
        replace(mut declared.plan.bindings, indexes.empty_bindings()),
    )
    let mut names: Map[u32, String] = map.new()
    let mut next_stamp = 1000u64
    for col in descriptions {
        map.insert(mut names, col.id, clone(col.name))
        match desk.scan_raw(db, col.name, 100000u64) {
            Ok(take rows) => {
                for take row in take rows {
                    let logical = failure_result_from_rep(catalog.logical_key(col.id, row.key))
                        ?=> |_| "replay key failed"
                    let _ = failure_result_from_rep(pages.put_page_row(
                        mut roots.collections,
                        logical,
                        row.value,
                        1u64,
                        mut next_stamp,
                    )) ?=> |_| "replay seed failed"
                }
            },
            Error(_) => (),
        }
    }
    Ok((take handles, take roots, take registry, take names))
}

pub fn dev_replay_transact[H, A: codec, R, E](
    db: desk.Db,
    schema: fn(mut Declare) -> Result[H, Error],
    entry: fn(mut Tx, H, Caller, take A) -> Result[R, E],
    caller: Caller,
    arg_bytes: Bytes,
) -> Result[Result[R, E], String] {
    let (take handles, take roots, take registry, take names) = dev_replay_declare(db, schema)?
    let bank = match head_directory.build(roots.collections.root) {
        Some(take b) => take b,
        None => head_directory.empty(),
    }
    let ci = CallInfo(
        id: CallId(store: StoreId(hi: 0u64, lo: 0u64), branch: 0u32, version: 0u64),
        at: 0u64,
        seed: 0u64,
        trace: None,
    )
    let start = txn.TxStart(
        store: types.StoreKey(hi: 0u64, lo: 0u64),
        ids: 100000u64,
        resident: 0u64,
        retain_old: false,
        journaled: false,
        limits: types.default_limits(),
    )
    let issued: core.Cell[u64] = cell.new(0u64)
    let attempt: Option[core.Cell[pager.TieredTouchSet]] = None
    let pins: Map[pager.TieredCacheKey, Arc[format.TieredFrame]] = map.new()
    let keep_reply: Option[fn(Option[E]) -> bool] = None
    let reads: Option[View[core.Log[Read]]] = None
    match draft_with(
        start,
        pages.no_tail_bases(),
        0u64,
        registry,
        roots,
        bank,
        ci,
        keep_reply,
        reads,
        issued,
        attempt,
        pins,
        scoped fn(mut draft: BodyDraft, writes: WriteIndexes) -> Result[R, Option[E]] {
            apply_body(
                mut draft,
                writes,
                scoped fn(mut tx: Tx) -> Result[R, Option[E]] {
                    let arg: A = std.codec.decode(std.codec.of(), arg_bytes) ?=> |_| None
                    match entry(mut tx, handles, caller, take arg) {
                        Ok(take r) => Ok(take r),
                        Error(take e) => Error(Some(take e)),
                    }
                },
            )
        },
    ) {
        Prepared(take outcome, take prepared) => {
            let op_count = pages.data_row_count(prepared.ops)
            for slot in 0u64 .. op_count {
                let op = pages.data_row(prepared.ops, slot)
                if list.len(op.key) >= 4u64 {
                    let b0: u32 = int.widen(op.key[0u64])
                    let b1: u32 = int.widen(op.key[1u64])
                    let b2: u32 = int.widen(op.key[2u64])
                    let b3: u32 = int.widen(op.key[3u64])
                    let id: u32 = (b0 << 24u32) | (b1 << 16u32) | (b2 << 8u32) | b3
                    if let Some(table_name) = map.get(names, id) {
                        let key_len = list.len(op.key)
                        let mut row_key: Bytes = list.with_capacity(key_len - 4u64)
                        for k_i in 4u64 .. key_len {
                            list.push(mut row_key, op.key[k_i])
                        }
                        match view op.value {
                            Some(staged) => {
                                let _ = desk.put_raw(db, table_name, row_key, format.staged_bytes(staged))
                            },
                            None => {
                                let _ = desk.delete_raw(db, table_name, row_key)
                            },
                        }
                    }
                }
            }
            match take outcome {
                Ok(take r) => Ok(Ok(take r)),
                Error(Some(take e)) => Ok(Error(take e)),
                Error(None) => Error("replay arg decode failed"),
            }
        },
        RolledBack(Aborted(Undone(value: Some(take err), ..))) => Ok(Error(take err)),
        RolledBack(Aborted(Undone(value: None, ..))) => Error("replay arg decode failed"),
        RolledBack(_) => Error("replay transaction rolled back"),
        DraftFault(_) => Error("replay transaction faulted"),
        Drifted(take name, _) => Error("replay index drift: \(name)"),
    }
}

pub fn dev_replay_query[H, A: codec, R](
    db: desk.Db,
    schema: fn(mut Declare) -> Result[H, Error],
    entry: fn(Tx, H, take A) -> Result[R, Capacity],
    arg_bytes: Bytes,
) -> Result[R, String] {
    let (take handles, take roots, _, _) = dev_replay_declare(db, schema)?
    let arg: A = std.codec.decode(std.codec.of(), arg_bytes) ?=> |_| "replay arg decode failed"
    let issued: core.Cell[u64] = cell.new(0u64)
    let observed_info: core.Cell[bool] = cell.new(false)
    let attempt: Option[core.Cell[pager.TieredTouchSet]] = None
    let pins: Map[pager.TieredCacheKey, Arc[format.TieredFrame]] = map.new()
    let reads: Option[View[core.Log[Read]]] = None
    let scope = txn.TxViews(
        bank: None,
        base: view roots,
        reads: reads,
        issued: view issued,
        observed_info: view observed_info,
        attempt: view attempt,
        pins: view pins,
    )
    let start = txn.TxStart(
        store: types.StoreKey(hi: 0u64, lo: 0u64),
        ids: 0u64,
        resident: 0u64,
        retain_old: false,
        journaled: false,
        limits: types.default_limits(),
    )
    let tx = Tx(
        inner: txn.begin_tx(scope, pages.no_tail_bases(), start),
        indexes: None,
        info: CallInfo(
            id: CallId(store: StoreId(hi: 0u64, lo: 0u64), branch: 0u32, version: 0u64),
            at: 0u64,
            seed: 0u64,
            trace: None,
        ),
        reply_room: None,
        sent_by: None,
        clock: None,
        sink: None,
        faults: Some(0u64),
        app: false,
    )
    Ok(entry(tx, handles, take arg) ?=> |_| "replay query hit capacity")
}

pub fn dev_replay_query_as[H, A: codec, R](
    db: desk.Db,
    schema: fn(mut Declare) -> Result[H, Error],
    entry: fn(Tx, H, Caller, take A) -> Result[R, Capacity],
    caller: Caller,
    arg_bytes: Bytes,
) -> Result[R, String] {
    let (take handles, take roots, _, _) = dev_replay_declare(db, schema)?
    let arg: A = std.codec.decode(std.codec.of(), arg_bytes) ?=> |_| "replay arg decode failed"
    let issued: core.Cell[u64] = cell.new(0u64)
    let observed_info: core.Cell[bool] = cell.new(false)
    let attempt: Option[core.Cell[pager.TieredTouchSet]] = None
    let pins: Map[pager.TieredCacheKey, Arc[format.TieredFrame]] = map.new()
    let reads: Option[View[core.Log[Read]]] = None
    let scope = txn.TxViews(
        bank: None,
        base: view roots,
        reads: reads,
        issued: view issued,
        observed_info: view observed_info,
        attempt: view attempt,
        pins: view pins,
    )
    let start = txn.TxStart(
        store: types.StoreKey(hi: 0u64, lo: 0u64),
        ids: 0u64,
        resident: 0u64,
        retain_old: false,
        journaled: false,
        limits: types.default_limits(),
    )
    let tx = Tx(
        inner: txn.begin_tx(scope, pages.no_tail_bases(), start),
        indexes: None,
        info: CallInfo(
            id: CallId(store: StoreId(hi: 0u64, lo: 0u64), branch: 0u32, version: 0u64),
            at: 0u64,
            seed: 0u64,
            trace: None,
        ),
        reply_room: None,
        sent_by: None,
        clock: None,
        sink: None,
        faults: Some(0u64),
        app: false,
    )
    Ok(entry(tx, handles, caller, take arg) ?=> |_| "replay query hit capacity")
}
"#;
