use rusqlite::Connection;
use serde_json::{Value, json};

use super::{bounded_limit, select_result};
use crate::profile::{Result, Unsigned};

pub(super) fn loss_ledger_quality(
    db: &Connection,
    warnings: &mut Vec<&'static str>,
) -> Result<Option<(u64, u64)>> {
    let has_loss_ledger = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'view' AND name = 'loss_ledger'",
            [],
            |_| Ok(()),
        )
        .is_ok();
    if !has_loss_ledger {
        return Ok(None);
    }
    let mut stmt =
        db.prepare("SELECT source, cause, count FROM loss_ledger ORDER BY source, cause")?;
    let mut entries = 0u64;
    let mut total_loss = 0u64;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let source: String = row.get(0)?;
        let cause: String = row.get(1)?;
        let n = row.get::<_, Unsigned>(2)?.0;
        entries += 1;
        total_loss = total_loss.saturating_add(n);
        let label = match (source.as_str(), cause.as_str()) {
            ("writer", "lost") => Some("lost_runtime_events"),
            ("writer", "omitted") => Some("omitted_runtime_events"),
            ("interval", _) => Some("incomplete_stage_intervals"),
            ("unit", "open") => Some("open_unit_slices"),
            ("unit_time", "open") => Some("open_unit_times"),
            ("footer", "unlocated") => Some("unlocated_runtime_loss"),
            ("stream", "truncated") => Some("incomplete_runtime_trace"),
            _ => None,
        };
        if let Some(label) = label
            && !warnings.contains(&label)
        {
            warnings.push(label);
        }
    }
    Ok((entries != 0).then_some((entries, total_loss)))
}

pub(super) fn stages(db: &Connection, quality: &Value, limit: usize) -> Result<Value> {
    let limit_sql = bounded_limit(limit)?;
    let limits = select_result(
        db,
        "SELECT rank, stage, busy_ns, intervals, items, bytes, occupancy, per_item_ns, per_interval_ns
         FROM stage_limit
         ORDER BY rank LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let durations = select_result(
        db,
        "SELECT stage, entity_kind, intervals, items, bytes, total_ns,
                min_ns, p50_ns, p95_ns, p99_ns, max_ns,
                per_item_ns, per_interval_ns, boundary_intervals
         FROM stage_duration
         ORDER BY total_ns DESC, stage, entity_kind LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let tail = select_result(
        db,
        "SELECT rank, stage, ns, share, requests
         FROM tail_stage
         ORDER BY rank LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let counters = select_result(
        db,
        "SELECT counter, total, per_s, per_request
         FROM counter_rate
         ORDER BY total DESC, counter LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let loss_ledger = select_result(
        db,
        "SELECT source, cause, tid, count, first_ns, last_ns
         FROM loss_ledger
         ORDER BY source, cause, tid LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    Ok(json!({
        "join_window_ns": quality.get("join_window_ns").cloned().unwrap_or(Value::Null),
        "limits": limits,
        "durations": durations,
        "tail_stages": tail,
        "counters": counters,
        "losses": loss_ledger,
    }))
}

pub(super) fn units(db: &Connection, limit: usize) -> Result<Value> {
    let limit_sql = bounded_limit(limit)?;
    let summary = select_result(
        db,
        "SELECT unit_id, entries, total_ns, running_ns, runnable_ns, blocked_ns,
                blocked_wake_ns, blocked_timer_ns, blocked_vacate_ns, ended
         FROM unit_state_summary
         ORDER BY total_ns DESC, unit_id LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let breakdown = select_result(
        db,
        "SELECT unit_id, state, cause, entries, ns, share, ended
         FROM unit_time_breakdown
         ORDER BY unit_id, ns DESC, state, cause LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let state_slices = select_result(
        db,
        "SELECT unit_id, state, cause, slices, ns, pending_ns, open_slices
         FROM unit_state_breakdown
         ORDER BY unit_id, ns DESC, state, cause LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let loss_ledger = select_result(
        db,
        "SELECT source, cause, tid, count, first_ns, last_ns
         FROM loss_ledger
         ORDER BY source, cause, tid LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    Ok(json!({
        "units": summary,
        "breakdown": breakdown,
        "state_slices": state_slices,
        "losses": loss_ledger,
    }))
}

pub(super) fn losses(db: &Connection, limit: usize) -> Result<Value> {
    let limit_sql = bounded_limit(limit)?;
    let ledger = select_result(
        db,
        "SELECT source, cause, tid, count, first_ns, last_ns
         FROM loss_ledger
         ORDER BY source, cause, tid LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let gaps = select_result(
        db,
        "SELECT id, tid, cause, count, first_ns, last_ns
         FROM runtime_gap
         ORDER BY first_ns, id LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    let footers = select_result(
        db,
        "SELECT stream_id, ordinal, tid, lost, memory_emitted
         FROM runtime_loss_footer
         WHERE lost != 0
         ORDER BY stream_id, ordinal LIMIT ?1",
        [limit_sql],
        limit,
    )?;
    Ok(json!({
        "ledger": ledger,
        "gaps": gaps,
        "footers": footers,
    }))
}
