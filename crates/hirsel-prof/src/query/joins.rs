use rusqlite::Connection;
use serde_json::{Value, json};

use super::{bounded_limit, select_result, unsigned};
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

fn request_latency_summary(db: &Connection) -> Result<(Value, bool)> {
    let (Unsigned(requests), Unsigned(boundary), p50, p95, p99) = db.query_row(
        "WITH req AS (
             SELECT id, duration_ns, boundary FROM stage_interval
             WHERE stage = 'request' AND entity_kind = 'request'
         ),
         counts AS (
             SELECT count(*) FILTER (WHERE boundary IS NULL) AS closed,
                    count(*) FILTER (WHERE boundary IS NOT NULL) AS censored
             FROM req
         ),
         ordered AS (
             SELECT duration_ns,
                    row_number() OVER (ORDER BY duration_ns, id) AS rank,
                    count(*) OVER () AS n
             FROM req WHERE boundary IS NULL
         )
         SELECT counts.closed,
                counts.censored,
                CASE WHEN counts.closed > 0
                      AND (50 * (counts.closed + counts.censored) + 99) / 100 <= counts.closed
                     THEN (SELECT duration_ns FROM ordered WHERE rank = (50 * n + 99) / 100) END,
                CASE WHEN counts.closed > 0
                      AND (95 * (counts.closed + counts.censored) + 99) / 100 <= counts.closed
                     THEN (SELECT duration_ns FROM ordered WHERE rank = (95 * n + 99) / 100) END,
                CASE WHEN counts.closed > 0
                      AND (99 * (counts.closed + counts.censored) + 99) / 100 <= counts.closed
                     THEN (SELECT duration_ns FROM ordered WHERE rank = (99 * n + 99) / 100) END
         FROM counts",
        [],
        |row| {
            Ok((
                row.get::<_, Unsigned>(0)?,
                row.get::<_, Unsigned>(1)?,
                row.get::<_, Option<Unsigned>>(2)?,
                row.get::<_, Option<Unsigned>>(3)?,
                row.get::<_, Option<Unsigned>>(4)?,
            ))
        },
    )?;
    let p99_available = p99.is_some();
    Ok((
        json!({
            "requests": unsigned(requests),
            "boundary_requests": unsigned(boundary),
            "p50_ns": p50.map(|Unsigned(v)| unsigned(v)),
            "p95_ns": p95.map(|Unsigned(v)| unsigned(v)),
            "p99_ns": p99.map(|Unsigned(v)| unsigned(v)),
        }),
        p99_available,
    ))
}

pub(super) fn stages(db: &Connection, quality: &Value, limit: usize) -> Result<Value> {
    let limit_sql = bounded_limit(limit)?;
    let (request_latency, p99_available) = request_latency_summary(db)?;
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
    let tail = if p99_available {
        select_result(
            db,
            "SELECT rank, stage, ns, share, requests
             FROM tail_stage
             ORDER BY rank LIMIT ?1",
            [limit_sql],
            limit,
        )?
    } else {
        json!({
            "columns": ["rank", "stage", "ns", "share", "requests"],
            "rows": [],
            "limit": unsigned(limit as u64),
            "returned_rows": 0,
            "truncated": false,
        })
    };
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
        "request_latency": request_latency,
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hirsel_observation_format::{Counter, Edge, Entity, Kind, MarkReason, Stage};
    use hirsel_rt_kernel::prof::testing::Stream;
    use serde_json::{Value, json};

    use crate::observation::Observation;
    use crate::profile::{ProfileWriter, RunMeta};
    use crate::{Query, query};

    fn write_profile(dir: &tempfile::TempDir, name: &str, stream: Stream) -> std::path::PathBuf {
        let raw = dir.path().join(format!("{name}.observations"));
        let path = dir.path().join(format!("{name}.hprof"));
        std::fs::write(&raw, stream.finish()).unwrap();
        let writer = ProfileWriter::create(&path).unwrap();
        Observation::read(&raw)
            .unwrap()
            .store(writer.connection())
            .unwrap();
        writer
            .finish(&RunMeta {
                capture_mode: "run",
                target: "x86_64-unknown-linux-gnu",
                cmdline: "[\"fixture\"]",
                build_id: "",
                image_digest: "",
                symbol_tier: "offsets_only",
                clock: "CLOCK_MONOTONIC",
                primary_event: "cycles",
                primary_unit: "cycles",
                freq_hz: 997,
                fallback_reason: "",
                start_ns: 0,
                duration_ns: 10_000,
                samples_lost: 0,
            })
            .unwrap();
        path
    }

    fn mark(
        stream: &mut Stream,
        tid: u32,
        ts: u64,
        stage: Stage,
        edge: Edge,
        entity: (Entity, u64),
    ) {
        stream.record(
            tid,
            ts,
            Kind::Mark,
            &[
                stage as u64,
                edge as u64,
                entity.0 as u64,
                entity.1,
                1,
                0,
                MarkReason::None as u64,
            ],
        );
    }

    fn link(stream: &mut Stream, ts: u64, member: (Entity, u64), container: (Entity, u64)) {
        stream.record(
            1,
            ts,
            Kind::Link,
            &[member.0 as u64, member.1, container.0 as u64, container.1],
        );
    }

    #[test]
    fn absent_and_censored_request_joins_withhold_p99_while_preserving_stage_stats() {
        let dir = tempfile::tempdir().unwrap();

        let mut absent = Stream::new(64 * 1024);
        for id in 1u64..=10 {
            mark(
                &mut absent,
                1,
                id * 10,
                Stage::HeadQueue,
                Edge::Begin,
                (Entity::Request, id),
            );
            mark(
                &mut absent,
                1,
                id * 10 + 5,
                Stage::HeadQueue,
                Edge::End,
                (Entity::Request, id),
            );
            link(
                &mut absent,
                id * 10 + 5,
                (Entity::Request, id),
                (Entity::Batch, 1),
            );
        }
        mark(
            &mut absent,
            2,
            120,
            Stage::Cut,
            Edge::Begin,
            (Entity::Group, 2),
        );
        mark(
            &mut absent,
            2,
            150,
            Stage::Cut,
            Edge::End,
            (Entity::Group, 2),
        );
        link(&mut absent, 150, (Entity::Batch, 1), (Entity::Group, 2));
        mark(
            &mut absent,
            3,
            160,
            Stage::LogSync,
            Edge::Begin,
            (Entity::Sync, 3),
        );
        mark(
            &mut absent,
            3,
            210,
            Stage::LogSync,
            Edge::End,
            (Entity::Sync, 3),
        );
        link(&mut absent, 210, (Entity::Group, 2), (Entity::Sync, 3));
        absent.record(
            2,
            150,
            Kind::Counter,
            &[Counter::CutEvents as u64, Entity::Group as u64, 2, 1],
        );
        absent.record(
            3,
            210,
            Kind::Counter,
            &[Counter::Syncs as u64, Entity::Sync as u64, 3, 1],
        );

        let absent_path = write_profile(&dir, "absent-request", absent);
        let stages = query(&absent_path, Query::Stages, 20).unwrap();
        assert_eq!(
            stages.result["request_latency"],
            json!({
                "requests": 0,
                "boundary_requests": 0,
                "p50_ns": null,
                "p95_ns": null,
                "p99_ns": null,
            })
        );
        assert_eq!(stages.result["tail_stages"]["rows"], json!([]));
        for row in stages.result["counters"]["rows"].as_array().unwrap() {
            assert_eq!(
                row[3],
                Value::Null,
                "counter per_request must be NULL: {row}"
            );
        }
        let durations = stages.result["durations"]["rows"].as_array().unwrap();
        assert!(!durations.iter().any(|row| row[0] == "request"));
        assert!(durations.iter().any(|row| row[0] == "cut" && row[9] == 30));
        assert!(
            durations
                .iter()
                .any(|row| row[0] == "log_sync" && row[9] == 50)
        );

        let sql = |path: &std::path::Path, statement: &str| {
            query(
                path,
                Query::Sql {
                    statement,
                    timeout: Duration::from_secs(5),
                },
                50,
            )
            .unwrap()
            .result["rows"]
                .clone()
        };
        assert_eq!(
            sql(&absent_path, "SELECT * FROM request_latency"),
            json!([])
        );
        assert_eq!(sql(&absent_path, "SELECT * FROM tail_stage"), json!([]));
        assert_eq!(
            sql(
                &absent_path,
                "SELECT max(CASE WHEN rank = (99 * requests + 99) / 100 THEN duration_ns END) FROM request_latency"
            ),
            json!([[null]])
        );

        let mut censored = Stream::new(64 * 1024);
        for id in 1u64..=99 {
            mark(
                &mut censored,
                1,
                id * 100,
                Stage::Request,
                Edge::Begin,
                (Entity::Request, id),
            );
            mark(
                &mut censored,
                1,
                id * 100 + id,
                Stage::Request,
                Edge::End,
                (Entity::Request, id),
            );
            link(
                &mut censored,
                id * 100,
                (Entity::Request, id),
                (Entity::Sync, id),
            );
            mark(
                &mut censored,
                2,
                id * 100,
                Stage::LogSync,
                Edge::Begin,
                (Entity::Sync, id),
            );
            mark(
                &mut censored,
                2,
                id * 100 + id,
                Stage::LogSync,
                Edge::End,
                (Entity::Sync, id),
            );
        }
        for id in 100u64..=101 {
            mark(
                &mut censored,
                1,
                id * 100,
                Stage::Request,
                Edge::Begin,
                (Entity::Request, id),
            );
        }
        let censored_path = write_profile(&dir, "censored-request", censored);
        let censored_stages = query(&censored_path, Query::Stages, 20).unwrap();
        assert_eq!(censored_stages.result["request_latency"]["requests"], 99);
        assert_eq!(
            censored_stages.result["request_latency"]["boundary_requests"],
            2
        );
        assert_eq!(censored_stages.result["request_latency"]["p50_ns"], 50);
        assert_eq!(censored_stages.result["request_latency"]["p95_ns"], 95);
        assert_eq!(
            censored_stages.result["request_latency"]["p99_ns"],
            Value::Null
        );
        assert_eq!(censored_stages.result["tail_stages"]["rows"], json!([]));
        assert_eq!(
            sql(
                &censored_path,
                "SELECT intervals, boundary_intervals, p50_ns, p95_ns, p99_ns
                 FROM stage_duration WHERE stage = 'request' AND entity_kind = 'request'"
            ),
            json!([[99, 2, 50, 95, null]])
        );
        assert_eq!(sql(&censored_path, "SELECT * FROM tail_stage"), json!([]));

        let mut complete = Stream::new(64 * 1024);
        for id in 1u64..=40 {
            mark(
                &mut complete,
                1,
                1000,
                Stage::Request,
                Edge::Begin,
                (Entity::Request, id),
            );
            mark(
                &mut complete,
                1,
                1000 + id * 10,
                Stage::Request,
                Edge::End,
                (Entity::Request, id),
            );
            link(
                &mut complete,
                1000,
                (Entity::Request, id),
                (Entity::Sync, 1),
            );
        }
        mark(
            &mut complete,
            2,
            1000,
            Stage::LogSync,
            Edge::Begin,
            (Entity::Sync, 1),
        );
        mark(
            &mut complete,
            2,
            1100,
            Stage::LogSync,
            Edge::End,
            (Entity::Sync, 1),
        );
        let complete_path = write_profile(&dir, "complete-request", complete);
        let complete_stages = query(&complete_path, Query::Stages, 20).unwrap();
        assert_eq!(
            complete_stages.result["request_latency"],
            json!({
                "requests": 40,
                "boundary_requests": 0,
                "p50_ns": 200,
                "p95_ns": 380,
                "p99_ns": 400,
            })
        );
        assert!(
            !complete_stages.result["tail_stages"]["rows"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
