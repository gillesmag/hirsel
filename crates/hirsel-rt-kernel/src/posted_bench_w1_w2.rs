//! W1 (`SlotReporter` Baseline A vs Baseline C) and W2 (Fan-Out Baseline B Owner Unit
//! vs Baseline C `read`/`read_if_newer`) workload runners for `posted_bench`.
use super::{
    CLIENT_OWNER, Pct, READER_AND_CLIENT, ReaderGate, SHARED_OWNER, TWO_CLIENTS, TwoClients,
    cross_desc, entry, lock, make_shared_bytes, pct, read_bytes_stamp, run_root_fn, signal_ready,
    spin_ns, thread_cpu_ns,
};
use crate::{
    Context,
    posted::{
        hirsel_core_posted_new, hirsel_core_posted_publish, hirsel_core_posted_publisher_drop,
        hirsel_core_posted_read, hirsel_core_posted_read_if_newer, hirsel_core_posted_reader,
        hirsel_core_posted_reader_drop,
    },
    shared::{hirsel_core_shared_release, hirsel_core_shared_share},
    tasks::hirsel_core_join,
    units_lang::{
        ClientH, hirsel_core_client_drop, hirsel_core_conn_client, hirsel_core_conn_new,
        hirsel_core_conn_receive, hirsel_core_conn_send, hirsel_core_inbox_drop,
        hirsel_core_spawn_unit,
    },
};
use std::{
    hint::black_box,
    ptr,
    sync::{
        Mutex as StdMutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

static W1_DONE: AtomicBool = AtomicBool::new(false);
static W1_READER_WORK_NS: AtomicU64 = AtomicU64::new(0);
static W1_PAYLOAD: AtomicUsize = AtomicUsize::new(128);
static W1_UPDATES: AtomicU64 = AtomicU64::new(0);
static W1_R_SAMPLES: StdMutex<Vec<u64>> = StdMutex::new(Vec::new());
static W1_RC_SAMPLES: StdMutex<Vec<u64>> = StdMutex::new(Vec::new());
static W1_RESULT: StdMutex<Option<W1Result>> = StdMutex::new(None);

#[derive(Clone, Copy)]
pub(super) struct W1Result {
    pub(super) w_lat: Pct,
    pub(super) w_cpu_ns: f64,
    pub(super) r_lat: Pct,
    pub(super) rc_lat: Pct,
    pub(super) r_ops: u64,
    pub(super) wasted_bells_per_s: f64,
    pub(super) full_retries: u64,
}

unsafe extern "C" fn w1_a_reader(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` carries setup client to send `(heads_client, bell_client)`.
    unsafe {
        let setup_ch = input.cast::<*mut ClientH>().read();
        let (sh, u32d) = (cross_desc(8, &SHARED_OWNER), cross_desc(4, &[]));
        let heads = hirsel_core_conn_new(c, 1, 0, &sh, 8, 0);
        let bell = hirsel_core_conn_new(c, 1, 0, &u32d, 4, 0);
        let mut pair = TwoClients {
            a: heads.client,
            b: bell.client,
        };
        assert_eq!(
            hirsel_core_conn_send(c, setup_ch, (&raw mut pair).cast(), 0, true).outcome,
            0
        );
        hirsel_core_client_drop(c, setup_ch);

        let work_ns = W1_READER_WORK_NS.load(Ordering::Relaxed);
        let (mut samples, mut got, mut last, mut iter) =
            (Vec::with_capacity(8192), 0u64, 0u64, 0u64);
        loop {
            spin_ns(work_ns);
            let t0 = Instant::now();
            let mut slot = 0u32;
            let _ = hirsel_core_conn_receive(c, bell.inbox, (&raw mut slot).cast(), 0, false);
            let mut node: *mut u8 = ptr::null_mut();
            let code = hirsel_core_conn_receive(c, heads.inbox, (&raw mut node).cast(), 0, false)
                .code_and_requested
                & 0xff;
            if code == 0 {
                let s = read_bytes_stamp(node);
                assert!(s >= last);
                last = s;
                hirsel_core_shared_release(c, node);
                if samples.len() < 16_384 {
                    samples.push(t0.elapsed().as_nanos() as u64);
                }
                got += 1;
            } else if code == 1 {
                break;
            } else if W1_DONE.load(Ordering::Acquire) {
                let mut fnode: *mut u8 = ptr::null_mut();
                if (hirsel_core_conn_receive(c, heads.inbox, (&raw mut fnode).cast(), 0, false)
                    .code_and_requested
                    & 0xff)
                    == 0
                {
                    hirsel_core_shared_release(c, fnode);
                    got += 1;
                }
                break;
            }
            iter += 1;
            if iter % 64 == 0 {
                crate::tasks::checkpoint();
            }
        }
        *lock(&W1_R_SAMPLES) = samples;
        hirsel_core_inbox_drop(c, heads.inbox);
        hirsel_core_inbox_drop(c, bell.inbox);
        out.cast::<u64>().write(got);
        0
    }
}

unsafe extern "C" fn w1_a_writer(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: root task on 2-worker pool.
    unsafe {
        let before = (*c).available();
        let setup = hirsel_core_conn_new(c, 1, 0, &cross_desc(16, &TWO_CLIENTS), 16, 0);
        let ent = entry(
            w1_a_reader,
            cross_desc(8, &CLIENT_OWNER),
            cross_desc(8, &[]),
        );
        let mut init = setup.client;
        let sp = hirsel_core_spawn_unit(c, 0, 1 << 20, (&raw mut init).cast(), &ent, 0);
        let mut pair = TwoClients {
            a: ptr::null_mut(),
            b: ptr::null_mut(),
        };
        assert_eq!(
            hirsel_core_conn_receive(c, setup.inbox, (&raw mut pair).cast(), 0, true)
                .code_and_requested
                & 0xff,
            0
        );
        hirsel_core_inbox_drop(c, setup.inbox);

        let (payload, updates) = (
            W1_PAYLOAD.load(Ordering::Relaxed),
            W1_UPDATES.load(Ordering::Relaxed),
        );
        let mut pending: Option<*mut u8> = None;
        let mut w_samples = Vec::with_capacity(updates.min(32_768) as usize);
        let (mut full_retries, mut wasted_bells) = (0u64, 0u64);
        let batch_sz = (updates as usize).clamp(1, 512);
        let mut batch = Vec::with_capacity(batch_sz);

        let (mut cpu_ns, mut seq, mut rem) = (0u64, 1u64, updates);
        let timed_start = Instant::now();
        while rem > 0 {
            let n = (rem as usize).min(batch_sz);
            batch.clear();
            for _ in 0..n {
                batch.push(make_shared_bytes(c, payload, seq));
                seq += 1;
            }
            let cpu0 = thread_cpu_ns();
            for &node in &batch {
                if let Some(old) = pending.replace(node) {
                    hirsel_core_shared_release(c, old);
                }
                let mut head = pending.take().expect("pending");
                let sent = hirsel_core_conn_send(c, pair.a, (&raw mut head).cast(), 0, false);
                let full = sent.outcome == 2;
                if full {
                    pending = Some(head);
                    full_retries += 1;
                }
                let mut slot = 1u32;
                let ring = hirsel_core_conn_send(c, pair.b, (&raw mut slot).cast(), 0, false);
                if full || ring.outcome == 2 {
                    wasted_bells += 1;
                }
            }
            cpu_ns += thread_cpu_ns().saturating_sub(cpu0);
            crate::units_lang::pump(crate::units_lang::unit());
            rem -= n as u64;
        }
        let wall_s = timed_start.elapsed().as_secs_f64().max(1e-9);

        for _ in 0..updates.min(16_384) {
            let node = make_shared_bytes(c, payload, seq);
            seq += 1;
            let t0 = Instant::now();
            if let Some(old) = pending.replace(node) {
                hirsel_core_shared_release(c, old);
            }
            let mut head = pending.take().expect("pending");
            let sent = hirsel_core_conn_send(c, pair.a, (&raw mut head).cast(), 0, false);
            if sent.outcome == 2 {
                pending = Some(head);
            }
            let mut slot = 1u32;
            let _ = hirsel_core_conn_send(c, pair.b, (&raw mut slot).cast(), 0, false);
            w_samples.push(t0.elapsed().as_nanos() as u64);
            if seq % 64 == 0 {
                crate::units_lang::pump(crate::units_lang::unit());
            }
        }
        if let Some(old) = pending.take() {
            hirsel_core_shared_release(c, old);
        }
        W1_DONE.store(true, Ordering::Release);
        hirsel_core_client_drop(c, pair.a);
        hirsel_core_client_drop(c, pair.b);

        let mut got = 0u64;
        assert_eq!(
            hirsel_core_join(c, sp.task, (&raw mut got).cast(), 0).status,
            0
        );
        crate::units_lang::pump(crate::units_lang::unit());
        assert_eq!((*c).available(), before, "W1 Baseline A leaked bytes");

        let mut rs = std::mem::take(&mut *lock(&W1_R_SAMPLES));
        *lock(&W1_RESULT) = Some(W1Result {
            w_lat: pct(&mut w_samples, 1.0),
            w_cpu_ns: cpu_ns as f64 / updates.max(1) as f64,
            r_lat: pct(&mut rs, 1.0),
            rc_lat: Pct::default(),
            r_ops: got,
            wasted_bells_per_s: wasted_bells as f64 / wall_s,
            full_retries,
        });
        0
    }
}

unsafe extern "C" fn w1_c_reader(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` holds `ReaderGate`.
    unsafe {
        let inp = input.cast::<ReaderGate>().read();
        signal_ready(c, inp.gate);
        let work_ns = W1_READER_WORK_NS.load(Ordering::Relaxed);
        let (mut samples, mut changed) = (Vec::with_capacity(16_384), Vec::with_capacity(16_384));
        let (mut last_ver, mut got, mut iter) = (0u64, 0u64, 0u64);
        while !W1_DONE.load(Ordering::Acquire) {
            spin_ns(work_ns);
            let t0 = Instant::now();
            let snap = hirsel_core_posted_read_if_newer(inp.reader, last_ver);
            let dt = t0.elapsed().as_nanos() as u64;
            if snap.version != 0 {
                assert!(snap.version > last_ver && read_bytes_stamp(snap.node) >= 1);
                last_ver = snap.version;
                hirsel_core_shared_release(c, snap.node);
                if changed.len() < 16_384 {
                    changed.push(dt);
                }
                got += 1;
            }
            if samples.len() < 16_384 {
                samples.push(dt);
            }
            iter += 1;
            if iter % 64 == 0 {
                crate::tasks::checkpoint();
            }
        }
        let f = hirsel_core_posted_read(inp.reader);
        assert!(f.version >= last_ver);
        hirsel_core_shared_release(c, f.node);
        hirsel_core_posted_reader_drop(c, inp.reader);
        *lock(&W1_R_SAMPLES) = samples;
        *lock(&W1_RC_SAMPLES) = changed;
        out.cast::<u64>().write(got);
        0
    }
}

unsafe extern "C" fn w1_c_writer(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: root task on 2-worker pool.
    unsafe {
        let before = (*c).available();
        let (payload, updates) = (
            W1_PAYLOAD.load(Ordering::Relaxed),
            W1_UPDATES.load(Ordering::Relaxed),
        );
        let reg = hirsel_core_posted_new(c, make_shared_bytes(c, payload, 1));
        let gate = hirsel_core_conn_new(c, 1, 0, &cross_desc(8, &[]), 8, 0);
        let ent = entry(
            w1_c_reader,
            cross_desc(16, &READER_AND_CLIENT),
            cross_desc(8, &[]),
        );
        let mut inp = ReaderGate {
            reader: reg.reader,
            gate: gate.client,
        };
        let sp = hirsel_core_spawn_unit(c, 0, 1 << 20, (&raw mut inp).cast(), &ent, 0);
        let mut ready = 0u64;
        assert_eq!(
            hirsel_core_conn_receive(c, gate.inbox, (&raw mut ready).cast(), 0, true)
                .code_and_requested
                & 0xff,
            0
        );
        hirsel_core_inbox_drop(c, gate.inbox);

        let batch_sz = (updates as usize).clamp(1, 512);
        let mut batch = Vec::with_capacity(batch_sz);
        let (mut cpu_ns, mut seq, mut rem) = (0u64, 2u64, updates);
        while rem > 0 {
            let n = (rem as usize).min(batch_sz);
            batch.clear();
            for _ in 0..n {
                batch.push(make_shared_bytes(c, payload, seq));
                seq += 1;
            }
            let cpu0 = thread_cpu_ns();
            for &node in &batch {
                let _ = hirsel_core_posted_publish(c, reg.publisher, node);
            }
            cpu_ns += thread_cpu_ns().saturating_sub(cpu0);
            crate::units_lang::pump(crate::units_lang::unit());
            rem -= n as u64;
        }

        let mut w_samples = Vec::with_capacity(updates.min(16_384) as usize);
        for _ in 0..updates.min(16_384) {
            let node = make_shared_bytes(c, payload, seq);
            seq += 1;
            let t0 = Instant::now();
            let _ = hirsel_core_posted_publish(c, reg.publisher, node);
            w_samples.push(t0.elapsed().as_nanos() as u64);
            if seq % 64 == 0 {
                crate::units_lang::pump(crate::units_lang::unit());
            }
        }
        W1_DONE.store(true, Ordering::Release);
        hirsel_core_posted_publisher_drop(c, reg.publisher);

        let mut got = 0u64;
        assert_eq!(
            hirsel_core_join(c, sp.task, (&raw mut got).cast(), 0).status,
            0
        );
        crate::units_lang::pump(crate::units_lang::unit());
        assert_eq!((*c).available(), before, "W1 Baseline C leaked bytes");

        let mut rs = std::mem::take(&mut *lock(&W1_R_SAMPLES));
        let mut rcs = std::mem::take(&mut *lock(&W1_RC_SAMPLES));
        *lock(&W1_RESULT) = Some(W1Result {
            w_lat: pct(&mut w_samples, 1.0),
            w_cpu_ns: cpu_ns as f64 / updates.max(1) as f64,
            r_lat: pct(&mut rs, 1.0),
            rc_lat: pct(&mut rcs, 1.0),
            r_ops: got,
            wasted_bells_per_s: 0.0,
            full_retries: 0,
        });
        0
    }
}

pub(super) fn run_w1(
    contender_c: bool,
    payload: usize,
    reader_work_ns: u64,
    updates: u64,
) -> W1Result {
    W1_DONE.store(false, Ordering::SeqCst);
    W1_PAYLOAD.store(payload, Ordering::SeqCst);
    W1_READER_WORK_NS.store(reader_work_ns, Ordering::SeqCst);
    W1_UPDATES.store(updates, Ordering::SeqCst);
    *lock(&W1_RESULT) = None;
    let body = if contender_c {
        w1_c_writer
    } else {
        w1_a_writer
    };
    assert_eq!(
        crate::units::launch(1, 2, 0, 0, &|| run_root_fn(64 << 20, body)),
        0
    );
    lock(&W1_RESULT).expect("W1 result")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum W2Mode {
    PostedIfNewer,
    PostedRead,
    OwnerUnit,
}

static W2_STOP: AtomicBool = AtomicBool::new(false);
static W2_MODE: AtomicUsize = AtomicUsize::new(0);
static W2_READERS: AtomicUsize = AtomicUsize::new(1);
static W2_DUR_MS: AtomicU64 = AtomicU64::new(300);
static W2_AGG_OPS: AtomicU64 = AtomicU64::new(0);
static W2_SAMPLES: StdMutex<Vec<u64>> = StdMutex::new(Vec::new());
static W2_RESULT: StdMutex<Option<W2Result>> = StdMutex::new(None);
const W2_BATCH: u64 = 128;

#[derive(Clone, Copy)]
pub(super) struct W2Result {
    pub(super) agg_ops_s: f64,
    pub(super) mean_ns: f64,
    pub(super) lat: Pct,
    pub(super) publishes: u64,
}

unsafe extern "C" fn w2_posted_reader(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` holds `ReaderGate`.
    unsafe {
        let inp = input.cast::<ReaderGate>().read();
        let mode = W2_MODE.load(Ordering::Relaxed);
        signal_ready(c, inp.gate);
        let (mut last_ver, mut ops, mut batches) = (0u64, 0u64, 0u64);
        let mut samples = Vec::with_capacity(4096);
        if mode == W2Mode::PostedIfNewer as usize {
            let init = hirsel_core_posted_read(inp.reader);
            last_ver = init.version;
            hirsel_core_shared_release(c, init.node);
            while !W2_STOP.load(Ordering::Acquire) {
                let t0 = (batches % 64 == 0 && samples.len() < 4096).then(Instant::now);
                for _ in 0..W2_BATCH {
                    let snap = hirsel_core_posted_read_if_newer(inp.reader, last_ver);
                    if snap.version != 0 {
                        assert!(snap.version > last_ver);
                        let _ = black_box(read_bytes_stamp(snap.node));
                        last_ver = snap.version;
                        hirsel_core_shared_release(c, snap.node);
                    }
                }
                if let Some(t0) = t0 {
                    samples.push(t0.elapsed().as_nanos() as u64);
                }
                ops += W2_BATCH;
                batches += 1;
                if batches % 1024 == 0 {
                    crate::tasks::checkpoint();
                }
            }
        } else {
            while !W2_STOP.load(Ordering::Acquire) {
                let t0 = (ops % 32 == 0 && samples.len() < 4096).then(Instant::now);
                let snap = hirsel_core_posted_read(inp.reader);
                let dt = t0.map(|t| t.elapsed().as_nanos() as u64);
                assert!(snap.version >= last_ver);
                last_ver = snap.version;
                let _ = black_box(read_bytes_stamp(snap.node));
                hirsel_core_shared_release(c, snap.node);
                if let Some(dt) = dt {
                    samples.push(dt);
                }
                ops += 1;
                if ops % 2048 == 0 {
                    crate::tasks::checkpoint();
                }
            }
        }
        W2_AGG_OPS.fetch_add(ops, Ordering::Relaxed);
        lock(&W2_SAMPLES).extend_from_slice(&samples);
        hirsel_core_posted_reader_drop(c, inp.reader);
        out.cast::<u64>().write(ops);
        0
    }
}

unsafe extern "C" fn w2_posted_writer(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: root task on (N+1)-worker pool.
    unsafe {
        let before = (*c).available();
        let (n_readers, dur_ms) = (
            W2_READERS.load(Ordering::Relaxed),
            W2_DUR_MS.load(Ordering::Relaxed),
        );
        let reg = hirsel_core_posted_new(c, make_shared_bytes(c, 65_536, 1));
        let gate = hirsel_core_conn_new(c, n_readers as u64, 0, &cross_desc(8, &[]), 8, 0);
        let ent = entry(
            w2_posted_reader,
            cross_desc(16, &READER_AND_CLIENT),
            cross_desc(8, &[]),
        );
        let mut helpers = Vec::with_capacity(n_readers);
        for _ in 0..n_readers {
            let mut inp = ReaderGate {
                reader: hirsel_core_posted_reader(reg.reader),
                gate: hirsel_core_conn_client(gate.client),
            };
            helpers
                .push(hirsel_core_spawn_unit(c, 0, 1 << 20, (&raw mut inp).cast(), &ent, 0).task);
        }
        hirsel_core_client_drop(c, gate.client);
        hirsel_core_posted_reader_drop(c, reg.reader);
        for _ in 0..n_readers {
            let mut ready = 0u64;
            assert_eq!(
                hirsel_core_conn_receive(c, gate.inbox, (&raw mut ready).cast(), 0, true)
                    .code_and_requested
                    & 0xff,
                0
            );
        }
        hirsel_core_inbox_drop(c, gate.inbox);

        let (started, deadline) = (Instant::now(), Duration::from_millis(dur_ms));
        let (mut publishes, mut next_tick) = (0u64, Duration::from_millis(1));
        while started.elapsed() < deadline {
            if started.elapsed() >= next_tick {
                publishes += 1;
                let _ = hirsel_core_posted_publish(
                    c,
                    reg.publisher,
                    make_shared_bytes(c, 65_536, publishes + 1),
                );
                crate::units_lang::pump(crate::units_lang::unit());
                next_tick += Duration::from_millis(1);
            } else {
                std::thread::sleep(Duration::from_micros(200));
            }
        }
        let wall_s = started.elapsed().as_secs_f64().max(1e-9);
        W2_STOP.store(true, Ordering::Release);
        hirsel_core_posted_publisher_drop(c, reg.publisher);
        for h in helpers {
            let mut ops = 0u64;
            assert_eq!(hirsel_core_join(c, h, (&raw mut ops).cast(), 0).status, 0);
        }
        crate::units_lang::pump(crate::units_lang::unit());
        assert_eq!((*c).available(), before, "W2 Posted leaked bytes");

        let agg = W2_AGG_OPS.load(Ordering::Relaxed);
        let scale = if W2_MODE.load(Ordering::Relaxed) == W2Mode::PostedIfNewer as usize {
            W2_BATCH as f64
        } else {
            1.0
        };
        let mut s = std::mem::take(&mut *lock(&W2_SAMPLES));
        *lock(&W2_RESULT) = Some(W2Result {
            agg_ops_s: agg as f64 / wall_s,
            mean_ns: (wall_s * 1e9 * n_readers as f64) / agg.max(1) as f64,
            lat: pct(&mut s, scale),
            publishes,
        });
        0
    }
}

unsafe extern "C" fn w2_owner_reader(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` holds `TwoClients { a: ask, b: gate }`.
    unsafe {
        let inp = input.cast::<TwoClients>().read();
        let reply = hirsel_core_conn_new(c, 1, 0, &cross_desc(8, &SHARED_OWNER), 8, 0);
        signal_ready(c, inp.b);
        let (mut ops, mut samples) = (0u64, Vec::with_capacity(4096));
        while !W2_STOP.load(Ordering::Acquire) {
            let t0 = Instant::now();
            let mut back = hirsel_core_conn_client(reply.client);
            if hirsel_core_conn_send(c, inp.a, (&raw mut back).cast(), 0, true).outcome != 0 {
                hirsel_core_client_drop(c, back);
                break;
            }
            let mut node: *mut u8 = ptr::null_mut();
            if (hirsel_core_conn_receive(c, reply.inbox, (&raw mut node).cast(), 0, true)
                .code_and_requested
                & 0xff)
                != 0
            {
                break;
            }
            let dt = t0.elapsed().as_nanos() as u64;
            let _ = black_box(read_bytes_stamp(node));
            hirsel_core_shared_release(c, node);
            if samples.len() < 4096 {
                samples.push(dt);
            }
            ops += 1;
        }
        W2_AGG_OPS.fetch_add(ops, Ordering::Relaxed);
        lock(&W2_SAMPLES).extend_from_slice(&samples);
        hirsel_core_client_drop(c, inp.a);
        hirsel_core_client_drop(c, reply.client);
        hirsel_core_inbox_drop(c, reply.inbox);
        out.cast::<u64>().write(ops);
        0
    }
}

unsafe extern "C" fn w2_owner_unit(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: root task acting as Baseline B Owner Unit.
    unsafe {
        let before = (*c).available();
        let (n_readers, dur_ms) = (
            W2_READERS.load(Ordering::Relaxed),
            W2_DUR_MS.load(Ordering::Relaxed),
        );
        let ask = hirsel_core_conn_new(
            c,
            (n_readers as u64).max(4) * 2,
            0,
            &cross_desc(8, &CLIENT_OWNER),
            8,
            0,
        );
        let gate = hirsel_core_conn_new(c, n_readers as u64, 0, &cross_desc(8, &[]), 8, 0);
        let ent = entry(
            w2_owner_reader,
            cross_desc(16, &TWO_CLIENTS),
            cross_desc(8, &[]),
        );
        let mut helpers = Vec::with_capacity(n_readers);
        for _ in 0..n_readers {
            let mut inp = TwoClients {
                a: hirsel_core_conn_client(ask.client),
                b: hirsel_core_conn_client(gate.client),
            };
            helpers
                .push(hirsel_core_spawn_unit(c, 0, 1 << 20, (&raw mut inp).cast(), &ent, 0).task);
        }
        hirsel_core_client_drop(c, ask.client);
        hirsel_core_client_drop(c, gate.client);
        for _ in 0..n_readers {
            let mut ready = 0u64;
            assert_eq!(
                hirsel_core_conn_receive(c, gate.inbox, (&raw mut ready).cast(), 0, true)
                    .code_and_requested
                    & 0xff,
                0
            );
        }
        hirsel_core_inbox_drop(c, gate.inbox);

        let mut cur = make_shared_bytes(c, 65_536, 1);
        let (started, deadline) = (Instant::now(), Duration::from_millis(dur_ms));
        let (mut publishes, mut next_tick, mut served) = (0u64, Duration::from_millis(1), 0u64);
        loop {
            let mut reply_ch: *mut ClientH = ptr::null_mut();
            if (hirsel_core_conn_receive(c, ask.inbox, (&raw mut reply_ch).cast(), 0, true)
                .code_and_requested
                & 0xff)
                != 0
            {
                break;
            }
            let elapsed = started.elapsed();
            if elapsed >= deadline && !W2_STOP.load(Ordering::Relaxed) {
                W2_STOP.store(true, Ordering::Release);
            } else if elapsed >= next_tick {
                publishes += 1;
                let fresh = make_shared_bytes(c, 65_536, publishes + 1);
                hirsel_core_shared_release(c, cur);
                cur = fresh;
                next_tick += Duration::from_millis(1);
            }
            let mut clone = hirsel_core_shared_share(cur);
            if hirsel_core_conn_send(c, reply_ch, (&raw mut clone).cast(), 0, true).outcome != 0 {
                hirsel_core_shared_release(c, clone);
            }
            hirsel_core_client_drop(c, reply_ch);
            served += 1;
            if served % 128 == 0 {
                crate::units_lang::pump(crate::units_lang::unit());
            }
        }
        let wall_s = started.elapsed().as_secs_f64().max(1e-9);
        hirsel_core_shared_release(c, cur);
        hirsel_core_inbox_drop(c, ask.inbox);
        for h in helpers {
            let mut ops = 0u64;
            assert_eq!(hirsel_core_join(c, h, (&raw mut ops).cast(), 0).status, 0);
        }
        crate::units_lang::pump(crate::units_lang::unit());
        assert_eq!((*c).available(), before, "W2 Baseline B leaked bytes");

        let agg = W2_AGG_OPS.load(Ordering::Relaxed);
        let mut s = std::mem::take(&mut *lock(&W2_SAMPLES));
        *lock(&W2_RESULT) = Some(W2Result {
            agg_ops_s: agg as f64 / wall_s,
            mean_ns: (wall_s * 1e9 * n_readers as f64) / agg.max(1) as f64,
            lat: pct(&mut s, 1.0),
            publishes,
        });
        0
    }
}

pub(super) fn run_w2(mode: W2Mode, readers: usize, dur_ms: u64) -> W2Result {
    W2_STOP.store(false, Ordering::SeqCst);
    W2_MODE.store(mode as usize, Ordering::SeqCst);
    W2_READERS.store(readers, Ordering::SeqCst);
    W2_DUR_MS.store(dur_ms, Ordering::SeqCst);
    W2_AGG_OPS.store(0, Ordering::SeqCst);
    lock(&W2_SAMPLES).clear();
    *lock(&W2_RESULT) = None;
    let body = if mode == W2Mode::OwnerUnit {
        w2_owner_unit
    } else {
        w2_posted_writer
    };
    let workers = (readers + 1).min(16);
    assert_eq!(
        crate::units::launch(1, workers, 0, 0, &|| run_root_fn(256 << 20, body)),
        0
    );
    lock(&W2_RESULT).expect("W2 result")
}
