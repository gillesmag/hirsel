use hirsel_observation_format::{
    Edge, Entity, GapCause, HEADER_BYTES, Kind, MarkReason, Stage, UnitCause, UnitState,
};
use hirsel_rt_kernel::prof::testing::Stream;
use rusqlite::types::ValueRef;

use crate::observation::Observation;
use crate::profile::ProfileWriter;

const MARK_BYTES: usize = HEADER_BYTES + 7 * 8;

struct Capture {
    _dir: tempfile::TempDir,
    profile: ProfileWriter,
}

impl Capture {
    fn import(stream: Stream) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.observations");
        std::fs::write(&path, stream.finish()).unwrap();
        let profile = ProfileWriter::create(&dir.path().join("run.hprof")).unwrap();
        Observation::read(&path)
            .unwrap()
            .store(profile.connection())
            .unwrap();
        Self { _dir: dir, profile }
    }

    fn rows(&self, sql: &str) -> Vec<String> {
        let db = self.profile.connection();
        let mut statement = db.prepare(sql).unwrap();
        let columns = statement.column_count();
        statement
            .query_map([], |row| {
                (0..columns)
                    .map(|i| {
                        Ok(match row.get_ref(i)? {
                            ValueRef::Null => "-".to_owned(),
                            ValueRef::Integer(v) => v.to_string(),
                            ValueRef::Real(v) => format!("{v}"),
                            ValueRef::Text(v) => String::from_utf8_lossy(v).into_owned(),
                            ValueRef::Blob(_) => "blob".to_owned(),
                        })
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map(|cells| cells.join("|"))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }
}

fn mark(s: &mut Stream, tid: u32, ts: u64, stage: Stage, edge: Edge, (entity, id): (Entity, u64)) {
    marked(s, tid, ts, stage, edge, (entity, id), 1, MarkReason::None);
}

#[expect(clippy::too_many_arguments, reason = "one record's fields")]
fn marked(
    s: &mut Stream,
    tid: u32,
    ts: u64,
    stage: Stage,
    edge: Edge,
    (entity, id): (Entity, u64),
    width: u64,
    reason: MarkReason,
) {
    let words = [
        stage as u64,
        edge as u64,
        entity as u64,
        id,
        width,
        0,
        reason as u64,
    ];
    s.record(tid, ts, Kind::Mark, &words);
}

fn interval(
    s: &mut Stream,
    tids: (u32, u32),
    span: (u64, u64),
    stage: Stage,
    entity: (Entity, u64),
) {
    mark(s, tids.0, span.0, stage, Edge::Begin, entity);
    mark(s, tids.1, span.1, stage, Edge::End, entity);
}

fn link(s: &mut Stream, ts: u64, member: (Entity, u64), container: (Entity, u64)) {
    let words = [member.0 as u64, member.1, container.0 as u64, container.1];
    s.record(1, ts, Kind::Link, &words);
}

fn unit(
    s: &mut Stream,
    tid: u32,
    ts: u64,
    unit: u64,
    state: UnitState,
    cause: UnitCause,
    pending: u64,
) {
    s.record(
        tid,
        ts,
        Kind::UnitState,
        &[unit, state as u64, cause as u64, pending],
    );
}

fn request(id: u64) -> (Entity, u64) {
    (Entity::Request, id)
}

#[test]
fn a_unit_and_its_interval_follow_the_work_across_workers() {
    let mut s = Stream::new(64 * 1024);
    unit(&mut s, 1, 100, 7, UnitState::Running, UnitCause::None, 0);
    unit(&mut s, 1, 130, 7, UnitState::Blocked, UnitCause::Wake, 0);
    unit(&mut s, 3, 200, 7, UnitState::Runnable, UnitCause::None, 0);
    unit(&mut s, 2, 210, 7, UnitState::Running, UnitCause::None, 0);
    unit(&mut s, 2, 260, 7, UnitState::Ended, UnitCause::None, 0);
    interval(
        &mut s,
        (1, 2),
        (100, 250),
        Stage::HeadRun,
        (Entity::Unit, 7),
    );
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows(
            "SELECT state, cause, slices, ns, open_slices FROM unit_state_breakdown ORDER BY state"
        ),
        [
            "blocked|wake|1|70|0",
            "runnable|-|1|10|0",
            "running|-|2|80|0"
        ],
    );
    assert_eq!(
        capture.rows("SELECT begin_tid, end_tid, duration_ns, boundary FROM stage_interval"),
        ["1|2|150|-"],
    );
}

/// A Unit's cumulative `(ns, entries)` in one state as of `ts`.
fn unit_time(
    s: &mut Stream,
    (tid, ts): (u32, u64),
    unit: u64,
    (state, cause): (UnitState, UnitCause),
    (ns, entries): (u64, u64),
) {
    s.record(
        tid,
        ts,
        Kind::UnitTime,
        &[unit, state as u64, cause as u64, ns, entries],
    );
}

const RUNNING: (UnitState, UnitCause) = (UnitState::Running, UnitCause::None);
const RUNNABLE: (UnitState, UnitCause) = (UnitState::Runnable, UnitCause::None);

/// Totals are cumulative: the later worker's record replaces the earlier
/// one, so the 30 ns already reported on worker 1 is not counted twice.
#[test]
fn unit_time_keeps_the_latest_total_across_workers() {
    let mut s = Stream::new(64 * 1024);
    let wake = (UnitState::Blocked, UnitCause::Wake);
    unit_time(&mut s, (1, 130), 7, RUNNING, (30, 1));
    unit_time(&mut s, (1, 130), 7, wake, (0, 1));
    unit_time(&mut s, (2, 260), 7, RUNNING, (80, 2));
    unit_time(&mut s, (2, 260), 7, RUNNABLE, (10, 1));
    unit_time(&mut s, (2, 260), 7, wake, (70, 1));
    let ended = (UnitState::Ended, UnitCause::None);
    unit_time(&mut s, (2, 260), 7, ended, (0, 1));
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows(
            "SELECT state, cause, entries, ns, share, ended FROM unit_time_breakdown ORDER BY state"
        ),
        [
            "blocked|wake|1|70|0.4375|1",
            "runnable|-|1|10|0.0625|1",
            "running|-|2|80|0.5|1"
        ],
    );
    assert!(capture.rows("SELECT source FROM loss_ledger").is_empty());
}

/// Unit 3 never ends: it keeps its last reported totals, and the time after
/// its last record is unknown, so the ledger names it open from that record.
#[test]
fn a_unit_live_at_the_end_keeps_its_last_totals_and_is_ledgered_open() {
    let mut s = Stream::new(64 * 1024);
    let timer = (UnitState::Blocked, UnitCause::Timer);
    unit_time(&mut s, (1, 200), 3, RUNNING, (50, 1));
    unit_time(&mut s, (1, 200), 3, timer, (100, 1));
    unit_time(&mut s, (2, 300), 4, RUNNING, (5, 1));
    let ended = (UnitState::Ended, UnitCause::None);
    unit_time(&mut s, (2, 300), 4, ended, (0, 1));
    unit_time(&mut s, (2, 400), 3, RUNNING, (60, 2));
    unit_time(&mut s, (2, 400), 3, timer, (100, 1));
    unit_time(&mut s, (2, 400), 3, RUNNABLE, (40, 2));
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows(
            "SELECT unit_id, state, cause, entries, ns, ended FROM unit_time_breakdown ORDER BY unit_id, state"
        ),
        [
            "3|blocked|timer|1|100|0",
            "3|runnable|-|2|40|0",
            "3|running|-|2|60|0",
            "4|running|-|1|5|1"
        ],
    );
    assert_eq!(
        capture.rows("SELECT source, cause, tid, count, first_ns, last_ns FROM loss_ledger"),
        ["unit_time|open|-|1|400|400"]
    );
}

/// One sync makes 40 requests in two journal groups durable. Each request's
/// latency includes the whole sync; the stage budget counts it once.
#[test]
fn one_sync_releasing_many_requests_is_one_wait_in_the_budget() {
    let mut s = Stream::new(64 * 1024);
    for id in 1..=40 {
        interval(&mut s, (1, 1), (id, 400), Stage::Request, request(id));
        link(
            &mut s,
            id,
            request(id),
            (Entity::Group, if id <= 20 { 5 } else { 6 }),
        );
    }
    interval(&mut s, (2, 2), (50, 150), Stage::Store, (Entity::Group, 5));
    interval(&mut s, (2, 2), (60, 160), Stage::Store, (Entity::Group, 6));
    link(&mut s, 160, (Entity::Group, 5), (Entity::Sync, 9));
    link(&mut s, 160, (Entity::Group, 6), (Entity::Sync, 9));
    marked(
        &mut s,
        3,
        200,
        Stage::LogSync,
        Edge::Begin,
        (Entity::Sync, 9),
        0,
        MarkReason::None,
    );
    marked(
        &mut s,
        3,
        300,
        Stage::LogSync,
        Edge::End,
        (Entity::Sync, 9),
        40,
        MarkReason::Commit,
    );
    link(&mut s, 300, (Entity::Sync, 9), (Entity::DurablePrefix, 3));
    interval(
        &mut s,
        (3, 1),
        (300, 310),
        Stage::DurableRelease,
        (Entity::DurablePrefix, 3),
    );
    s.record(3, 300, Kind::Counter, &[10, Entity::Sync as u64, 9, 1]);
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows("SELECT rank, stage, busy_ns, intervals, items, per_item_ns FROM stage_limit"),
        [
            "1|store|110|2|2|55",
            "2|log_sync|100|1|40|2.5",
            "3|durable_release|10|1|1|10",
        ],
    );
    assert_eq!(
        capture.rows(
            "SELECT stage, sum(duration_ns), count(DISTINCT request_id) FROM request_stage_span
             WHERE stage = 'log_sync'"
        ),
        ["log_sync|4000|40"],
    );
    assert_eq!(
        capture.rows(
            "SELECT stage, start_ns, end_ns FROM request_stage_span WHERE request_id = 21 ORDER BY start_ns"
        ),
        [
            "unattributed|21|60",
            "store|60|160",
            "unattributed|160|200",
            "log_sync|200|300",
            "durable_release|300|310",
            "unattributed|310|400",
        ],
    );
    // Nearest-rank p99 of 40 latencies is the slowest one, request 1.
    assert_eq!(
        capture.rows("SELECT rank, stage, ns, requests FROM tail_stage"),
        [
            "1|unattributed|189|1",
            "2|log_sync|100|1",
            "3|store|100|1",
            "4|durable_release|10|1",
        ],
    );
    assert_eq!(
        capture.rows("SELECT counter, total, per_request FROM counter_rate"),
        ["syncs|1|0.025"],
    );
}

/// The gap between the log issue and a late sync has no interval: it stays
/// unattributed rather than being charged to either neighbour.
#[test]
fn a_delayed_sync_leaves_its_wait_unattributed() {
    let mut s = Stream::new(64 * 1024);
    interval(&mut s, (1, 1), (90, 460), Stage::Request, request(1));
    link(&mut s, 90, request(1), (Entity::Group, 5));
    interval(&mut s, (2, 2), (100, 110), Stage::Seal, (Entity::Group, 5));
    interval(
        &mut s,
        (2, 2),
        (110, 120),
        Stage::LogIssue,
        (Entity::Group, 5),
    );
    link(&mut s, 120, (Entity::Group, 5), (Entity::Sync, 2));
    interval(
        &mut s,
        (3, 3),
        (400, 450),
        Stage::LogSync,
        (Entity::Sync, 2),
    );
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows("SELECT stage, duration_ns FROM request_stage_span ORDER BY start_ns"),
        [
            "unattributed|10",
            "seal|10",
            "log_issue|10",
            "unattributed|280",
            "log_sync|50",
            "unattributed|10"
        ],
    );
}

#[test]
fn work_arriving_for_a_blocked_unit_without_a_wake_is_pending_time() {
    let mut s = Stream::new(64 * 1024);
    unit(&mut s, 1, 100, 3, UnitState::Blocked, UnitCause::Wake, 0);
    unit(&mut s, 2, 150, 3, UnitState::Blocked, UnitCause::Wake, 1);
    unit(&mut s, 2, 400, 3, UnitState::Runnable, UnitCause::None, 1);
    unit(&mut s, 1, 410, 3, UnitState::Running, UnitCause::None, 0);
    unit(&mut s, 1, 420, 3, UnitState::Idle, UnitCause::None, 0);
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows("SELECT state, slices, ns, pending_ns, open_slices FROM unit_state_breakdown ORDER BY state"),
        ["blocked|2|300|250|0", "idle|1|-|0|1", "runnable|1|10|10|0", "running|1|10|0|0"],
    );
    assert_eq!(
        capture.rows("SELECT source, cause, tid, count FROM loss_ledger"),
        ["unit|open|1|1"]
    );
}

/// Output for a reply runs on another worker past the reply's request. The
/// request is charged only its overlap; the stage keeps the whole interval.
#[test]
fn async_output_is_clipped_to_its_request() {
    let mut s = Stream::new(64 * 1024);
    interval(&mut s, (1, 1), (0, 100), Stage::Request, request(1));
    link(&mut s, 0, (Entity::Reply, 8), request(1));
    interval(&mut s, (2, 2), (80, 180), Stage::Output, (Entity::Reply, 8));
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows("SELECT stage, start_ns, end_ns FROM request_stage_span ORDER BY start_ns"),
        ["unattributed|0|80", "output|80|100"],
    );
    assert_eq!(
        capture.rows("SELECT stage, busy_ns FROM stage_busy WHERE stage = 'output'"),
        ["output|100"]
    );
}

#[test]
fn a_rolled_back_group_and_its_retry_stay_separate_intervals() {
    let mut s = Stream::new(64 * 1024);
    interval(&mut s, (1, 1), (0, 300), Stage::Request, request(1));
    link(&mut s, 0, request(1), (Entity::Group, 5));
    link(&mut s, 100, request(1), (Entity::Group, 6));
    mark(&mut s, 2, 10, Stage::Store, Edge::Begin, (Entity::Group, 5));
    marked(
        &mut s,
        2,
        100,
        Stage::Store,
        Edge::End,
        (Entity::Group, 5),
        1,
        MarkReason::Rollback,
    );
    mark(
        &mut s,
        2,
        120,
        Stage::Store,
        Edge::Begin,
        (Entity::Group, 6),
    );
    marked(
        &mut s,
        2,
        200,
        Stage::Store,
        Edge::End,
        (Entity::Group, 6),
        1,
        MarkReason::Commit,
    );
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows(
            "SELECT p.stage, p.duration_ns, i.entity_id, i.reason FROM request_stage_span p
             LEFT JOIN stage_interval i ON i.id = p.interval_id ORDER BY p.start_ns"
        ),
        [
            "unattributed|10|-|-",
            "store|90|5|rollback",
            "unattributed|20|-|-",
            "store|80|6|commit",
            "unattributed|100|-|-",
        ],
    );
}

/// Two chunks of two marks each: with the drain idle, the fifth and sixth
/// marks are dropped. The ledger stores that gap with its times before the
/// next stored record. After one drain the tenth mark is dropped again and
/// the writer retires before it can store that gap: the footer keeps it.
/// Batch 99 spans the lost window, so its duration is unknown.
#[test]
fn ring_overflow_is_ledgered_with_its_times() {
    let mut s = Stream::new(2 * MARK_BYTES);
    for ts in 1..=10 {
        if ts == 7 {
            s.drain();
        }
        let (edge, entity) = match ts {
            1 => (Edge::Begin, (Entity::Batch, 99)),
            7 => (Edge::End, (Entity::Batch, 99)),
            _ => (Edge::Point, request(ts)),
        };
        mark(&mut s, 4, ts * 10, Stage::Serve, edge, entity);
    }
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows("SELECT tid, cause, count, first_ns, last_ns FROM runtime_gap"),
        [format!("4|{}|2|50|60", GapCause::Lost.name())],
    );
    assert_eq!(
        capture.rows(
            "SELECT group_concat(entity_id) FROM (SELECT entity_id FROM stage_interval ORDER BY id)"
        ),
        ["99,2,3,4,8,9"],
    );
    assert_eq!(
        capture.rows(
            "SELECT start_ns, end_ns, duration_ns, boundary FROM stage_interval WHERE entity_id = 99"
        ),
        ["10|70|-|gap"],
    );
    assert_eq!(
        capture.rows("SELECT source, cause, count FROM loss_ledger ORDER BY source, cause"),
        ["footer|unlocated|1", "interval|gap|1", "writer|lost|2"],
    );
}

/// Records emitted while the worker's writer is in use, as from an
/// allocation hook inside it, are dropped and ledgered as omitted ahead of
/// the next stored record instead of aborting the worker.
#[test]
fn records_emitted_while_the_writer_is_in_use_are_ledgered() {
    use hirsel_rt_kernel::prof::{Callback, Phase, testing::while_writing};
    use hirsel_rt_kernel::prof_join::{Counter, count};
    let sync = |value| count(Counter::Syncs, (Entity::Sync, 1), value);
    let mut s = Stream::new(64 * 1024);
    s.on_this_thread(4, || {
        sync(23);
        while_writing(|| {
            sync(29);
            drop(Callback::begin(7, Phase::Wait));
            sync(31);
        });
        sync(37);
    });
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows(
            "SELECT group_concat(value) FROM (SELECT value FROM runtime_counter ORDER BY id)"
        ),
        ["23,37"],
    );
    assert_eq!(
        capture.rows("SELECT source, cause, tid, count FROM loss_ledger"),
        ["writer|omitted|4|3"],
    );
}

#[test]
fn partial_intervals_have_no_duration_and_are_ledgered() {
    let mut s = Stream::new(64 * 1024);
    mark(&mut s, 1, 10, Stage::Cut, Edge::End, (Entity::Batch, 1));
    mark(&mut s, 1, 20, Stage::Cut, Edge::Begin, (Entity::Batch, 2));
    mark(&mut s, 1, 30, Stage::Cut, Edge::Begin, (Entity::Batch, 2));
    mark(&mut s, 1, 40, Stage::Cut, Edge::End, (Entity::Batch, 2));
    mark(&mut s, 1, 50, Stage::Cut, Edge::Begin, (Entity::Batch, 3));
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows("SELECT entity_id, start_ns, end_ns, duration_ns, boundary FROM stage_interval ORDER BY id"),
        ["1|-|10|-|missing_begin", "2|20|-|-|reopened", "2|30|40|10|-", "3|50|-|-|open"],
    );
    assert_eq!(
        capture.rows("SELECT busy_ns, intervals FROM stage_busy"),
        ["10|1"]
    );
    assert_eq!(
        capture.rows("SELECT cause, count FROM loss_ledger ORDER BY cause"),
        ["missing_begin|1", "open|1", "reopened|1"],
    );
}

/// An end stamped before its begin on another worker cannot form an
/// interval. A migrated interval in order keeps both workers.
#[test]
fn clock_skew_never_forms_a_negative_interval() {
    let mut s = Stream::new(64 * 1024);
    mark(
        &mut s,
        1,
        200,
        Stage::HeadRun,
        Edge::Begin,
        (Entity::Unit, 1),
    );
    mark(&mut s, 2, 150, Stage::HeadRun, Edge::End, (Entity::Unit, 1));
    interval(
        &mut s,
        (1, 2),
        (300, 320),
        Stage::HeadRun,
        (Entity::Unit, 2),
    );
    let capture = Capture::import(s);
    assert_eq!(
        capture.rows(
            "SELECT entity_id, begin_tid, end_tid, duration_ns, boundary FROM stage_interval ORDER BY id"
        ),
        ["1|-|2|-|missing_begin", "1|1|-|-|open", "2|1|2|20|-"],
    );
    assert_eq!(capture.rows("SELECT busy_ns FROM stage_busy"), ["20"]);
}

#[test]
fn join_records_refuse_codes_outside_their_vocabulary() {
    for (kind, words, message) in [
        (
            Kind::Mark,
            vec![20, 0, 1, 1, 1, 0, 0],
            "invalid observed stage 20",
        ),
        (Kind::Link, vec![9, 1, 1, 1], "invalid observed entity 9"),
        (
            Kind::UnitState,
            vec![1, 6, 0, 0],
            "invalid observed unit state 6",
        ),
        (
            Kind::UnitTime,
            vec![1, UnitState::Idle as u64, 0, 0, 0],
            "invalid observed unit time state idle",
        ),
        (Kind::Gap, vec![3, 1, 0, 0], "invalid observed gap cause 3"),
        (
            Kind::Counter,
            vec![1, 1, 1],
            "invalid runtime observation payload for kind 27",
        ),
    ] {
        let mut s = Stream::new(64 * 1024);
        s.record(1, 1, kind, &words);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.observations");
        std::fs::write(&path, s.finish()).unwrap();
        let error = Observation::read(&path).err().map(|e| e.to_string());
        assert_eq!(error.as_deref(), Some(message));
    }
}
