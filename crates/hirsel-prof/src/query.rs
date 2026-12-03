use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row};
use serde_json::{Map, Value, json};

use crate::profile::{Profile, Result, Unsigned, register_totals};

const JS_EXACT_U64: u64 = 1 << 53;

pub(crate) fn unsigned(value: u64) -> Value {
    if value > JS_EXACT_U64 {
        Value::String(value.to_string())
    } else {
        Value::from(value)
    }
}

fn value(reference: ValueRef<'_>) -> Result<Value> {
    Ok(match reference {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(n) if n >= 0 => unsigned(n as u64),
        ValueRef::Integer(n) if n.unsigned_abs() > JS_EXACT_U64 => Value::String(n.to_string()),
        ValueRef::Integer(n) => Value::from(n),
        ValueRef::Real(n) if n.is_finite() => Value::from(n),
        ValueRef::Real(n) => Value::String(n.to_string()),
        ValueRef::Text(text) => Value::String(std::str::from_utf8(text)?.to_owned()),
        ValueRef::Blob(bytes) => {
            use std::fmt::Write as _;
            let mut text = "0x".to_owned();
            for byte in bytes {
                write!(text, "{byte:02x}")?;
            }
            Value::String(text)
        }
    })
}

pub struct QueryResult {
    pub quality: Value,
    pub result: Value,
}

pub use hirsel_core_ids::prof_job::{By, Group};

pub enum Query<'a> {
    Summary,
    Tail,
    Schema,
    PeakMem,
    Top {
        by: By,
        event: Option<&'a str>,
        group: Group,
        filter: Option<&'a str>,
    },
    Annotate {
        target: &'a str,
    },
    Callers {
        target: &'a str,
        depth: u32,
    },
    Callees {
        target: &'a str,
        depth: u32,
    },
    Diff {
        head: &'a Path,
        by: By,
        group: Group,
        min_delta_pct: f64,
    },
    Sql {
        statement: &'a str,
        timeout: Duration,
    },
}

pub fn query(path: &Path, query: Query<'_>, limit: usize) -> Result<QueryResult> {
    if limit == 0 {
        return Err("--limit must be positive".into());
    }
    let mut profile = Profile::open(path)?;
    let db = profile.connection();
    let quality = quality(db)?;
    let primary = quality["primary_event"]
        .as_str()
        .ok_or("profile primary event has invalid type")?;
    let result = match query {
        Query::Summary => summary(db, &quality, primary, limit.min(5))?,
        Query::Schema => schema(db, limit)?,
        Query::Tail => crate::tail::tail(db, limit)?,
        Query::PeakMem => peak_mem(db, &quality, limit)?,
        Query::Top {
            by,
            event,
            group,
            filter,
        } => {
            let event = event.unwrap_or(primary);
            validate_event(db, primary, event)?;
            let rows = totals(db, event, by, group, filter.unwrap_or("*"), Some(limit))?;
            json!({"event": event, "rows": rows.iter().map(Total::json).collect::<Vec<_>>()})
        }
        Query::Annotate { target } => annotate(db, target, limit)?,
        Query::Callers { target, depth } => related(db, target, depth, primary, true, limit)?,
        Query::Callees { target, depth } => related(db, target, depth, primary, false, limit)?,
        Query::Diff {
            head,
            by,
            group,
            min_delta_pct,
        } => diff(db, &quality, head, by, group, min_delta_pct, limit)?,
        Query::Sql { statement, timeout } => {
            sql(profile.connection_mut(), statement, timeout, limit)?
        }
    };
    Ok(QueryResult { quality, result })
}

pub(crate) fn quality(db: &Connection) -> Result<Value> {
    let mut rows = db.prepare("SELECT key,value FROM run_meta ORDER BY key")?;
    let mut rows = rows.query([])?;
    let mut header = Map::new();
    while let Some(row) = rows.next()? {
        header.insert(row.get(0)?, value(row.get_ref(1)?)?);
    }
    let count = |key: &str| -> Result<u64> {
        match header.get(key) {
            Some(Value::String(s)) => Ok(s.parse()?),
            Some(v) => v
                .as_u64()
                .ok_or_else(|| format!("invalid profile counter {key}").into()),
            None => Err(format!("profile is missing counter {key}").into()),
        }
    };
    let total = count("samples_total")?;
    let lost = count("samples_lost")?;
    let unresolved = count("unresolved_samples")?;
    let host = count("host_root_samples")?;
    let mut warnings = Vec::new();
    for (key, label) in [
        ("samples_lost", "lost_samples"),
        ("stacks_truncated", "truncated_stacks"),
        ("unwind_failed", "unwind_failures"),
        ("unresolved_samples", "unresolved_symbols"),
        ("host_root_samples", "host_stacks"),
    ] {
        if count(key)? != 0 {
            warnings.push(label);
        }
    }
    if header.get("runtime_events_lost").is_some() && count("runtime_events_lost")? != 0 {
        warnings.push("lost_runtime_events");
    }
    match header.get("kernel_capture").and_then(Value::as_str) {
        Some("unavailable") => warnings.push("kernel_samples_unavailable"),
        Some("enabled") if count("kernel_samples")? == 0 => warnings.push("no_kernel_samples"),
        _ => {}
    }
    if header.get("runtime_trace_complete").is_some() && count("runtime_trace_complete")? == 0 {
        warnings.push("incomplete_runtime_trace");
    }
    if header.get("runtime_unpaired_events").is_some() && count("runtime_unpaired_events")? != 0 {
        warnings.push("unpaired_runtime_events");
    }
    let has_runtime = header.get("runtime_events").is_some() && count("runtime_events")? != 0;
    if header.contains_key("mem_mode") {
        for (key, label) in [
            ("mem_state_lost", "lost_memory_state"),
            ("mem_unmatched", "unmatched_memory_events"),
            ("mem_stacks_truncated", "truncated_memory_stacks"),
            ("mem_unwind_failed", "memory_unwind_failures"),
        ] {
            if count(key)? != 0 {
                warnings.push(label);
            }
        }
        let exact = count("mem_callsites_exact")? != 0;
        if !exact && header["mem_mode"] == "exact" {
            warnings.push("inexact_memory_callsites");
        }
        header.insert("mem_callsites_exact".into(), json!(exact));
    }
    let received_and_lost = total as f64 + lost as f64;
    let lost_fraction = (received_and_lost > 0.0).then(|| lost as f64 / received_and_lost);
    header.entry("sidecar_sha256").or_insert(Value::Null);
    header.insert("lost_fraction".into(), json!(lost_fraction));
    header.insert(
        "unresolved_fraction".into(),
        fraction(unresolved, total, 1.0),
    );
    header.insert("unresolved_pct".into(), fraction(unresolved, total, 100.0));
    header.insert("host_stack_share".into(), fraction(host, total, 1.0));
    header.insert(
        "verdict".into(),
        json!(if total == 0 && !has_runtime && warnings.is_empty() {
            "empty"
        } else if warnings.is_empty() {
            "healthy"
        } else {
            "degraded"
        }),
    );
    header.insert("warnings".into(), json!(warnings));
    Ok(Value::Object(header))
}

fn fraction(numerator: u64, denominator: u64, multiplier: f64) -> Value {
    if denominator == 0 {
        Value::Null
    } else {
        json!(numerator as f64 / denominator as f64 * multiplier)
    }
}

fn events(db: &Connection, primary: &str) -> Result<BTreeSet<String>> {
    let mut stmt = db.prepare("SELECT DISTINCT event FROM cpu_sample ORDER BY event")?;
    let mut names = stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    names.insert(primary.to_owned());
    Ok(names)
}

fn validate_event(db: &Connection, primary: &str, name: &str) -> Result<()> {
    if !events(db, primary)?.contains(name) {
        return Err(format!("event {name:?} is not in this profile").into());
    }
    Ok(())
}

const INLINE_DEBITS: &str = "Inline debits have refill or scope attribution. A Capacity raise from an elided bound may appear as capacity_unattributed with no parent or limit. Exact source-scope coverage requires exact-logical observation.";

fn summary(db: &Connection, quality: &Value, primary: &str, limit: usize) -> Result<Value> {
    let mut hotspots = Map::new();
    for event in events(db, primary)? {
        let rows = totals(db, &event, By::SelfCost, Group::DefPath, "*", Some(limit))?;
        hotspots.insert(event, Value::Array(rows.iter().map(Total::json).collect()));
    }
    let mut result = json!({"hotspots": hotspots});
    if !quality["mem_mode"].is_null() {
        result["memory"] = peak_mem(db, quality, limit)?;
    }
    Ok(result)
}

fn peak_mem(db: &Connection, quality: &Value, limit: usize) -> Result<Value> {
    let mode = quality["mem_mode"]
        .as_str()
        .ok_or("profile has no memory capture")?;
    let limit_sql = bounded_limit(limit)?;
    let live = !quality["mem_absent_metrics"].is_null();
    let snapshot_bytes = if live {
        "total_bytes AS allocated_bytes,resident_bytes"
    } else {
        "total_bytes"
    };
    let peaks = select_result(
        db,
        &format!(
            "SELECT id,metric,ts_ns,{snapshot_bytes} FROM peak_snapshot
                  WHERE scope_id IS NULL ORDER BY metric,ts_ns"
        ),
        [],
        3,
    )?;
    let scopes = select_result(
        db,
        "SELECT id,scope_id,metric,ts_ns,total_bytes FROM peak_snapshot WHERE scope_id IS NOT NULL
         ORDER BY length(CAST(total_bytes AS TEXT)) DESC,total_bytes DESC,scope_id,metric LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let callsite_bytes = if live {
        "c.live_bytes AS allocated_bytes,c.resident_bytes"
    } else {
        "c.live_bytes"
    };
    let order_bytes = if live {
        "c.resident_bytes"
    } else {
        "c.live_bytes"
    };
    let callsites = select_result(
        db,
        &format!("SELECT p.metric,p.id AS snapshot_id,c.callsite_id,{callsite_bytes},c.live_count,f.def_path,fr.file,fr.line
         FROM peak_snapshot p JOIN peak_callsite c ON c.snapshot_id=p.id
         JOIN callsite s ON s.id=c.callsite_id JOIN frame fr ON fr.id=s.frame_id
         LEFT JOIN function f ON f.id=fr.function_id
         WHERE p.scope_id IS NULL
         ORDER BY length(CAST({order_bytes} AS TEXT)) DESC,{order_bytes} DESC,p.id,c.callsite_id LIMIT ?1"),
         [limit_sql], limit)?;
    let allocations = select_result(db,
        "SELECT a.callsite_id,a.allocation_kind,a.observed_count,a.observed_bytes,
                a.estimated_count,a.estimated_bytes,a.freed_count,a.lifetime_ns,
                a.estimated_bytes*1e9/(SELECT CAST(value AS REAL) FROM run_meta WHERE key='duration_ns') AS bytes_per_s,
                f.def_path,fr.file,fr.line
         FROM mem_alloc_agg a JOIN callsite s ON s.id=a.callsite_id JOIN frame fr ON fr.id=s.frame_id
         LEFT JOIN function f ON f.id=fr.function_id
         ORDER BY a.estimated_bytes DESC,a.callsite_id,a.allocation_kind LIMIT ?1", [limit_sql], limit)?;
    let budgets = if live {
        Value::Null
    } else {
        select_result(db,
        "SELECT scope_id,parent_id,scope_kind,task_id,callsite_id,enter_ts,exit_ts,limit_val,peak_val,refused
         FROM budget_scope_summary ORDER BY refused DESC,
             CAST(peak_val AS REAL)/NULLIF(CAST(limit_val AS REAL),0) DESC,scope_id LIMIT ?1", [limit_sql], limit)?
    };
    Ok(
        json!({"mode":mode,"metric_version":quality["metric_version"],"inline_debit_caveat":INLINE_DEBITS,
        "callsites_exact":quality["mem_callsites_exact"],"absent_metrics":quality["mem_absent_metrics"],
        "peaks":peaks,"scope_peaks":scopes,"peak_callsites":callsites,"allocations":allocations,"budgets":budgets}),
    )
}

const TABLES: &[&str] = &[
    "run_meta",
    "mapping",
    "thread",
    "function",
    "frame",
    "callsite",
    "cpu_sample",
    "source_snippet",
    "fn_cpu_summary",
    "line_cpu_summary",
    "codegen_remark",
    "task",
    "task_slice",
    "causal_edge",
    "task_wait_episode",
    "task_wait_critical_path",
    "host_stack_interval",
    "io_op",
    "peak_snapshot",
    "peak_callsite",
    "mem_alloc_agg",
    "budget_scope_summary",
];

fn schema(db: &Connection, limit: usize) -> Result<Value> {
    let mut stmt =
        db.prepare(r#"SELECT name,type,"notnull",pk FROM pragma_table_info(?1) ORDER BY cid"#)?;
    let mut tables = Vec::new();
    for name in TABLES.iter().take(limit) {
        let columns = stmt
            .query_map([name], |row| {
                Ok(json!({
                    "name": row.get::<_, String>(0)?,
                    "type": row.get::<_, String>(1)?,
                    "nullable": row.get::<_, i64>(2)? == 0 && row.get::<_, i64>(3)? == 0,
                    "primary_key": row.get::<_, i64>(3)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tables
            .push(json!({"name": name, "columns": columns, "summary": name.ends_with("_summary")}));
    }
    Ok(json!({"tables": tables, "truncated": TABLES.len() > limit}))
}

struct Total {
    key: String,
    self_total: u64,
    inclusive_total: u64,
    sample_count: u64,
}

impl Total {
    fn json(&self) -> Value {
        json!({
            "function": self.key,
            "self_total": unsigned(self.self_total),
            "inclusive_total": unsigned(self.inclusive_total),
            "sample_count": unsigned(self.sample_count),
        })
    }

    fn weighted(&self, by: By) -> u64 {
        match by {
            By::SelfCost => self.self_total,
            By::Inclusive => self.inclusive_total,
        }
    }
}

const CHAIN: &str = "
    leaf_weights(leaf, weight, samples) AS (
        SELECT s.callsite_id,u64_sum(s.period),count(*)
        FROM cpu_sample s
        WHERE s.event=?1 GROUP BY s.callsite_id
    ),
    chain(leaf, site) AS (
        SELECT leaf,leaf FROM leaf_weights
        UNION ALL
        SELECT a.leaf,c.parent_id FROM chain a JOIN callsite c ON c.id=a.site
        WHERE c.parent_id IS NOT NULL
    )";

fn totals(
    db: &Connection,
    event: &str,
    by: By,
    group: Group,
    filter: &str,
    limit: Option<usize>,
) -> Result<Vec<Total>> {
    register_totals(db)?;
    let group = match group {
        Group::DefPath => "nullif(f.def_path,''),nullif(f.instance_label,'')",
        Group::Instance => "nullif(f.instance_label,'')",
    };
    let order = match by {
        By::SelfCost => "self_total",
        By::Inclusive => "inclusive_total",
    };
    // Group after forming a distinct membership per sample leaf. Summing
    // inclusive rows from separate monomorphs would count common stacks twice.
    let sql = format!(
        "WITH RECURSIVE {CHAIN}, labelled(leaf, site, label, name, def_path) AS (
            SELECT a.leaf,a.site,coalesce({group},nullif(f.name,''),fr.file || ':' || fr.line),
                   f.name,f.def_path
            FROM chain a JOIN callsite c ON c.id=a.site JOIN frame fr ON fr.id=c.frame_id
            LEFT JOIN function f ON f.id=fr.function_id
        ), membership(leaf, label, is_self) AS (
            SELECT leaf,label,max(leaf=site)
            FROM labelled WHERE label IS NOT NULL AND (label GLOB ?2 OR name GLOB ?2 OR def_path GLOB ?2)
            GROUP BY leaf,label
        ), totals AS (
            SELECT label,u64_sum(CASE WHEN is_self THEN weight ELSE 0 END) AS self_total,
                u64_sum(weight) AS inclusive_total,u64_sum(samples) AS sample_count
            FROM membership JOIN leaf_weights USING(leaf) GROUP BY label
        ) SELECT label,self_total,inclusive_total,sample_count FROM totals
          ORDER BY length(CAST({order} AS TEXT)) DESC,CAST({order} AS TEXT) DESC,label
          LIMIT ?3"
    );
    let mut stmt = db.prepare(&sql)?;
    Ok(stmt
        .query_map(
            (
                event,
                filter,
                limit.map(i64::try_from).transpose()?.unwrap_or(-1),
            ),
            |row| {
                Ok(Total {
                    key: row.get(0)?,
                    self_total: row.get::<_, Unsigned>(1)?.0,
                    inclusive_total: row.get::<_, Unsigned>(2)?.0,
                    sample_count: row.get::<_, Unsigned>(3)?.0,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn annotate(db: &Connection, target: &str, limit: usize) -> Result<Value> {
    let (file, line) = match target.rsplit_once(':') {
        Some((file, line)) => match line.parse::<u32>() {
            Ok(line @ 1..) => (file, Some(line)),
            _ => (target, None),
        },
        None => (target, None),
    };
    let matched_file = if line.is_some() {
        source_file(db, file)?
    } else {
        None
    };
    register_totals(db)?;
    let mut stmt = db.prepare(include_str!("annotate.sql"))?;
    let mut rows = stmt.query((
        matched_file.as_deref().unwrap_or(file),
        line,
        bounded_limit(limit)?,
    ))?;
    let mut result = Vec::new();
    while result.len() < limit {
        let Some(row) = rows.next()? else { break };
        result.push(json!({
            "file": row.get::<_, String>(0)?,
            "line": row.get::<_, u32>(1)?,
            "source": row.get::<_, Option<String>>(2)?,
            "cpu": serde_json::from_str::<Value>(row.get_ref(3)?.as_str()?)?,
            "remarks": serde_json::from_str::<Value>(row.get_ref(4)?.as_str()?)?,
            "allocations": serde_json::from_str::<Value>(row.get_ref(5)?.as_str()?)?,
        }));
    }
    Ok(json!({"rows": result, "limit": unsigned(limit as u64),
        "returned_rows": unsigned(result.len() as u64), "truncated": rows.next()?.is_some()}))
}

fn source_file(db: &Connection, file: &str) -> Result<Option<String>> {
    if file.is_empty() {
        return Ok(None);
    }
    let mut stmt = db.prepare(
        "SELECT file FROM line_cpu_summary
         UNION SELECT file FROM codegen_remark
         UNION SELECT file FROM frame WHERE file IS NOT NULL
         ORDER BY file",
    )?;
    let mut rows = stmt.query([])?;
    let mut candidates = Vec::new();
    while let Some(row) = rows.next()? {
        let candidate: String = row.get(0)?;
        if candidate == file {
            return Ok(Some(candidate));
        }
        if Path::new(&candidate).ends_with(file) {
            candidates.push(candidate);
        }
    }
    if candidates.len() > 1 {
        return Err(format!("ambiguous source path {file:?}: {}", candidates.join(", ")).into());
    }
    Ok(candidates.pop())
}

fn related(
    db: &Connection,
    target: &str,
    depth: u32,
    event: &str,
    callers: bool,
    limit: usize,
) -> Result<Value> {
    register_totals(db)?;
    let delta = if callers {
        "o.depth-c.depth"
    } else {
        "c.depth-o.depth"
    };
    let sql = format!("WITH RECURSIVE {CHAIN},
        anchors(leaf,depth) AS (
           SELECT DISTINCT a.leaf,c.depth FROM chain a JOIN callsite c ON c.id=a.site
           JOIN frame fr ON fr.id=c.frame_id JOIN function f ON f.id=fr.function_id
           WHERE f.def_path=?2 OR f.instance_label=?2 OR f.name=?2
        ),
        members(leaf,distance,function) AS (
           SELECT DISTINCT a.leaf,{delta},fr.function_id
           FROM chain a JOIN callsite c ON c.id=a.site JOIN anchors o ON o.leaf=a.leaf
           JOIN frame fr ON fr.id=c.frame_id
           WHERE ({delta}) BETWEEN 1 AND ?3 AND fr.function_id IS NOT NULL
        )
        SELECT distance AS depth,f.def_path,f.instance_label,f.name,u64_sum(weight) AS total,u64_sum(samples) AS sample_count
        FROM members JOIN function f ON f.id=members.function JOIN leaf_weights USING(leaf)
        GROUP BY distance,f.id ORDER BY distance,length(CAST(total AS TEXT)) DESC,total DESC,f.instance_label LIMIT ?4");
    select_result(
        db,
        &sql,
        (event, target, depth, bounded_limit(limit)?),
        limit,
    )
}

fn achieved_kernel_scope(quality: &Value) -> Result<&'static str> {
    let Some(scope) = quality.get("kernel_capture") else {
        return Ok("unknown");
    };
    match scope.as_str() {
        Some("enabled") => Ok("enabled"),
        Some("user_only" | "unavailable") => Ok("user_only"),
        _ => Err(format!("invalid kernel_capture metadata: {scope}").into()),
    }
}

fn diff(
    db: &Connection,
    base_quality: &Value,
    head: &Path,
    by: By,
    group: Group,
    min: f64,
    limit: usize,
) -> Result<Value> {
    if !min.is_finite() || min < 0.0 {
        return Err("--min-delta-pct must be finite and nonnegative".into());
    }
    let head = Profile::open(head)?;
    let rhs = quality(head.connection())?;
    for name in ["target", "primary_event", "primary_unit", "clock"] {
        if base_quality[name] != rhs[name] {
            return Err(format!("incompatible captures have different {name}").into());
        }
    }
    if (base_quality["capture_mode"] == "replay") != (rhs["capture_mode"] == "replay") {
        return Err("incompatible live and replay captures".into());
    }
    let base_scope = achieved_kernel_scope(base_quality)?;
    let head_scope = achieved_kernel_scope(&rhs)?;
    if base_scope != head_scope {
        return Err(format!(
            "incompatible captures have different achieved kernel scope (base {base_scope}, head {head_scope})"
        )
        .into());
    }
    let event = base_quality["primary_event"]
        .as_str()
        .ok_or("invalid primary event")?;
    let mut functions = BTreeMap::<String, (Option<u64>, Option<u64>)>::new();
    for row in totals(db, event, by, group, "*", None)? {
        let total = row.weighted(by);
        functions.entry(row.key).or_default().0 = Some(total);
    }
    for row in totals(head.connection(), event, by, group, "*", None)? {
        let total = row.weighted(by);
        functions.entry(row.key).or_default().1 = Some(total);
    }
    let mut result = Vec::new();
    for (function, (base, head)) in functions {
        let matched = match (base, head) {
            (None, _) => "head_only",
            (_, None) => "base_only",
            _ => "matched",
        };
        let delta = i128::from(head.unwrap_or_default()) - i128::from(base.unwrap_or_default());
        let pct = base
            .filter(|&n| n != 0)
            .map(|n| delta as f64 / n as f64 * 100.0);
        if matched == "matched" && pct.is_some_and(|p| p.abs() < min) {
            continue;
        }
        let delta_json = if delta.unsigned_abs() > JS_EXACT_U64 as u128 {
            json!(delta.to_string())
        } else {
            json!(delta as i64)
        };
        result.push((
            delta.unsigned_abs(),
            json!({"function": function,"base": base.map(unsigned),
            "head": head.map(unsigned), "match": matched, "delta": delta_json,"delta_pct": pct}),
        ));
    }
    result.sort_by(|a, b| b.0.cmp(&a.0));
    let truncated = result.len() > limit;
    let rows = result
        .into_iter()
        .take(limit)
        .map(|(_, row)| row)
        .collect::<Vec<_>>();
    Ok(
        json!({"head_quality": rhs, "event": event, "statistical_noise": true,
        "rows": rows, "truncated": truncated}),
    )
}

fn authorize(context: AuthContext<'_>) -> Authorization {
    use AuthAction::*;
    match context.action {
        Select | Recursive => Authorization::Allow,
        // SQLite reports unqualified table reads without a database name when
        // no columns are read, for example SELECT count(*) FROM cpu_sample.
        Read { .. } if context.database_name.is_none_or(|name| name == "main") => {
            Authorization::Allow
        }
        Function { function_name }
            if !matches!(function_name, "load_extension" | "readfile" | "writefile") =>
        {
            Authorization::Allow
        }
        _ => Authorization::Deny,
    }
}

fn sql(db: &mut Connection, sql: &str, timeout: Duration, limit: usize) -> Result<Value> {
    if timeout.is_zero() {
        return Err("--timeout-ms must be positive".into());
    }
    let start = Instant::now();
    db.busy_timeout(timeout.min(Duration::from_millis(i32::MAX as u64)))?;
    db.authorizer(Some(authorize))?;
    db.progress_handler(1000, Some(move || start.elapsed() >= timeout))?;
    let result = select_result(db, sql, [], limit);
    if start.elapsed() >= timeout {
        return Err(format!("SQL query exceeded the {} ms timeout", timeout.as_millis()).into());
    }
    result
}

fn bounded_limit(limit: usize) -> Result<i64> {
    i64::try_from(limit)?
        .checked_add(1)
        .ok_or_else(|| "--limit is too large".into())
}

fn select_result(
    db: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    limit: usize,
) -> Result<Value> {
    let mut statement = db.prepare(sql)?;
    if !statement.readonly() || statement.column_count() == 0 {
        return Err("prof sql accepts one read-only statement that returns rows".into());
    }
    let columns = statement
        .column_names()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut rows = statement.query(params)?;
    let mut result = Vec::new();
    let mut truncated = false;
    while let Some(row) = rows.next()? {
        if result.len() == limit {
            truncated = true;
            break;
        }
        result.push(sql_row(row, columns.len())?);
    }
    Ok(
        json!({"columns": columns, "rows": result, "limit": unsigned(limit as u64),
        "returned_rows": unsigned(result.len() as u64), "truncated": truncated}),
    )
}

fn sql_row(row: &Row<'_>, columns: usize) -> Result<Vec<Value>> {
    (0..columns)
        .map(|column| value(row.get_ref(column)?))
        .collect()
}

#[cfg(test)]
mod diff_tests;

#[cfg(test)]
mod tests {
    use crate::{ProfileWriter, RunMeta};

    use super::*;

    #[test]
    fn annotate_matches_path_components_and_reports_ambiguous_suffixes() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO function VALUES (1,'app/math/f','f','f','hirsel');
             INSERT INTO line_cpu_summary VALUES
                 ('/workspace/core/matmul.hirsel',95,1,'cycles',17,1),
                 ('/workspace/core/othermatmul.hirsel',95,1,'cycles',23,1);",
        )
        .unwrap();
        for target in ["matmul.hirsel:95", "core/matmul.hirsel:95"] {
            let report = annotate(&db, target, 10).unwrap();
            assert_eq!(report["returned_rows"], 1);
            assert_eq!(report["rows"][0]["file"], "/workspace/core/matmul.hirsel");
            assert_eq!(report["rows"][0]["line"], 95);
            assert_eq!(report["rows"][0]["cpu"][0]["self_total"], 17);
        }
        db.execute(
            "INSERT INTO codegen_remark VALUES
                 (1,'/workspace/tests/matmul.hirsel',3,1,'step_sync','emitted','source_remark',1,'{}')",
            [],
        )
        .unwrap();
        assert_eq!(
            annotate(&db, "matmul.hirsel:95", 10)
                .unwrap_err()
                .to_string(),
            "ambiguous source path \"matmul.hirsel\": /workspace/core/matmul.hirsel, /workspace/tests/matmul.hirsel"
        );
        db.execute(
            "INSERT INTO line_cpu_summary VALUES ('matmul.hirsel',95,1,'cycles',8,1)",
            [],
        )
        .unwrap();
        let exact = annotate(&db, "matmul.hirsel:95", 10).unwrap();
        assert_eq!(exact["rows"][0]["cpu"][0]["self_total"], 8);
    }

    #[test]
    fn top_names_anonymous_frames_by_source_location() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO thread VALUES (1,1,1,'main',0,NULL);
             INSERT INTO function VALUES (1,'','','','hirsel');
             INSERT INTO frame(id,function_id,file,line,inlined) VALUES
                 (1,1,'math.hirsel',7,0),(2,1,'math.hirsel',12,0),(3,NULL,'loop.hirsel',3,0);
             INSERT INTO callsite VALUES (1,NULL,1,0),(2,1,2,1),(3,NULL,3,0);
             INSERT INTO cpu_sample VALUES
                 (1,1,1,NULL,NULL,0,2,'0x20','cycles',11,'fiber','fiber_root'),
                 (2,2,1,NULL,NULL,0,3,'0x30','cycles',5,'fiber','fiber_root');",
        )
        .unwrap();

        for group in [Group::DefPath, Group::Instance] {
            let top = totals(&db, "cycles", By::SelfCost, group, "*", Some(10)).unwrap();
            assert_eq!(
                top.iter().map(Total::json).collect::<Vec<_>>(),
                [
                    json!({"function":"math.hirsel:12","self_total":11,"inclusive_total":11,"sample_count":1}),
                    json!({"function":"loop.hirsel:3","self_total":5,"inclusive_total":5,"sample_count":1}),
                    json!({"function":"math.hirsel:7","self_total":0,"inclusive_total":11,"sample_count":1}),
                ]
            );
        }
    }

    #[test]
    fn annotate_aggregates_cpu_remarks_and_allocations_before_joining_lines() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO function VALUES (1,'app/math/f','f@u64','f','hirsel'),
                                         (2,'app/math/f','f@u8','f','hirsel'),
                                         (3,'app/math/g','g','g','hirsel');
             INSERT INTO line_cpu_summary VALUES ('math.hirsel',7,1,'instructions',20,2),
                                                ('math.hirsel',7,2,'instructions',15,1),
                                                ('math.hirsel',7,3,'instructions',90,9);
             INSERT INTO frame(id,function_id,file,line,inlined) VALUES
                (1,1,'math.hirsel',7,0),(2,2,'math.hirsel',7,0);
             INSERT INTO callsite VALUES (1,NULL,1,0),(2,NULL,2,0);
             INSERT INTO mem_alloc_agg VALUES
                (1,'region',1,16,1.0,16.0,0,0),(2,'region',1,24,2.0,48.0,0,0);
             INSERT INTO codegen_remark VALUES
                (1,'math.hirsel',7,3,'bounds_check','elided','source_remark',1,'{}'),
                (2,'math.hirsel',7,3,'bounds_check','elided','source_remark',2,'{}'),
                (2,'math.hirsel',7,9,'step_sync','emitted','source_remark',1,'{}'),
                (2,'math.hirsel',8,1,'overflow_check','emitted','source_remark',1,'{}');",
        )
        .unwrap();

        let by_definition = annotate(&db, "app/math/f", 20).unwrap();
        assert_eq!(by_definition["returned_rows"], 2);
        assert_eq!(
            by_definition["rows"][0],
            json!({
                "file": "math.hirsel", "line": 7, "source": null,
                "cpu": [{"event": "instructions", "self_total": 35, "sample_count": 3}],
            "allocations": [{"allocation_kind": "region", "observed_count": 2, "observed_bytes": 40,
                             "estimated_count": 3.0, "estimated_bytes": 64.0}],
                "remarks": [
                    {"kind": "bounds_check", "outcome": "elided", "evidence_level": "source_remark", "count": 3},
                    {"kind": "step_sync", "outcome": "emitted", "evidence_level": "source_remark", "count": 1},
                ],
            })
        );
        assert_eq!(by_definition["rows"][1]["cpu"], json!([]));
        let by_line = annotate(&db, "math.hirsel:7", 20).unwrap();
        assert_eq!(by_line["returned_rows"], 1);
        assert_eq!(by_line["rows"][0]["cpu"][0]["self_total"], 125);
        assert_eq!(by_line["rows"][0]["cpu"][0]["sample_count"], 12);
    }

    pub(super) const FIXTURE_META: RunMeta<'static> = RunMeta {
        capture_mode: "attach",
        target: "x86_64-unknown-linux-gnu",
        cmdline: "[\"fixture\"]",
        build_id: "",
        image_digest: "",
        symbol_tier: "full_dwarf",
        clock: "CLOCK_MONOTONIC",
        primary_event: "instructions",
        primary_unit: "instructions",
        freq_hz: 997,
        fallback_reason: "",
        start_ns: 0,
        duration_ns: u64::MAX,
        samples_lost: 0,
    };

    pub(super) fn write_fixture(
        path: &Path,
        meta: &RunMeta<'_>,
        scope: Option<&str>,
        samples: &[(i64, u64)],
    ) {
        let writer = ProfileWriter::create(path).unwrap();
        let db = writer.connection();
        db.execute_batch(
            "INSERT INTO thread VALUES (1,1,1,'main',0,NULL);
             INSERT INTO function VALUES (1,'app/math/recur','recur@u64','recur','hirsel'),
                                         (2,'app/math/recur','recur@u8','recur','hirsel');
             INSERT INTO frame VALUES (1,NULL,NULL,1,'math.hirsel',1,1,0),
                                      (2,NULL,NULL,2,'math.hirsel',2,1,1);
             INSERT INTO callsite VALUES (1,NULL,1,0), (2,1,2,1);
             INSERT INTO source_snippet VALUES ('math.hirsel',1,2,'fn recur() {\n}\n');",
        )
        .unwrap();
        if let Some(scope) = scope {
            db.execute(
                "INSERT INTO run_meta VALUES ('kernel_capture', ?1)",
                [scope],
            )
            .unwrap();
        }
        for &(site, period) in samples {
            db.execute(
                "INSERT INTO cpu_sample VALUES
                 (NULL,1,1,NULL,NULL,0,?1,'0x10',?2,?3,'fiber','fiber_root')",
                (site, meta.primary_event, Unsigned(period)),
            )
            .unwrap();
        }
        writer.finish(meta).unwrap();
    }

    fn fixture(path: &Path) {
        write_fixture(path, &FIXTURE_META, None, &[(2, 9_007_199_254_740_993)]);
    }

    #[test]
    fn sql_is_read_only_and_json_keeps_large_unsigned_values_exact() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("query.hprof");
        fixture(&profile);
        let sql = |statement| {
            query(
                &profile,
                Query::Sql {
                    statement,
                    timeout: Duration::from_secs(5),
                },
                1,
            )
        };
        let rows = sql("SELECT period FROM cpu_sample UNION ALL SELECT 2").unwrap();
        assert_eq!(rows.quality["samples_total"], 1);
        assert_eq!(rows.quality["duration_ns"], "18446744073709551615");
        assert_eq!(
            rows.result,
            json!({
                "columns": ["period"], "rows": [["9007199254740993"]],
                "limit": 1, "returned_rows": 1, "truncated": true,
            })
        );
        for command in [
            "UPDATE run_meta SET value=1",
            "ATTACH DATABASE ':memory:' AS second",
            "CREATE TEMP TABLE second(a)",
            "SELECT 1; ATTACH DATABASE ':memory:' AS second",
        ] {
            let error = sql(command).err().expect("write or ATTACH must fail");
            assert!(
                error.to_string().contains("not authoriz"),
                "{command} => {error}"
            );
        }
        let slow = query(
            &profile,
            Query::Sql {
                statement: "WITH RECURSIVE big(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM big) SELECT sum(x) FROM big",
                timeout: Duration::from_millis(5),
            },
            1,
        );
        assert!(slow.err().unwrap().to_string().contains("timeout"));
        assert_eq!(
            sql("SELECT count(*) FROM cpu_sample").unwrap().result["rows"],
            json!([[1]])
        );
    }

    #[test]
    fn grouping_instances_counts_an_event_once_per_definition() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("query.hprof");
        fixture(&profile);
        let get = |group| {
            query(
                &profile,
                Query::Top {
                    by: By::Inclusive,
                    event: None,
                    group,
                    filter: Some("app/math/*"),
                },
                20,
            )
            .unwrap()
            .result
        };
        let grouped = get(Group::DefPath);
        // Two instances of recur appear in the only sample. The period
        // belongs to both instances but only once to the source definition.
        assert_eq!(
            grouped["rows"],
            json!([{
                "function": "app/math/recur", "self_total": "9007199254740993",
                "inclusive_total": "9007199254740993", "sample_count": 1,
            }])
        );
        let instances = get(Group::Instance);
        assert_eq!(instances["rows"].as_array().unwrap().len(), 2);
        assert_eq!(instances["rows"][0]["self_total"], 0);
        assert_eq!(instances["rows"][1]["self_total"], "9007199254740993");
        assert_eq!(instances["rows"][0]["inclusive_total"], "9007199254740993");
    }
}
