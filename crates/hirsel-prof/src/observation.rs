//! Reconstruct runtime observations by monotonic time. Producers drain
//! independently, so the file's chunk order is not a scheduling order.
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use hirsel_observation_format::{HEADER_BYTES, Kind, MAGIC, payload_bytes};
use rusqlite::{Connection, params};

use crate::joins::{JoinRecord, Joins};
use crate::memory::{MemoryEvent, MemoryImport};
use crate::profile::{Result, Timestamp, Unsigned};
use crate::record::parse_mappings;

mod runs;
use runs::{DEFAULT_MAX_FANIN, DEFAULT_RUN_BUDGET_BYTES, RunWriter, SortedRuns};

type Task = (u64, u64);

pub(crate) enum RecordKind {
    Task {
        task: Task,
        parent: Task,
    },
    State {
        task: Task,
        state: &'static str,
        reason: Option<&'static str>,
        object: u64,
    },
    /// A worker index beyond the signed range is a thread outside the pool.
    DispatchBegin {
        task: Task,
        worker: Option<i64>,
    },
    DispatchEnd {
        task: Task,
        worker: Option<i64>,
    },
    Wake {
        task: Task,
        source: &'static str,
        from: Task,
        object: u64,
    },
    HostBegin {
        task: Task,
        site: u64,
    },
    HostEnd {
        task: Task,
        site: u64,
    },
    IoBegin {
        token: u64,
        task: Task,
        operation: u8,
        site: u64,
    },
    IoCallback {
        token: u64,
        phase: usize,
        elapsed: u64,
    },
    IoPending {
        token: u64,
        elapsed: u64,
    },
    IoEnd {
        token: u64,
        bytes: u64,
        tag: u8,
        code: u32,
        status: u8,
    },
    Mapping(Vec<u8>),
    CpuSample {
        tid: u32,
        period: u64,
        truncated: bool,
        pcs: Vec<u64>,
    },
    /// The loaded-code frames of the sample before it on the same thread: each
    /// frame's index in the sample's addresses, its offset in its image's text
    /// and the first 16 bytes of the image's module digest (PACK-9).
    CodeFrames {
        tid: u32,
        frames: Vec<(u32, u32, [u8; 16])>,
    },
    Memory {
        event: MemoryEvent,
        stack: Vec<u8>,
    },
    Join(JoinRecord),
    End,
    Loss {
        lost: u64,
        memory_emitted: u64,
    },
}

impl RecordKind {
    fn decode_parts(
        wire: u16,
        words: &[u64],
        bytes_len: usize,
        bytes: Option<Vec<u8>>,
    ) -> Result<Self> {
        let kind = Kind::from_wire(wire)
            .ok_or_else(|| format!("unassigned runtime observation kind {wire} in HIRSOBS4"))?;
        let bytes_empty = bytes_len == 0;
        if bytes_empty && let Some(join) = JoinRecord::decode(kind, words)? {
            return Ok(Self::Join(join));
        }
        let record = match (kind, words, bytes_empty) {
            (Kind::Task, &[unit, task, parent_unit, parent_task], true) => Self::Task {
                task: (unit, task),
                parent: (parent_unit, parent_task),
            },
            (Kind::State, &[unit, task, state, reason, object], true) => {
                const STATES: &[&str] = &["ready", "running", "waiting", "provider", "ended"];
                const REASONS: &[Option<&str>] = &[
                    None,
                    Some("channel_recv"),
                    Some("channel_send"),
                    Some("join"),
                    Some("timer"),
                    Some("provider_io"),
                    Some("step_slice"),
                ];
                Self::State {
                    task: (unit, task),
                    state: STATES
                        .get(usize::try_from(state)?)
                        .ok_or("invalid observed task state")?,
                    reason: *REASONS
                        .get(usize::try_from(reason)?)
                        .ok_or("invalid observed wait reason")?,
                    object,
                }
            }
            (Kind::DispatchBegin, &[unit, task, worker], true) => Self::DispatchBegin {
                task: (unit, task),
                worker: i64::try_from(worker).ok(),
            },
            (Kind::DispatchEnd, &[unit, task, worker], true) => Self::DispatchEnd {
                task: (unit, task),
                worker: i64::try_from(worker).ok(),
            },
            (Kind::Wake, &[unit, task, source, source_unit, source_task, object], true) => {
                const SOURCES: &[&str] = &["", "task", "timer", "net", "cancel", "unknown"];
                Self::Wake {
                    task: (unit, task),
                    source: SOURCES
                        .get(usize::try_from(source)?)
                        .filter(|s| !s.is_empty())
                        .ok_or("invalid observed wake source")?,
                    from: (source_unit, source_task),
                    object,
                }
            }
            (Kind::HostBegin, &[unit, task, site], true) => Self::HostBegin {
                task: (unit, task),
                site,
            },
            (Kind::HostEnd, &[unit, task, site], true) => Self::HostEnd {
                task: (unit, task),
                site,
            },
            (Kind::IoBegin, &[token, unit, task, operation, site], true) => Self::IoBegin {
                token,
                task: (unit, task),
                operation: u8::try_from(operation)?,
                site,
            },
            (Kind::IoCallback, &[token, phase @ 1..=5, elapsed], true) => Self::IoCallback {
                token,
                phase: (phase - 1) as usize,
                elapsed,
            },
            (Kind::IoCallback, &[_, _, _], true) => {
                return Err("invalid observed callback phase".into());
            }
            (Kind::IoPending, &[token, elapsed], true) => Self::IoPending { token, elapsed },
            (Kind::IoEnd, &[token, bytes, tag, code, status], true) => Self::IoEnd {
                token,
                bytes,
                tag: u8::try_from(tag)?,
                code: u32::try_from(code)?,
                status: u8::try_from(status)?,
            },
            (Kind::Mapping, [], _) => Self::Mapping(bytes.unwrap_or_default()),
            (Kind::CpuSample, &[tid, period, flags @ 0..=1, ref pcs @ ..], true)
                if !pcs.is_empty() =>
            {
                Self::CpuSample {
                    tid: u32::try_from(tid)?,
                    period,
                    truncated: flags == 1,
                    pcs: pcs.to_vec(),
                }
            }
            (Kind::CodeFrames, &[tid, ref frames @ ..], true)
                if !frames.is_empty() && frames.len().is_multiple_of(4) =>
            {
                Self::CodeFrames {
                    tid: u32::try_from(tid)?,
                    frames: frames
                        .chunks_exact(4)
                        .map(|frame| {
                            let mut digest = [0; 16];
                            digest[..8].copy_from_slice(&frame[2].to_le_bytes());
                            digest[8..].copy_from_slice(&frame[3].to_le_bytes());
                            Ok((u32::try_from(frame[0])?, u32::try_from(frame[1])?, digest))
                        })
                        .collect::<Result<_>>()?,
                }
            }
            (
                Kind::Alloc
                | Kind::Peak
                | Kind::BudgetScope
                | Kind::ScopeStack
                | Kind::MemoryMeta
                | Kind::SlackMember,
                _,
                _,
            )
            | (Kind::ResidentSnapshot | Kind::ResidentMember, _, true) => Self::Memory {
                event: MemoryEvent::decode(kind, words)?,
                stack: bytes.unwrap_or_default(),
            },
            (Kind::End, [], true) => Self::End,
            (Kind::Loss, &[lost, memory_emitted], true) => Self::Loss {
                lost,
                memory_emitted,
            },
            (Kind::End | Kind::Loss, _, _) => {
                return Err("invalid runtime observation footer".into());
            }
            (
                Kind::Task
                | Kind::State
                | Kind::DispatchBegin
                | Kind::DispatchEnd
                | Kind::Wake
                | Kind::HostBegin
                | Kind::HostEnd
                | Kind::IoBegin
                | Kind::IoCallback
                | Kind::IoPending
                | Kind::IoEnd
                | Kind::Mapping
                | Kind::CpuSample
                | Kind::CodeFrames
                | Kind::ResidentSnapshot
                | Kind::ResidentMember
                | Kind::Mark
                | Kind::Link
                | Kind::UnitState
                | Kind::Counter
                | Kind::Gap
                | Kind::UnitTime,
                _,
                _,
            ) => {
                return Err(format!("invalid runtime observation payload for kind {wire}").into());
            }
        };
        Ok(record)
    }
}

pub(crate) struct Record {
    pub ts: u64,
    pub tid: u32,
    pub kind: RecordKind,
}

struct LossFooter {
    tid: u32,
    lost: u64,
    memory_emitted: u64,
}

pub(crate) struct ImportOptions {
    pub seed_mappings: bool,
    pub runtime_samples: bool,
    pub memory: Option<(crate::MemMode, bool, hirsel_core_ids::prof_settings::Memory)>,
    pub store_runtime: bool,
}

pub(crate) struct Observation {
    runs: SortedRuns,
    loss_footers: Vec<LossFooter>,
    runtime_events: u64,
    has_mappings: bool,
    pub lost: u64,
    pub memory_emitted: u64,
    pub complete: bool,
}

impl Observation {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        Self::read_with_budget(path, DEFAULT_RUN_BUDGET_BYTES, DEFAULT_MAX_FANIN)
    }

    pub(crate) fn read_with_budget(
        path: &Path,
        budget_bytes: usize,
        max_fanin: usize,
    ) -> Result<Self> {
        let mut file = BufReader::with_capacity(64 * 1024, File::open(path)?);
        let mut magic = [0; 8];
        file.read_exact(&mut magic)?;
        if magic != MAGIC {
            return Err("invalid runtime observation header".into());
        }
        let mut writer = RunWriter::new(budget_bytes, max_fanin);
        let mut loss_footers = Vec::new();
        let mut runtime_events = 0u64;
        let mut has_mappings = false;
        let mut lost = 0u64;
        let mut memory_emitted = 0u64;
        let mut complete = false;
        let mut seq = 0u64;
        let mut header = [0u8; HEADER_BYTES];
        let mut payload = Vec::new();
        let mut words_buf = Vec::new();
        loop {
            if !read_record_part(&mut file, &mut header)? {
                break;
            }
            let ts = u64::from_le_bytes(header[..8].try_into()?);
            let tid = u32::from_le_bytes(header[8..12].try_into()?);
            let kind = u16::from_le_bytes(header[12..14].try_into()?);
            let words_len = usize::from(u16::from_le_bytes(header[14..16].try_into()?));
            let bytes_len = u32::from_le_bytes(header[16..20].try_into()?) as usize;
            let size = payload_bytes(words_len, bytes_len)
                .ok_or("invalid runtime observation record length")?;
            payload.resize(size, 0);
            if !read_record_part(&mut file, &mut payload)? {
                break;
            }
            decode_words(&payload[..words_len * 8], &mut words_buf);
            match RecordKind::decode_parts(kind, &words_buf, bytes_len, None)? {
                RecordKind::End => {
                    if file.read(&mut [0])? != 0 {
                        return Err("data after runtime observation end".into());
                    }
                    complete = true;
                    break;
                }
                RecordKind::Loss {
                    lost: worker_lost,
                    memory_emitted: worker_mem,
                } => {
                    lost = lost
                        .checked_add(worker_lost)
                        .ok_or("runtime loss count overflows")?;
                    memory_emitted = memory_emitted
                        .checked_add(worker_mem)
                        .ok_or("runtime memory record count overflows")?;
                    loss_footers.push(LossFooter {
                        tid,
                        lost: worker_lost,
                        memory_emitted: worker_mem,
                    });
                }
                decoded => {
                    has_mappings |= matches!(decoded, RecordKind::Mapping(_));
                    if !matches!(
                        decoded,
                        RecordKind::Mapping(_)
                            | RecordKind::CpuSample { .. }
                            | RecordKind::CodeFrames { .. }
                    ) {
                        runtime_events += 1;
                    }
                    writer.push(ts, seq, &header, &payload)?;
                    seq += 1;
                }
            }
        }
        Ok(Self {
            runs: writer.finish()?,
            loss_footers,
            runtime_events,
            has_mappings,
            lost,
            memory_emitted,
            complete,
        })
    }

    #[cfg(test)]
    pub(crate) fn spill_stats(&self) -> (usize, usize) {
        self.runs.spill_stats()
    }

    #[cfg(test)]
    pub(crate) fn collect_records(&self) -> Result<Vec<Record>> {
        let mut records = Vec::new();
        self.for_each_record(|record| {
            records.push(record);
            Ok(())
        })?;
        Ok(records)
    }

    fn for_each_record(&self, mut visit: impl FnMut(Record) -> Result<()>) -> Result<()> {
        let mut words_buf = Vec::new();
        self.runs.for_each_raw(|header, payload| {
            let ts = u64::from_le_bytes(header[..8].try_into()?);
            let tid = u32::from_le_bytes(header[8..12].try_into()?);
            let kind = u16::from_le_bytes(header[12..14].try_into()?);
            let words_len = usize::from(u16::from_le_bytes(header[14..16].try_into()?));
            let bytes_len = u32::from_le_bytes(header[16..20].try_into()?) as usize;
            let word_bytes = words_len * 8;
            decode_words(&payload[..word_bytes], &mut words_buf);
            let bytes = (bytes_len != 0).then(|| payload[word_bytes..].to_vec());
            let kind = RecordKind::decode_parts(kind, &words_buf, bytes_len, bytes)?;
            visit(Record { ts, tid, kind })
        })
    }

    fn seed_mappings(&self, import: &mut crate::import::Import<'_>) -> Result<()> {
        if !self.has_mappings {
            return Ok(());
        }
        let mut first_ts = None;
        let mut bytes = Vec::new();
        self.runs.for_each_raw(|header, payload| {
            let kind = u16::from_le_bytes(header[12..14].try_into()?);
            if kind == Kind::Mapping as u16 {
                let ts = u64::from_le_bytes(header[..8].try_into()?);
                first_ts.get_or_insert(ts);
                bytes.extend_from_slice(payload);
                bytes.push(b'\n');
            }
            Ok(())
        })?;
        if let Some(time) = first_ts {
            import.initialize(Vec::new(), parse_mappings(&bytes)?, time)?;
        }
        Ok(())
    }

    pub(crate) fn import_into(
        &self,
        import: &mut crate::import::Import<'_>,
        options: ImportOptions,
    ) -> Result<()> {
        if options.seed_mappings {
            self.seed_mappings(import)?;
        }
        let db = import.db();
        self.store_loss_footers(db)?;
        let mut memory_state = if let Some((mode, live, policy)) = options.memory {
            use hirsel_core_ids::prof_settings as fields;
            let mut setting = db.prepare("INSERT INTO run_meta VALUES (?1, ?2)")?;
            setting.execute((fields::MEM_ENTRIES.key, Unsigned(policy.mem_entries)))?;
            if live {
                setting.execute((fields::RSS_MS.key, Unsigned(policy.rss_ms)))?;
            } else {
                setting.execute((fields::NEAR_MISSES.key, Unsigned(policy.near_misses)))?;
                setting.execute((fields::THRESHOLD.key, Unsigned(policy.threshold)))?;
            }
            drop(setting);
            Some((
                mode,
                live,
                MemoryImport::default(),
                import.unknown_callsite()?,
            ))
        } else {
            None
        };
        let mut runtime_state = options
            .store_runtime
            .then(|| (Import::new(db), Joins::default()));
        let replay_memory = memory_state.as_ref().is_some_and(|&(_, live, _, _)| !live);
        let mut pending_maps: Option<(u64, Vec<u8>)> = None;

        self.for_each_record(|record| {
            if let Some((map_ts, _)) = pending_maps.as_ref()
                && !(matches!(record.kind, RecordKind::Mapping(_)) && record.ts == *map_ts)
            {
                let (map_ts, maps) = pending_maps.take().unwrap();
                import.close_mappings(map_ts)?;
                import.initialize(Vec::new(), parse_mappings(&maps)?, map_ts)?;
            }
            match &record.kind {
                RecordKind::Mapping(line) if replay_memory => {
                    let (_, maps) = pending_maps.get_or_insert_with(|| (record.ts, Vec::new()));
                    maps.extend_from_slice(line);
                    maps.push(b'\n');
                }
                RecordKind::CpuSample {
                    tid,
                    period,
                    truncated,
                    pcs,
                } if options.runtime_samples => {
                    import.walked(*tid, record.ts, *period, pcs, *truncated)?;
                }
                RecordKind::Memory { event, stack } => {
                    if let Some((_, _, memory, _)) = memory_state.as_mut() {
                        let site = if stack.is_empty() {
                            None
                        } else {
                            let (site, status) = import.memory_callsite(stack)?;
                            memory.stack(status);
                            Some(site)
                        };
                        memory.record(record.ts, event, site)?;
                    }
                }
                RecordKind::Join(join) => {
                    if let Some((_, joins)) = runtime_state.as_mut() {
                        joins.record(db, record.ts, record.tid, join)?;
                    }
                }
                _ => {
                    if let Some((runtime, _)) = runtime_state.as_mut() {
                        runtime.record(&record)?;
                    }
                }
            }
            Ok(())
        })?;

        if let Some((map_ts, maps)) = pending_maps.take() {
            import.close_mappings(map_ts)?;
            import.initialize(Vec::new(), parse_mappings(&maps)?, map_ts)?;
        }
        if let Some((mode, live, memory, unknown)) = memory_state {
            memory.finish(
                db,
                mode.as_str(),
                self.lost,
                self.complete.then_some(self.memory_emitted),
                unknown,
                live,
            )?;
        }
        if let Some((runtime, joins)) = runtime_state {
            self.finish_runtime(db, runtime, joins)?;
        }
        Ok(())
    }

    pub(crate) fn store(&self, db: &Connection) -> Result<()> {
        self.store_loss_footers(db)?;
        let mut import = Import::new(db);
        let mut joins = Joins::default();
        self.for_each_record(|record| match &record.kind {
            RecordKind::Join(join) => joins.record(db, record.ts, record.tid, join),
            _ => import.record(&record),
        })?;
        self.finish_runtime(db, import, joins)
    }

    fn finish_runtime(&self, db: &Connection, mut import: Import<'_>, joins: Joins) -> Result<()> {
        joins.finish(db)?;
        for (token, timing) in std::mem::take(&mut import.io) {
            import.io_timing(token, timing)?;
        }
        for (key, value) in [
            ("runtime_events", self.runtime_events),
            ("runtime_events_lost", self.lost),
            ("runtime_trace_complete", u64::from(self.complete)),
            ("runtime_unpaired_events", import.unpaired),
        ] {
            db.execute(
                "INSERT INTO run_meta VALUES (?1,?2)",
                (key, Unsigned(value)),
            )?;
        }
        attribute_host_samples(db)?;
        Ok(())
    }

    pub(crate) fn store_loss_footers(&self, db: &Connection) -> Result<()> {
        let mut insert = db.prepare(
            "INSERT INTO runtime_loss_footer (stream_id, ordinal, tid, lost, memory_emitted)
             VALUES (0, ?1, ?2, ?3, ?4)",
        )?;
        for (ordinal, footer) in self.loss_footers.iter().enumerate() {
            insert.execute((
                i64::try_from(ordinal)?,
                footer.tid,
                Unsigned(footer.lost),
                Unsigned(footer.memory_emitted),
            ))?;
        }
        Ok(())
    }
}

fn decode_words(bytes: &[u8], out: &mut Vec<u64>) {
    out.clear();
    out.extend(
        bytes
            .chunks_exact(8)
            .map(|word| u64::from_le_bytes(word.try_into().unwrap())),
    );
}

fn read_record_part(input: &mut impl Read, bytes: &mut [u8]) -> std::io::Result<bool> {
    match input.read_exact(bytes) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

fn attribute_host_samples(db: &Connection) -> Result<()> {
    db.execute_batch(
        "UPDATE cpu_sample AS s SET host_stack_interval_id = (
             SELECT h.id FROM host_stack_interval h JOIN thread t ON t.id = s.thread_id
             WHERE h.tid = t.tid AND s.ts_ns >= h.start_ns AND s.ts_ns < h.end_ns
             ORDER BY h.start_ns DESC LIMIT 1
         ) WHERE s.stack_root = 'host';
         UPDATE cpu_sample SET task_id = (
             SELECT task_id FROM host_stack_interval WHERE id = cpu_sample.host_stack_interval_id
         ) WHERE host_stack_interval_id IS NOT NULL;",
    )?;
    Ok(())
}

#[derive(Default)]
struct Timing {
    callbacks: [u64; 5],
    pending: u64,
}

struct Import<'a> {
    db: &'a Connection,
    tasks: HashMap<Task, i64>,
    // The most recent non-running scheduler state and the active dispatch
    // have different end points. Dispatch is paired on its actual OS thread.
    states: HashMap<Task, i64>,
    dispatches: HashMap<(Task, u32, Option<i64>), i64>,
    host: HashMap<u32, (i64, Task, u64)>,
    io: HashMap<u64, Timing>,
    unpaired: u64,
}

impl<'a> Import<'a> {
    fn new(db: &'a Connection) -> Self {
        Self {
            db,
            tasks: HashMap::new(),
            states: HashMap::new(),
            dispatches: HashMap::new(),
            host: HashMap::new(),
            io: HashMap::new(),
            unpaired: 0,
        }
    }

    fn task(&mut self, key: Task) -> Result<Option<i64>> {
        if key.0 == 0 {
            return Ok(None);
        }
        if let Some(&id) = self.tasks.get(&key) {
            return Ok(Some(id));
        }
        self.db.execute(
            "INSERT INTO task(unit_id,runtime_id) VALUES (?1,?2)",
            (Unsigned(key.0), Unsigned(key.1)),
        )?;
        let id = self.db.last_insert_rowid();
        self.tasks.insert(key, id);
        Ok(Some(id))
    }

    fn close_slice(&mut self, id: i64, end: Timestamp) -> Result<()> {
        self.db
            .execute("UPDATE task_slice SET end_ns=?2 WHERE id=?1", (id, end))?;
        Ok(())
    }

    fn record(&mut self, record: &Record) -> Result<()> {
        let time = Timestamp(record.ts);
        let tid = record.tid;
        match record.kind {
            RecordKind::Task { task, parent } => {
                let id = self.task(task)?;
                let parent = self.task(parent)?;
                self.db.execute(
                    "UPDATE task SET start_ns=?2,parent_id=?3 WHERE id=?1",
                    (id, time, parent),
                )?;
            }
            RecordKind::State {
                task: key,
                state,
                reason,
                object,
            } => {
                if let Some(previous) = self.states.remove(&key) {
                    self.close_slice(previous, time)?;
                }
                let id = self.task(key)?;
                if state == "ended" {
                    self.db
                        .execute("UPDATE task SET end_ns=?2 WHERE id=?1", (id, time))?;
                } else if state != "running" {
                    let object = (object != 0).then_some(Unsigned(object));
                    self.db.execute(
                        "INSERT INTO task_slice(task_id,tid,state,wait_reason,object_id,start_ns)
                         VALUES (?1,?2,?3,?4,?5,?6)",
                        (id, tid, state, reason, object, time),
                    )?;
                    self.states.insert(key, self.db.last_insert_rowid());
                }
            }
            RecordKind::DispatchBegin { task: key, worker } => {
                if let Some(previous) = self.states.remove(&key) {
                    self.close_slice(previous, time)?;
                }
                let id = self.task(key)?;
                self.db.execute(
                    "INSERT INTO task_slice(task_id,tid,worker_id,state,start_ns)
                     VALUES (?1,?2,?3,'running',?4)",
                    (id, tid, worker, time),
                )?;
                if self
                    .dispatches
                    .insert((key, tid, worker), self.db.last_insert_rowid())
                    .is_some()
                {
                    self.unpaired += 1;
                }
            }
            RecordKind::DispatchEnd { task, worker } => {
                match self.dispatches.remove(&(task, tid, worker)) {
                    Some(id) => self.close_slice(id, time)?,
                    None => self.unpaired += 1,
                }
            }
            RecordKind::Wake {
                task,
                source,
                from,
                object,
            } => {
                let from = self.task(from)?;
                let to = self.task(task)?;
                let object = (object != 0).then_some(Unsigned(object));
                self.db.execute(
                    "INSERT INTO causal_edge(src_kind,src_id,dst_task_id,object_id,ts_ns)
                     VALUES (?1,?2,?3,?4,?5)",
                    (source, from, to, object, time),
                )?;
            }
            RecordKind::HostBegin { task: key, site } => {
                let id = self.task(key)?;
                self.db.execute(
                    "INSERT INTO host_stack_interval(tid,task_id,site,start_ns) VALUES (?1,?2,?3,?4)",
                    (tid, id, Unsigned(site), time),
                )?;
                if self
                    .host
                    .insert(tid, (self.db.last_insert_rowid(), key, site))
                    .is_some()
                {
                    self.unpaired += 1;
                }
            }
            RecordKind::HostEnd { task, site } => match self.host.remove(&tid) {
                Some((id, key, at)) if key == task && at == site => {
                    self.db.execute(
                        "UPDATE host_stack_interval SET end_ns=?2 WHERE id=?1",
                        (id, time),
                    )?;
                }
                _ => self.unpaired += 1,
            },
            RecordKind::IoBegin {
                token,
                task,
                operation,
                site,
            } => {
                let id = self.task(task)?;
                self.db.execute(
                    "INSERT INTO io_op(token,task_id,operation,site,start_ns) VALUES (?1,?2,?3,?4,?5)",
                    (Unsigned(token), id, operation, Unsigned(site), time),
                )?;
                self.io.insert(token, Timing::default());
            }
            RecordKind::IoCallback {
                token,
                phase,
                elapsed,
            } => {
                if let Some(timing) = self.io.get_mut(&token) {
                    let phase = &mut timing.callbacks[phase];
                    *phase = phase
                        .checked_add(elapsed)
                        .ok_or("callback time overflows")?;
                } else {
                    self.unpaired += 1;
                }
            }
            RecordKind::IoPending { token, elapsed } => {
                if let Some(timing) = self.io.get_mut(&token) {
                    timing.pending = timing
                        .pending
                        .checked_add(elapsed)
                        .ok_or("pending time overflows")?;
                } else {
                    self.unpaired += 1;
                }
            }
            RecordKind::IoEnd {
                token,
                bytes,
                tag,
                code,
                status,
            } => {
                if let Some(timing) = self.io.remove(&token) {
                    self.io_timing(token, timing)?;
                    self.db.execute(
                        "UPDATE io_op SET end_ns=?2,bytes=?3,error_tag=?4,error_code=?5,status=?6 WHERE token=?1",
                        (Unsigned(token), time, Unsigned(bytes), tag, code, status),
                    )?;
                } else {
                    self.unpaired += 1;
                }
            }
            RecordKind::Mapping(_)
            | RecordKind::CpuSample { .. }
            | RecordKind::CodeFrames { .. }
            | RecordKind::Memory { .. }
            | RecordKind::Join(_)
            | RecordKind::End
            | RecordKind::Loss { .. } => {}
        }
        Ok(())
    }

    fn io_timing(&self, token: u64, timing: Timing) -> Result<()> {
        let total = timing.callbacks.iter().try_fold(0u64, |total, &part| {
            total.checked_add(part).ok_or("callback time overflows")
        })?;
        let [wait, issue, resume, deliver, abort] = timing.callbacks.map(Unsigned);
        self.db.execute(
            "UPDATE io_op SET wait_callback_ns=?2,issue_callback_ns=?3,resume_callback_ns=?4,
                   deliver_callback_ns=?5,abort_callback_ns=?6,callback_ns=?7,pending_ns=?8 WHERE token=?1",
            params![
                Unsigned(token),
                wait,
                issue,
                resume,
                deliver,
                abort,
                Unsigned(total),
                Unsigned(timing.pending)
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
