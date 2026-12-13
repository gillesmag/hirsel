//! `Posted[T]` shootout benchmark.
//!
//! Compares Baseline A (`SlotReporter`: cap-1 `heads` + `bell` + local `pending`),
//! Baseline B (Owner Unit request/reply over `conn`), and Baseline C (shipping
//! 64-byte `PostedRoot`: `publish`, `read`, `read_if_newer`).
//!
//! Default `buck2 test //:hirsel-rt-kernel-unittest` runs `posted_bench_smoke_all_contenders`
//! (fast invariant & 0-leak check). Set `HIRSEL_POSTED_SHOOTOUT=1` on a release harness
//! (`--target-platforms=//tools/buck2:release`) to execute the full shootout.
use super::*;
use crate::{
    block::Block,
    causes, context,
    shared::{hirsel_core_shared_new, hirsel_core_shared_release},
    tasks::{
        self, SchedulerProvider, hirsel_core_join,
        layout::{TaskLayout, ValueLayout},
        run_root,
    },
    unit::{cross::Cross, spawn::SpawnEntry},
    units_lang::{
        ClientH, hirsel_core_client_drop, hirsel_core_conn_client, hirsel_core_conn_new,
        hirsel_core_conn_receive, hirsel_core_conn_send, hirsel_core_inbox_drop,
        hirsel_core_spawn_unit,
    },
};
use hirsel_core_layout::{
    charge,
    cross::{CLIENT, POSTED_READER, SEQ, SHARED},
};
use std::{
    hint::black_box,
    ptr,
    sync::{
        Mutex as StdMutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[path = "posted_bench_w1_w2.rs"]
mod w1_w2;

pub(super) const SHARED_BYTES_NODE_CHARGE: u64 = charge::SHARED_NODE + 24;
const WORD64_CHARGE: u64 = charge::SHARED_NODE + 64;
const BYTES_OWNERS: [[u64; 4]; 1] = [[0, SEQ, 1, 1]];
pub(super) const SHARED_OWNER: [[u64; 4]; 1] = [[0, SHARED, 0, 0]];
pub(super) const CLIENT_OWNER: [[u64; 4]; 1] = [[0, CLIENT, 0, 0]];
const READER_OWNER: [[u64; 4]; 1] = [[0, POSTED_READER, 0, 0]];
pub(super) const TWO_CLIENTS: [[u64; 4]; 2] = [[0, CLIENT, 0, 0], [8, CLIENT, 0, 0]];
pub(super) const READER_AND_CLIENT: [[u64; 4]; 2] = [[0, POSTED_READER, 0, 0], [8, CLIENT, 0, 0]];

#[repr(C)]
struct BytesCarrier {
    ptr: u64,
    len: u64,
    cap: u64,
}
#[repr(C)]
struct Word64 {
    v: u64,
    _pad: [u64; 7],
}
#[repr(C)]
pub(super) struct TwoClients {
    pub(super) a: *mut ClientH,
    pub(super) b: *mut ClientH,
}
#[repr(C)]
pub(super) struct ReaderGate {
    pub(super) reader: *mut PostedRoot,
    pub(super) gate: *mut ClientH,
}

pub(super) fn lock<T>(m: &StdMutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) fn cross_desc(bytes: u64, owners: &'static [[u64; 4]]) -> Cross {
    Cross {
        bytes,
        owners: if owners.is_empty() {
            ptr::null()
        } else {
            owners.as_ptr()
        },
        count: owners.len() as u64,
        at: 0,
        len: bytes,
    }
}

fn val_layout(bytes: usize) -> ValueLayout {
    ValueLayout {
        bytes,
        align: 8,
        logical: bytes as u64,
        clean: None,
    }
}

pub(super) fn entry(bridge: tasks::layout::Body, x: Cross, r: Cross) -> SpawnEntry {
    SpawnEntry {
        bridge,
        adapter: 0,
        layout: TaskLayout {
            input: val_layout(x.bytes as usize),
            result: val_layout(r.bytes as usize),
        },
        x,
        r,
    }
}

pub(super) fn run_root_fn(root_limit: u64, body: tasks::layout::Body) -> u8 {
    let mut ctx = context::new(root_limit);
    causes::task_start(&mut ctx).expect("start root causes");
    let (mut arg, mut out) = (0u64, 0u64);
    // SAFETY: pinned stack context and arg/out slots live for the run.
    unsafe {
        run_root(
            &raw mut ctx,
            body,
            (&raw mut arg).cast(),
            (&raw mut out).cast(),
            8,
            8,
            SchedulerProvider::default(),
        )
    }
}

pub(super) fn thread_cpu_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: valid timespec pointer.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut ts) },
        0
    );
    (ts.tv_sec as u64) * 1_000_000_000 + (ts.tv_nsec as u64)
}

fn shared_bytes_charge(len: usize) -> u64 {
    SHARED_BYTES_NODE_CHARGE + (len as u64).div_ceil(8) * 8
}

pub(super) unsafe fn make_shared_bytes(c: *mut Context, len: usize, stamp: u64) -> *mut u8 {
    // SAFETY: `c` is a live task context; allocated buffer transfers into `Shared[Bytes]`.
    unsafe {
        let buf_charge = (len as u64).div_ceil(8) * 8;
        let buf = Block::new(&*c, Some(buf_charge), len, 8)
            .expect("alloc bytes")
            .into_raw()
            .as_ptr();
        if len >= 8 {
            buf.cast::<u64>().write_unaligned(stamp);
            if len >= 16 {
                buf.add(len - 8).cast::<u64>().write_unaligned(stamp);
            }
        }
        let carrier = BytesCarrier {
            ptr: buf as u64,
            len: len as u64,
            cap: len as u64,
        };
        let desc = cross_desc(24, &BYTES_OWNERS);
        let made = hirsel_core_shared_new(
            c,
            (&raw const carrier).cast(),
            &desc,
            SHARED_BYTES_NODE_CHARGE,
        );
        assert!(!made.node.is_null(), "shared_new(Bytes) refused");
        made.node
    }
}

pub(super) unsafe fn read_bytes_stamp(node: *mut u8) -> u64 {
    // SAFETY: `node` is a live `Shared[Bytes]` holder.
    unsafe { (node.add(8).cast::<u64>().read_unaligned() as *const u64).read_unaligned() }
}

unsafe fn make_shared_word64(c: *mut Context, val: u64) -> *mut u8 {
    let w = Word64 {
        v: val,
        _pad: [0; 7],
    };
    let desc = cross_desc(64, &[]);
    // SAFETY: `c` is a live task context; `w` is initialized for 64 bytes.
    let made = unsafe { hirsel_core_shared_new(c, (&raw const w).cast(), &desc, WORD64_CHARGE) };
    assert!(!made.node.is_null(), "shared_new(Word64) refused");
    made.node
}

unsafe fn read_word64(node: *mut u8) -> u64 {
    // SAFETY: `node` is a live `Shared[Word64]` holder.
    unsafe { node.add(8).cast::<u64>().read_unaligned() }
}

pub(super) fn spin_ns(ns: u64) {
    if ns == 0 {
        return;
    }
    let start = Instant::now();
    while (start.elapsed().as_nanos() as u64) < ns {
        black_box(0u64);
        std::hint::spin_loop();
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Pct {
    pub(super) p50: f64,
    pub(super) p99: f64,
    pub(super) p999: f64,
    pub(super) max: f64,
}

pub(super) fn pct(samples: &mut [u64], scale: f64) -> Pct {
    if samples.is_empty() {
        return Pct::default();
    }
    samples.sort_unstable();
    let n = samples.len();
    let at = |num: usize, den: usize| samples[((n - 1) * num / den).min(n - 1)] as f64 / scale;
    Pct {
        p50: at(50, 100),
        p99: at(99, 100),
        p999: at(999, 1000),
        max: samples[n - 1] as f64 / scale,
    }
}

fn clock_pair_ns() -> f64 {
    let mut v = Vec::with_capacity(2048);
    for _ in 0..2048 {
        let t0 = Instant::now();
        black_box(0u64);
        v.push(t0.elapsed().as_nanos() as u64);
    }
    pct(&mut v, 1.0).p50
}

pub(super) unsafe fn signal_ready(c: *mut Context, gate: *mut ClientH) {
    // SAFETY: live gate client.
    unsafe {
        let mut ready = 1u64;
        let s = hirsel_core_conn_send(c, gate, (&raw mut ready).cast(), 0, true);
        assert_eq!((s.status, s.outcome), (0, 0));
        hirsel_core_client_drop(c, gate);
    }
}

fn shootout_enabled() -> bool {
    std::env::var_os("HIRSEL_POSTED_SHOOTOUT").is_some()
}

static W3_STOP: AtomicBool = AtomicBool::new(false);
static W3_IF_NEWER: AtomicBool = AtomicBool::new(false);
static W3_DUR_MS: AtomicU64 = AtomicU64::new(300);
static W3_SAMPLES: StdMutex<Vec<u64>> = StdMutex::new(Vec::new());
static W3_RESULT: StdMutex<Option<W3Result>> = StdMutex::new(None);

#[derive(Clone, Copy)]
struct W3Result {
    publishes: u64,
    pub_ops_s: f64,
    w_lat: Pct,
    r_lat: Pct,
    agg_reads_s: f64,
    min_r: u64,
    max_r: u64,
}

unsafe extern "C" fn w3_reader(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` holds `ReaderGate`.
    unsafe {
        let inp = input.cast::<ReaderGate>().read();
        let if_newer = W3_IF_NEWER.load(Ordering::Relaxed);
        signal_ready(c, inp.gate);
        let (mut last_ver, mut ops, mut samples) = (0u64, 0u64, Vec::with_capacity(8192));
        while !W3_STOP.load(Ordering::Acquire) {
            let t0 = (ops % 16 == 0 && samples.len() < 8192).then(Instant::now);
            let snap = if if_newer {
                hirsel_core_posted_read_if_newer(inp.reader, last_ver)
            } else {
                hirsel_core_posted_read(inp.reader)
            };
            let dt = t0.map(|t| t.elapsed().as_nanos() as u64);
            if snap.version != 0 {
                assert!(snap.version >= last_ver && read_word64(snap.node) >= 1);
                last_ver = snap.version;
                hirsel_core_shared_release(c, snap.node);
            }
            if let Some(dt) = dt {
                samples.push(dt);
            }
            ops += 1;
            if ops % 2048 == 0 {
                crate::tasks::checkpoint();
            }
        }
        lock(&W3_SAMPLES).extend_from_slice(&samples);
        hirsel_core_posted_reader_drop(c, inp.reader);
        out.cast::<u64>().write(ops);
        0
    }
}

unsafe extern "C" fn w3_writer(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: root task on 8-worker pool (1W x 7R).
    unsafe {
        let before = (*c).available();
        let dur_ms = W3_DUR_MS.load(Ordering::Relaxed);
        let reg = hirsel_core_posted_new(c, make_shared_word64(c, 1));
        let gate = hirsel_core_conn_new(c, 7, 0, &cross_desc(8, &[]), 8, 0);
        let ent = entry(
            w3_reader,
            cross_desc(16, &READER_AND_CLIENT),
            cross_desc(8, &[]),
        );
        let mut helpers = Vec::with_capacity(7);
        for _ in 0..7 {
            let mut inp = ReaderGate {
                reader: hirsel_core_posted_reader(reg.reader),
                gate: hirsel_core_conn_client(gate.client),
            };
            helpers
                .push(hirsel_core_spawn_unit(c, 0, 1 << 20, (&raw mut inp).cast(), &ent, 0).task);
        }
        hirsel_core_client_drop(c, gate.client);
        hirsel_core_posted_reader_drop(c, reg.reader);
        for _ in 0..7 {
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
        let (mut publishes, mut w_samples) = (0u64, Vec::with_capacity(16_384));
        while started.elapsed() < deadline {
            let node = make_shared_word64(c, publishes + 2);
            let t0 = (publishes % 16 == 0 && w_samples.len() < 16_384).then(Instant::now);
            let ver = hirsel_core_posted_publish(c, reg.publisher, node);
            if let Some(t0) = t0 {
                w_samples.push(t0.elapsed().as_nanos() as u64);
            }
            publishes += 1;
            assert_eq!(ver, publishes + 1);
            if publishes % 64 == 0 {
                crate::units_lang::pump(crate::units_lang::unit());
            }
        }
        let wall_s = started.elapsed().as_secs_f64().max(1e-9);
        W3_STOP.store(true, Ordering::Release);
        hirsel_core_posted_publisher_drop(c, reg.publisher);

        let (mut total_r, mut min_r, mut max_r) = (0u64, u64::MAX, 0u64);
        for h in helpers {
            let mut ops = 0u64;
            assert_eq!(hirsel_core_join(c, h, (&raw mut ops).cast(), 0).status, 0);
            total_r += ops;
            min_r = min_r.min(ops);
            max_r = max_r.max(ops);
        }
        assert!(min_r > 0, "W3 reader starvation");
        crate::units_lang::pump(crate::units_lang::unit());
        assert_eq!((*c).available(), before, "W3 leaked bytes");

        let mut rs = std::mem::take(&mut *lock(&W3_SAMPLES));
        *lock(&W3_RESULT) = Some(W3Result {
            publishes,
            pub_ops_s: publishes as f64 / wall_s,
            w_lat: pct(&mut w_samples, 1.0),
            r_lat: pct(&mut rs, 1.0),
            agg_reads_s: total_r as f64 / wall_s,
            min_r,
            max_r,
        });
        0
    }
}

fn run_w3(if_newer: bool, dur_ms: u64) -> W3Result {
    W3_STOP.store(false, Ordering::SeqCst);
    W3_IF_NEWER.store(if_newer, Ordering::SeqCst);
    W3_DUR_MS.store(dur_ms, Ordering::SeqCst);
    lock(&W3_SAMPLES).clear();
    *lock(&W3_RESULT) = None;
    assert_eq!(
        crate::units::launch(1, 8, 0, 0, &|| run_root_fn(256 << 20, w3_writer)),
        0
    );
    lock(&W3_RESULT).expect("W3 result")
}

static W4_STALL_MS: AtomicU64 = AtomicU64::new(50);
static W4_VERSIONS: AtomicU64 = AtomicU64::new(1000);
static W4_R1_HOLDING: AtomicBool = AtomicBool::new(false);
static W4_WRITER_EXITED: AtomicBool = AtomicBool::new(false);
static W4_R1_RELEASE: AtomicBool = AtomicBool::new(false);
static W4_R1_DROPPED_V1: AtomicBool = AtomicBool::new(false);
static W4_R2_STOP: AtomicBool = AtomicBool::new(false);
static W4_PEAK_WRITER: AtomicU64 = AtomicU64::new(0);
static W4_R2_SAMPLES: StdMutex<Vec<u64>> = StdMutex::new(Vec::new());
static W4_RESULT: StdMutex<Option<W4Result>> = StdMutex::new(None);

#[derive(Clone, Copy)]
struct W4Result {
    expected_2ver: u64,
    peak_writer: u64,
    after_exit: u64,
    after_r1_drop: u64,
    final_leak: u64,
    undeliv_leak: u64,
    r2_lat: Pct,
    r2_reads: u64,
}

unsafe extern "C" fn w4_r1(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` is `Reader[Bytes]`.
    unsafe {
        let reader = input.cast::<*mut PostedRoot>().read();
        let snap1 = hirsel_core_posted_read(reader);
        assert_eq!((snap1.version, read_bytes_stamp(snap1.node)), (1, 1));
        W4_R1_HOLDING.store(true, Ordering::Release);
        let stall = Duration::from_millis(W4_STALL_MS.load(Ordering::Relaxed));
        let started = Instant::now();
        while started.elapsed() < stall || !W4_R1_RELEASE.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(W4_WRITER_EXITED.load(Ordering::Acquire));
        assert_eq!(read_bytes_stamp(snap1.node), 1);
        hirsel_core_shared_release(c, snap1.node);
        W4_R1_DROPPED_V1.store(true, Ordering::Release);
        while !W4_R2_STOP.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let fin = hirsel_core_posted_read(reader);
        let target = W4_VERSIONS.load(Ordering::Relaxed);
        assert_eq!((fin.version, read_bytes_stamp(fin.node)), (target, target));
        hirsel_core_shared_release(c, fin.node);
        hirsel_core_posted_reader_drop(c, reader);
        out.cast::<u64>().write(1);
        0
    }
}

unsafe extern "C" fn w4_r2(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` is `Reader[Bytes]`.
    unsafe {
        let reader = input.cast::<*mut PostedRoot>().read();
        let (mut last_ver, mut reads, mut samples) = (0u64, 0u64, Vec::with_capacity(8192));
        while !W4_R2_STOP.load(Ordering::Acquire) {
            let t0 = (reads % 8 == 0 && samples.len() < 8192).then(Instant::now);
            let snap = hirsel_core_posted_read(reader);
            let dt = t0.map(|t| t.elapsed().as_nanos() as u64);
            assert!(snap.version >= last_ver && read_bytes_stamp(snap.node) == snap.version);
            last_ver = snap.version;
            hirsel_core_shared_release(c, snap.node);
            if let Some(dt) = dt {
                samples.push(dt);
            }
            reads += 1;
            if reads % 512 == 0 {
                crate::tasks::checkpoint();
            }
        }
        assert_eq!(last_ver, W4_VERSIONS.load(Ordering::Relaxed));
        *lock(&W4_R2_SAMPLES) = samples;
        hirsel_core_posted_reader_drop(c, reader);
        out.cast::<u64>().write(reads);
        0
    }
}

unsafe extern "C" fn w4_writer(c: *mut Context, _out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` is setup `*mut ClientH`.
    unsafe {
        let setup = input.cast::<*mut ClientH>().read();
        let before = (*c).available();
        let reg = hirsel_core_posted_new(c, make_shared_bytes(c, 65_536, 1));
        let (mut r1, mut r2) = (hirsel_core_posted_reader(reg.reader), reg.reader);
        assert_eq!(
            hirsel_core_conn_send(c, setup, (&raw mut r1).cast(), 0, true).outcome,
            0
        );
        assert_eq!(
            hirsel_core_conn_send(c, setup, (&raw mut r2).cast(), 0, true).outcome,
            0
        );
        hirsel_core_client_drop(c, setup);
        while !W4_R1_HOLDING.load(Ordering::Acquire) {
            crate::tasks::checkpoint();
            std::thread::yield_now();
        }
        let mut peak = 0u64;
        for v in 2..=W4_VERSIONS.load(Ordering::Relaxed) {
            let got = hirsel_core_posted_publish(c, reg.publisher, make_shared_bytes(c, 65_536, v));
            assert_eq!(got, v);
            crate::units_lang::pump(crate::units_lang::unit());
            peak = peak.max(before.saturating_sub((*c).available()));
        }
        W4_PEAK_WRITER.store(peak, Ordering::Release);
        hirsel_core_posted_publisher_drop(c, reg.publisher);
        0
    }
}

unsafe extern "C" fn w4_owner(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: root task on 4-worker pool.
    unsafe {
        let before = (*c).available();
        let rdr_desc = cross_desc(8, &READER_OWNER);
        let setup = hirsel_core_conn_new(c, 2, 0, &rdr_desc, 8, 0);
        let w_ent = entry(w4_writer, cross_desc(8, &CLIENT_OWNER), cross_desc(0, &[]));
        let mut init = setup.client;
        let w_lim = shared_bytes_charge(65_536) * 4 + charge::POSTED_ROOT + 4096;
        let writer = hirsel_core_spawn_unit(c, 0, w_lim, (&raw mut init).cast(), &w_ent, 0);

        let (mut r1_h, mut r2_h): (*mut PostedRoot, *mut PostedRoot) =
            (ptr::null_mut(), ptr::null_mut());
        assert_eq!(
            hirsel_core_conn_receive(c, setup.inbox, (&raw mut r1_h).cast(), 0, true)
                .code_and_requested
                & 0xff,
            0
        );
        assert_eq!(
            hirsel_core_conn_receive(c, setup.inbox, (&raw mut r2_h).cast(), 0, true)
                .code_and_requested
                & 0xff,
            0
        );
        hirsel_core_inbox_drop(c, setup.inbox);

        let r1 = hirsel_core_spawn_unit(
            c,
            0,
            1 << 20,
            (&raw mut r1_h).cast(),
            &entry(w4_r1, rdr_desc, cross_desc(8, &[])),
            0,
        );
        let r2 = hirsel_core_spawn_unit(
            c,
            0,
            1 << 20,
            (&raw mut r2_h).cast(),
            &entry(w4_r2, rdr_desc, cross_desc(8, &[])),
            0,
        );

        let mut w_out = 0u64;
        assert_eq!(
            hirsel_core_join(c, writer.task, (&raw mut w_out).cast(), 0).status,
            0
        );
        W4_WRITER_EXITED.store(true, Ordering::Release);

        let one = shared_bytes_charge(65_536);
        let (exp2, exp1) = (one * 2 + charge::POSTED_ROOT, one + charge::POSTED_ROOT);
        let h_charge = (256 + 8 + 32 + (1 << 20)) * 2;
        let wait_retained = |target: u64| {
            let t0 = Instant::now();
            loop {
                // SAFETY: running on root task context in its own unit.
                let cur = unsafe {
                    crate::units_lang::pump(crate::units_lang::unit());
                    before.saturating_sub((*c).available() + h_charge)
                };
                if cur == target || t0.elapsed() > Duration::from_millis(100) {
                    return cur;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let after_exit = wait_retained(exp2);
        assert_eq!(after_exit, exp2);

        W4_R1_RELEASE.store(true, Ordering::Release);
        while !W4_R1_DROPPED_V1.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let after_r1_drop = wait_retained(exp1);
        assert_eq!(after_r1_drop, exp1);

        W4_R2_STOP.store(true, Ordering::Release);
        let (mut r1_out, mut r2_out) = (0u64, 0u64);
        assert_eq!(
            hirsel_core_join(c, r1.task, (&raw mut r1_out).cast(), 0).status,
            0
        );
        assert_eq!(
            hirsel_core_join(c, r2.task, (&raw mut r2_out).cast(), 0).status,
            0
        );
        crate::units_lang::pump(crate::units_lang::unit());
        let final_leak = before.saturating_sub((*c).available());
        assert_eq!(final_leak, 0, "W4 leaked {final_leak} bytes");

        let before_u = (*c).available();
        let ch = hirsel_core_conn_new(c, 2, 0, &rdr_desc, 8, 0);
        let reg = hirsel_core_posted_new(c, make_shared_bytes(c, 65_536, 42));
        hirsel_core_posted_publisher_drop(c, reg.publisher);
        let mut r_item = reg.reader;
        assert_eq!(
            hirsel_core_conn_send(c, ch.client, (&raw mut r_item).cast(), 0, false).outcome,
            0
        );
        hirsel_core_client_drop(c, ch.client);
        hirsel_core_inbox_drop(c, ch.inbox);
        crate::units_lang::pump(crate::units_lang::unit());
        let undeliv_leak = before_u.saturating_sub((*c).available());
        assert_eq!(undeliv_leak, 0, "W4 undelivered drop leaked {undeliv_leak}");

        let mut r2s = std::mem::take(&mut *lock(&W4_R2_SAMPLES));
        *lock(&W4_RESULT) = Some(W4Result {
            expected_2ver: exp2,
            peak_writer: W4_PEAK_WRITER.load(Ordering::Acquire),
            after_exit,
            after_r1_drop,
            final_leak,
            undeliv_leak,
            r2_lat: pct(&mut r2s, 1.0),
            r2_reads: r2_out,
        });
        0
    }
}

fn run_w4(versions: u64, stall_ms: u64) -> W4Result {
    W4_VERSIONS.store(versions, Ordering::SeqCst);
    W4_STALL_MS.store(stall_ms, Ordering::SeqCst);
    W4_R1_HOLDING.store(false, Ordering::SeqCst);
    W4_WRITER_EXITED.store(false, Ordering::SeqCst);
    W4_R1_RELEASE.store(false, Ordering::SeqCst);
    W4_R1_DROPPED_V1.store(false, Ordering::SeqCst);
    W4_R2_STOP.store(false, Ordering::SeqCst);
    W4_PEAK_WRITER.store(0, Ordering::SeqCst);
    lock(&W4_R2_SAMPLES).clear();
    *lock(&W4_RESULT) = None;
    assert_eq!(
        crate::units::launch(1, 4, 0, 0, &|| run_root_fn(32 << 20, w4_owner)),
        0
    );
    lock(&W4_RESULT).expect("W4 result")
}

#[test]
fn posted_bench_smoke_all_contenders() {
    let _guard = lock(&super::tests::POOL_LOCK);
    let _ = w1_w2::run_w1(false, 128, 0, 64);
    let _ = w1_w2::run_w1(true, 128, 0, 64);
    assert!(w1_w2::run_w2(w1_w2::W2Mode::PostedIfNewer, 2, 15).agg_ops_s > 0.0);
    assert!(w1_w2::run_w2(w1_w2::W2Mode::PostedRead, 2, 15).agg_ops_s > 0.0);
    assert!(w1_w2::run_w2(w1_w2::W2Mode::OwnerUnit, 2, 15).agg_ops_s > 0.0);
    let w3 = run_w3(false, 15);
    assert!(w3.publishes > 0 && w3.min_r > 0);
    let w4 = run_w4(32, 5);
    assert_eq!((w4.final_leak, w4.undeliv_leak), (0, 0));
}

#[test]
fn bench_w1_slot_reporter() {
    if !shootout_enabled() {
        return;
    }
    let _guard = lock(&super::tests::POOL_LOCK);
    eprintln!(
        "=== W1: SlotReporter 1W/1R Head Updates (clock_pair={:.1}ns) ===",
        clock_pair_ns()
    );
    for &(payload, updates) in &[(128usize, 50_000u64), (4096usize, 20_000u64)] {
        for &(label, work_ns) in &[
            ("busy_reader_10kHz", 100_000u64),
            ("continuous_reader", 0u64),
        ] {
            let a = w1_w2::run_w1(false, payload, work_ns, updates);
            let c = w1_w2::run_w1(true, payload, work_ns, updates);
            eprintln!(
                "W1 payload={payload}B mode={label} updates={updates}\n\
                 \x20 BaseA: w_p50={:.1}ns w_p99={:.1}ns w_p99.9={:.1}ns w_cpu={:.1}ns/op r_p50={:.1}ns r_p99={:.1}ns r_ops={} wasted_bell={:.0}/s full_retries={}\n\
                 \x20 BaseC: w_p50={:.1}ns w_p99={:.1}ns w_p99.9={:.1}ns w_cpu={:.1}ns/op r_p50={:.1}ns r_p99={:.1}ns r_chg_p50={:.1}ns r_chg_p99={:.1}ns r_ops={} wasted_bell=0/s\n\
                 \x20 Writer CPU speedup (A/C) = {:.2}x",
                a.w_lat.p50,
                a.w_lat.p99,
                a.w_lat.p999,
                a.w_cpu_ns,
                a.r_lat.p50,
                a.r_lat.p99,
                a.r_ops,
                a.wasted_bells_per_s,
                a.full_retries,
                c.w_lat.p50,
                c.w_lat.p99,
                c.w_lat.p999,
                c.w_cpu_ns,
                c.r_lat.p50,
                c.r_lat.p99,
                c.rc_lat.p50,
                c.rc_lat.p99,
                c.r_ops,
                a.w_cpu_ns / c.w_cpu_ns.max(0.1),
            );
        }
    }
}

#[test]
fn bench_w2_fanout() {
    if !shootout_enabled() {
        return;
    }
    let _guard = lock(&super::tests::POOL_LOCK);
    eprintln!("=== W2: Fan-Out 64 KiB Config/Routing (1 kHz publish, 500 ms) ===");
    for &n in &[1usize, 4, 8, 15] {
        let ci = w1_w2::run_w2(w1_w2::W2Mode::PostedIfNewer, n, 500);
        let cr = w1_w2::run_w2(w1_w2::W2Mode::PostedRead, n, 500);
        let b = w1_w2::run_w2(w1_w2::W2Mode::OwnerUnit, n, 500);
        eprintln!(
            "W2 N={n:2}\n\
             \x20 C_read_if_newer: agg={:.2}M/s mean={:.2}ns batch128_p50={:.2}ns p99={:.2}ns p99.9={:.2}ns pubs={}\n\
             \x20 C_read         : agg={:.2}M/s mean={:.1}ns p50={:.1}ns p99={:.1}ns p99.9={:.1}ns pubs={}\n\
             \x20 B_owner_unit   : agg={:.3}M/s mean={:.1}ns p50={:.1}ns p99={:.1}ns p99.9={:.1}ns pubs={}\n\
             \x20 C_read vs BaseB p99 speedup = {:.2}x",
            ci.agg_ops_s / 1e6,
            ci.mean_ns,
            ci.lat.p50,
            ci.lat.p99,
            ci.lat.p999,
            ci.publishes,
            cr.agg_ops_s / 1e6,
            cr.mean_ns,
            cr.lat.p50,
            cr.lat.p99,
            cr.lat.p999,
            cr.publishes,
            b.agg_ops_s / 1e6,
            b.mean_ns,
            b.lat.p50,
            b.lat.p99,
            b.lat.p999,
            b.publishes,
            b.lat.p99 / cr.lat.p99.max(0.1),
        );
    }
}

#[test]
fn bench_w3_saturation() {
    if !shootout_enabled() {
        return;
    }
    let _guard = lock(&super::tests::POOL_LOCK);
    eprintln!("=== W3: Contention Saturation Floor (64 B Shared[u64], 1W x 7R, 500 ms) ===");
    for &(label, if_newer) in &[("read", false), ("read_if_newer", true)] {
        let r = run_w3(if_newer, 500);
        eprintln!(
            "W3 mode={label}: pubs={} ({:.2}M/s) w_p50={:.1}ns w_p99={:.1}ns w_p99.9={:.1}ns w_max={:.1}ns | \
             agg_reads={:.2}M/s r_p50={:.1}ns r_p99={:.1}ns r_p99.9={:.1}ns r_max={:.1}ns min_r={} max_r={}",
            r.publishes,
            r.pub_ops_s / 1e6,
            r.w_lat.p50,
            r.w_lat.p99,
            r.w_lat.p999,
            r.w_lat.max,
            r.agg_reads_s / 1e6,
            r.r_lat.p50,
            r.r_lat.p99,
            r.r_lat.p999,
            r.r_lat.max,
            r.min_r,
            r.max_r,
        );
    }
}

#[test]
fn bench_w4_stalled_reader() {
    if !shootout_enabled() {
        return;
    }
    let _guard = lock(&super::tests::POOL_LOCK);
    eprintln!("=== W4: Stalled-Reader + Tight Limit + Writer Exit + Undelivered Drop ===");
    let r = run_w4(1000, 50);
    eprintln!(
        "W4 expected_2ver={}B peak_writer={}B owner_after_exit={}B owner_after_r1_drop={}B \
         final_leak={}B undeliv_leak={}B | R2_reads={} p50={:.1}ns p99={:.1}ns p99.9={:.1}ns max={:.1}ns",
        r.expected_2ver,
        r.peak_writer,
        r.after_exit,
        r.after_r1_drop,
        r.final_leak,
        r.undeliv_leak,
        r.r2_reads,
        r.r2_lat.p50,
        r.r2_lat.p99,
        r.r2_lat.p999,
        r.r2_lat.max,
    );
}

#[test]
fn bench_w5_prod_and_conn_baseline() {
    if !shootout_enabled() {
        return;
    }
    let _guard = lock(&super::tests::POOL_LOCK);
    let record_cfg = cfg!(feature = "record");
    assert_eq!(
        crate::units::launch(1, 2, 0, 0, &|| {
            let [n, ns] = crate::units_lang::bench::run(100_000);
            eprintln!(
                "W5 units_lang_bench (record_cfg={record_cfg}): n={n} ns_per_rt={:.1}",
                ns as f64 / n.max(1) as f64
            );
            0
        }),
        0
    );
    let ci = w1_w2::run_w2(w1_w2::W2Mode::PostedIfNewer, 8, 500);
    let cr = w1_w2::run_w2(w1_w2::W2Mode::PostedRead, 8, 500);
    eprintln!(
        "W5 W2-1x8 (record_cfg={record_cfg}, recording=OFF): \
         read_if_newer agg={:.2}M/s mean={:.2}ns p50={:.2}ns p99={:.2}ns | \
         read agg={:.2}M/s mean={:.1}ns p50={:.1}ns p99={:.1}ns",
        ci.agg_ops_s / 1e6,
        ci.mean_ns,
        ci.lat.p50,
        ci.lat.p99,
        cr.agg_ops_s / 1e6,
        cr.mean_ns,
        cr.lat.p50,
        cr.lat.p99,
    );
}
