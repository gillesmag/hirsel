use super::*;
use crate::{
    causes, context,
    shared::{hirsel_core_shared_new, hirsel_core_shared_release, hirsel_core_shared_share},
    tasks::{
        self, Join, SchedulerProvider, hirsel_core_join,
        layout::{TaskLayout, ValueLayout},
        run_root,
    },
    unit::{cross::Cross, spawn::SpawnEntry},
    units_lang::{
        ClientH, hirsel_core_client_drop, hirsel_core_conn_new, hirsel_core_conn_receive,
        hirsel_core_conn_send, hirsel_core_inbox_drop, hirsel_core_spawn_unit,
    },
};
use hirsel_core_layout::{
    charge,
    cross::{CLIENT, POSTED_PUBLISHER, POSTED_READER},
};
use std::sync::{
    Mutex as StdMutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(super) static POOL_LOCK: StdMutex<()> = StdMutex::new(());

const PLAIN_U64_CHARGE: u64 = charge::SHARED_NODE + 8;

fn cross_plain(bytes: u64) -> Cross {
    Cross {
        bytes,
        owners: ptr::null(),
        count: 0,
        at: 0,
        len: bytes,
    }
}

fn value_layout(bytes: usize) -> ValueLayout {
    ValueLayout {
        bytes,
        align: 8,
        logical: bytes as u64,
        clean: None,
    }
}

fn run_root_fn(root_limit: u64, body: tasks::layout::Body) -> u8 {
    let mut ctx = context::new(root_limit);
    causes::task_start(&mut ctx).expect("start root causes");
    let mut arg = 0u64;
    let mut out = 0u64;
    // SAFETY: pinned stack context and arg/out slots live for the entire root run.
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

unsafe fn make_shared_u64(c: *mut Context, val: u64) -> *mut u8 {
    let desc = cross_plain(8);
    // SAFETY: `c` is a live task context; `val` is initialized for 8 bytes.
    let made =
        unsafe { hirsel_core_shared_new(c, (&raw const val).cast(), &desc, PLAIN_U64_CHARGE) };
    assert!(!made.node.is_null(), "shared_new failed");
    made.node
}

unsafe fn read_shared_u64(node: *mut u8) -> u64 {
    // SAFETY: `node` points at the 8-byte atomic refcount followed by the u64 payload.
    unsafe { node.add(8).cast::<u64>().read_unaligned() }
}

#[test]
fn posted_new_refuses_under_63_byte_bound_leaving_first_intact() {
    unsafe extern "C" fn body(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
        // SAFETY: live root task context.
        unsafe {
            let before = (*c).available();
            let first = make_shared_u64(c, 0xDEAD_BEEF_CAFE_BABE);
            assert_eq!((*c).available(), before - PLAIN_U64_CHARGE);

            (*c).limit_enter(charge::POSTED_ROOT - 1)
                .expect("enter 63-byte bound");
            let refused = hirsel_core_posted_new(c, first);
            assert!(refused.publisher.is_null());
            assert!(refused.reader.is_null());
            assert_eq!(refused.available, charge::POSTED_ROOT - 1);
            (*c).limit_exit();

            assert_eq!(read_shared_u64(first), 0xDEAD_BEEF_CAFE_BABE);
            assert_eq!((*c).available(), before - PLAIN_U64_CHARGE);

            (*c).limit_enter(charge::POSTED_ROOT)
                .expect("enter 64-byte bound");
            let ok = hirsel_core_posted_new(c, first);
            assert!(!ok.publisher.is_null());
            assert_eq!(ok.publisher, ok.reader);
            assert_eq!(ok.available, 0);

            let snap = hirsel_core_posted_read(ok.reader);
            assert_eq!(snap.version, 1);
            assert_eq!(read_shared_u64(snap.node), 0xDEAD_BEEF_CAFE_BABE);
            hirsel_core_shared_release(c, snap.node);

            hirsel_core_posted_publisher_drop(c, ok.publisher);
            hirsel_core_posted_reader_drop(c, ok.reader);
            (*c).limit_exit();
            assert_eq!((*c).available(), before);
            0
        }
    }
    assert_eq!(run_root_fn(1 << 20, body), 0);
}

#[test]
fn posted_basic_lifecycle_same_shared_republish_and_reader_clone() {
    unsafe extern "C" fn body(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
        // SAFETY: live root task context.
        unsafe {
            let before = (*c).available();
            let first = make_shared_u64(c, 10);
            let made = hirsel_core_posted_new(c, first);
            assert!(!made.publisher.is_null());

            let s1 = hirsel_core_posted_read(made.reader);
            assert_eq!(s1.version, 1);
            assert_eq!(read_shared_u64(s1.node), 10);

            let none = hirsel_core_posted_read_if_newer(made.reader, 1);
            assert_eq!(none.version, 0);
            assert!(none.node.is_null());
            let none_hi = hirsel_core_posted_read_if_newer(made.reader, u64::MAX);
            assert_eq!(none_hi.version, 0);
            assert!(none_hi.node.is_null());

            let s1b = hirsel_core_posted_read_if_newer(made.reader, 0);
            assert_eq!(s1b.version, 1);
            assert_eq!(read_shared_u64(s1b.node), 10);
            hirsel_core_shared_release(c, s1b.node);

            let v2_node = make_shared_u64(c, 20);
            let v2 = hirsel_core_posted_publish(c, made.publisher, v2_node);
            assert_eq!(v2, 2);

            assert_eq!(read_shared_u64(s1.node), 10);
            hirsel_core_shared_release(c, s1.node);

            let s2 = hirsel_core_posted_read_if_newer(made.reader, 1);
            assert_eq!(s2.version, 2);
            assert_eq!(read_shared_u64(s2.node), 20);
            let same_again = hirsel_core_shared_share(s2.node);
            let v3 = hirsel_core_posted_publish(c, made.publisher, same_again);
            assert_eq!(v3, 3);
            hirsel_core_shared_release(c, s2.node);

            let r2 = hirsel_core_posted_reader(made.reader);
            hirsel_core_posted_publisher_drop(c, made.publisher);

            let s3a = hirsel_core_posted_read(made.reader);
            let s3b = hirsel_core_posted_read_if_newer(r2, 2);
            assert_eq!(s3a.version, 3);
            assert_eq!(s3b.version, 3);
            assert_eq!(read_shared_u64(s3a.node), 20);
            assert_eq!(read_shared_u64(s3b.node), 20);
            hirsel_core_shared_release(c, s3a.node);
            hirsel_core_shared_release(c, s3b.node);

            hirsel_core_posted_reader_drop(c, made.reader);
            hirsel_core_posted_reader_drop(c, r2);
            assert_eq!((*c).available(), before);
            0
        }
    }
    assert_eq!(run_root_fn(1 << 20, body), 0);
}

#[repr(C)]
struct PostedPair {
    publisher: *mut PostedRoot,
    reader: *mut PostedRoot,
}

const PAIR_OWNERS: [[u64; 4]; 2] = [[0, POSTED_PUBLISHER, 0, 0], [8, POSTED_READER, 0, 0]];

fn cross_posted_pair() -> Cross {
    Cross {
        bytes: 16,
        owners: PAIR_OWNERS.as_ptr(),
        count: 2,
        at: 0,
        len: 16,
    }
}

#[test]
fn posted_undelivered_conn_item_drop_reclaims_root_and_shared() {
    unsafe extern "C" fn body(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
        // SAFETY: live root task context.
        unsafe {
            let before = (*c).available();
            let desc = cross_posted_pair();
            let ch = hirsel_core_conn_new(c, 2, 0, &desc, 16, 0);
            assert!(!ch.inbox.is_null());

            let first = make_shared_u64(c, 999);
            let reg = hirsel_core_posted_new(c, first);
            assert!(!reg.publisher.is_null());

            let mut item = PostedPair {
                publisher: reg.publisher,
                reader: reg.reader,
            };
            let sent = hirsel_core_conn_send(c, ch.client, (&raw mut item).cast(), 0, false);
            assert_eq!((sent.status, sent.outcome), (0, 0));

            hirsel_core_client_drop(c, ch.client);
            hirsel_core_inbox_drop(c, ch.inbox);

            assert_eq!((*c).available(), before);
            0
        }
    }
    assert_eq!(run_root_fn(1 << 20, body), 0);
}

const READER_OWNER: [[u64; 4]; 1] = [[0, POSTED_READER, 0, 0]];

fn cross_reader() -> Cross {
    Cross {
        bytes: 8,
        owners: READER_OWNER.as_ptr(),
        count: 1,
        at: 0,
        len: 8,
    }
}

unsafe extern "C" fn helper_make_posted(c: *mut Context, out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: live helper context; `out` is writable for one `*mut PostedRoot`.
    unsafe {
        let v1 = make_shared_u64(c, 111);
        let reg = hirsel_core_posted_new(c, v1);
        assert!(!reg.publisher.is_null());
        let v2 = make_shared_u64(c, 777);
        assert_eq!(hirsel_core_posted_publish(c, reg.publisher, v2), 2);
        hirsel_core_posted_publisher_drop(c, reg.publisher);
        out.cast::<*mut PostedRoot>().write(reg.reader);
        0
    }
}

#[test]
fn posted_leads_to_local_reclaim_after_helper_exit() {
    let _guard = POOL_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    unsafe extern "C" fn parent(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
        // SAFETY: live root task context on pool.
        unsafe {
            let before = (*c).available();
            let entry = SpawnEntry {
                bridge: helper_make_posted,
                adapter: 0,
                layout: TaskLayout {
                    input: value_layout(0),
                    result: value_layout(8),
                },
                x: cross_plain(0),
                r: cross_reader(),
            };
            let mut input_slot = 0u64;
            let spawned =
                hirsel_core_spawn_unit(c, 0, 8192, (&raw mut input_slot).cast(), &entry, 0);
            assert!(!spawned.task.is_null());

            let mut reader: *mut PostedRoot = ptr::null_mut();
            let j: Join = hirsel_core_join(c, spawned.task, (&raw mut reader).cast(), 0);
            assert_eq!((j.kind, j.status), (0, 0));
            assert!(!reader.is_null());

            assert_eq!(
                (*c).available(),
                before - charge::POSTED_ROOT - PLAIN_U64_CHARGE
            );

            let u = crate::units_lang::unit();
            assert!((*(*reader).home).leads_to(&u.ctx.port));

            let snap = hirsel_core_posted_read(reader);
            assert_eq!(snap.version, 2);
            assert_eq!(read_shared_u64(snap.node), 777);
            hirsel_core_shared_release(c, snap.node);

            hirsel_core_posted_reader_drop(c, reader);
            assert!(
                !crate::units_lang::unit().ctx.port.pending(),
                "leads_to reclaim must happen locally without queueing a PostedRelease arrival"
            );
            assert_eq!((*c).available(), before);

            let spawned2 =
                hirsel_core_spawn_unit(c, 0, 8192, (&raw mut input_slot).cast(), &entry, 0);
            assert!(!spawned2.task.is_null());
            crate::units_lang::abandon(c, spawned2.task);
            assert_eq!((*c).available(), before);
            0
        }
    }
    let status = crate::units::launch(1, 2, 0, 0, &|| run_root_fn(1 << 20, parent));
    assert_eq!(status, 0);
}

#[repr(C)]
struct ReaderJob {
    reader: *mut PostedRoot,
    gate: *mut ClientH,
}

const READER_JOB_OWNERS: [[u64; 4]; 2] = [[0, POSTED_READER, 0, 0], [8, CLIENT, 0, 0]];

fn cross_reader_job() -> Cross {
    Cross {
        bytes: 16,
        owners: READER_JOB_OWNERS.as_ptr(),
        count: 2,
        at: 0,
        len: 16,
    }
}

static CONCURRENT_DONE: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn concurrent_reader_helper(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: live helper context; `input` holds `ReaderJob`.
    unsafe {
        let job = input.cast::<ReaderJob>().read();
        let mut last_ver = 0u64;
        let mut reads = 0u64;
        let mut ping = 1u64;
        let sent = hirsel_core_conn_send(c, job.gate, (&raw mut ping).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        let mut iter = 0u64;
        while !CONCURRENT_DONE.load(Ordering::Acquire) || iter < 64 {
            iter += 1;
            let snap = if iter % 2 == 0 {
                hirsel_core_posted_read_if_newer(job.reader, last_ver)
            } else {
                hirsel_core_posted_read(job.reader)
            };
            if snap.version != 0 {
                assert!(snap.version >= last_ver, "non-monotonic posted version");
                let val = read_shared_u64(snap.node);
                assert!(val >= 1, "corrupted Shared payload");
                last_ver = snap.version;
                reads += 1;
                hirsel_core_shared_release(c, snap.node);
            }
            if iter % 64 == 0 {
                let extra = hirsel_core_posted_reader(job.reader);
                let s = hirsel_core_posted_read(extra);
                assert!(s.version >= last_ver);
                hirsel_core_shared_release(c, s.node);
                hirsel_core_posted_reader_drop(c, extra);
                crate::tasks::checkpoint();
            }
            if CONCURRENT_DONE.load(Ordering::Acquire) && iter >= 64 {
                break;
            }
        }
        let final_snap = hirsel_core_posted_read(job.reader);
        assert!(final_snap.version >= last_ver);
        hirsel_core_shared_release(c, final_snap.node);

        hirsel_core_posted_reader_drop(c, job.reader);
        hirsel_core_client_drop(c, job.gate);
        out.cast::<u64>().write(reads);
        0
    }
}

#[test]
fn posted_concurrent_publish_read_read_if_newer_and_drop_race() {
    let _guard = POOL_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    CONCURRENT_DONE.store(false, Ordering::Release);

    unsafe extern "C" fn publisher_root(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
        // SAFETY: live root task context on 4-worker pool.
        unsafe {
            let before = (*c).available();
            let u64_desc = cross_plain(8);
            let gate = hirsel_core_conn_new(c, 4, 0, &u64_desc, 8, 0);
            assert!(!gate.inbox.is_null());

            let first = make_shared_u64(c, 1);
            let reg = hirsel_core_posted_new(c, first);
            assert!(!reg.publisher.is_null());

            let entry = SpawnEntry {
                bridge: concurrent_reader_helper,
                adapter: 0,
                layout: TaskLayout {
                    input: value_layout(16),
                    result: value_layout(8),
                },
                x: cross_reader_job(),
                r: cross_plain(8),
            };
            let mut helpers = Vec::new();
            for _ in 0..3 {
                let mut job = ReaderJob {
                    reader: hirsel_core_posted_reader(reg.reader),
                    gate: crate::units_lang::hirsel_core_conn_client(gate.client),
                };
                let spawned = hirsel_core_spawn_unit(c, 0, 16384, (&raw mut job).cast(), &entry, 0);
                assert!(!spawned.task.is_null());
                helpers.push(spawned.task);
            }
            hirsel_core_client_drop(c, gate.client);
            hirsel_core_posted_reader_drop(c, reg.reader);

            for _ in 0..3 {
                let mut ready = 0u64;
                let rec = hirsel_core_conn_receive(c, gate.inbox, (&raw mut ready).cast(), 0, true);
                assert_eq!(rec.code_and_requested, 0);
                assert_eq!(ready, 1);
            }

            let mut last_reusable = make_shared_u64(c, 2);
            for i in 2..=1_500u64 {
                let node = if i % 10 == 0 {
                    hirsel_core_shared_share(last_reusable)
                } else {
                    hirsel_core_shared_release(c, last_reusable);
                    let fresh = make_shared_u64(c, i);
                    last_reusable = hirsel_core_shared_share(fresh);
                    fresh
                };
                let ver = hirsel_core_posted_publish(c, reg.publisher, node);
                assert_eq!(ver, i);
            }
            hirsel_core_shared_release(c, last_reusable);

            CONCURRENT_DONE.store(true, Ordering::Release);
            hirsel_core_posted_publisher_drop(c, reg.publisher);

            let mut total_reads = 0u64;
            for h in helpers {
                let mut reads = 0u64;
                let j: Join = hirsel_core_join(c, h, (&raw mut reads).cast(), 0);
                assert_eq!((j.kind, j.status), (0, 0));
                total_reads += reads;
            }
            assert!(total_reads > 0);
            hirsel_core_inbox_drop(c, gate.inbox);

            let u = crate::units_lang::unit();
            crate::units_lang::pump(u);
            assert_eq!((*c).available(), before);
            0
        }
    }
    let status = crate::units::launch(1, 4, 0, 0, &|| run_root_fn(4 << 20, publisher_root));
    assert_eq!(status, 0);
}

const SC_ROUNDS: u64 = 2_000;
static SC_START_PHASE: AtomicU64 = AtomicU64::new(0);
static SC_HELPER_READY: AtomicU64 = AtomicU64::new(0);
static SC_HELPER_DONE: AtomicU64 = AtomicU64::new(0);
static SC_HELPER_NONE: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct ScInput {
    pub_r2: *mut PostedRoot,
    rdr_r1: *mut PostedRoot,
}

const SC_INPUT_OWNERS: [[u64; 4]; 2] = [[0, POSTED_PUBLISHER, 0, 0], [8, POSTED_READER, 0, 0]];

fn cross_sc_input() -> Cross {
    Cross {
        bytes: 16,
        owners: SC_INPUT_OWNERS.as_ptr(),
        count: 2,
        at: 0,
        len: 16,
    }
}

unsafe extern "C" fn sc_helper(c: *mut Context, _out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: live helper context; `input` holds `(Publisher(R2), Reader(R1))`.
    unsafe {
        let sc = input.cast::<ScInput>().read();
        for round in 1..=SC_ROUNDS {
            let next_val = make_shared_u64(c, round + 1);
            SC_HELPER_READY.store(round, Ordering::Release);
            while SC_START_PHASE.load(Ordering::Acquire) < round {
                crate::tasks::checkpoint();
                std::hint::spin_loop();
            }
            let ver = hirsel_core_posted_publish(c, sc.pub_r2, next_val);
            assert_eq!(ver, round + 1);
            let snap = hirsel_core_posted_read_if_newer(sc.rdr_r1, round);
            let saw_none = snap.version == 0;
            if !saw_none {
                hirsel_core_shared_release(c, snap.node);
            }
            SC_HELPER_NONE.store(saw_none, Ordering::Relaxed);
            SC_HELPER_DONE.store(round, Ordering::Release);
        }
        hirsel_core_posted_publisher_drop(c, sc.pub_r2);
        hirsel_core_posted_reader_drop(c, sc.rdr_r1);
        0
    }
}

#[test]
fn posted_cross_register_seqcst_never_both_none() {
    let _guard = POOL_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    SC_START_PHASE.store(0, Ordering::SeqCst);
    SC_HELPER_READY.store(0, Ordering::SeqCst);
    SC_HELPER_DONE.store(0, Ordering::SeqCst);
    SC_HELPER_NONE.store(false, Ordering::SeqCst);

    unsafe extern "C" fn sc_root(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
        // SAFETY: live root task context on 2-worker pool.
        unsafe {
            let before = (*c).available();
            let r1 = hirsel_core_posted_new(c, make_shared_u64(c, 1));
            let r2 = hirsel_core_posted_new(c, make_shared_u64(c, 1));
            assert!(!r1.publisher.is_null() && !r2.publisher.is_null());

            let entry = SpawnEntry {
                bridge: sc_helper,
                adapter: 0,
                layout: TaskLayout {
                    input: value_layout(16),
                    result: value_layout(0),
                },
                x: cross_sc_input(),
                r: cross_plain(0),
            };
            let mut input = ScInput {
                pub_r2: r2.publisher,
                rdr_r1: r1.reader,
            };
            let spawned = hirsel_core_spawn_unit(c, 0, 1 << 20, (&raw mut input).cast(), &entry, 0);
            assert!(!spawned.task.is_null());

            for round in 1..=SC_ROUNDS {
                let next_val = make_shared_u64(c, round + 1);
                while SC_HELPER_READY.load(Ordering::Acquire) < round {
                    crate::tasks::checkpoint();
                    std::thread::yield_now();
                }
                SC_START_PHASE.store(round, Ordering::Release);

                let ver = hirsel_core_posted_publish(c, r1.publisher, next_val);
                assert_eq!(ver, round + 1);
                let snap = hirsel_core_posted_read_if_newer(r2.reader, round);
                let root_none = snap.version == 0;
                if !root_none {
                    hirsel_core_shared_release(c, snap.node);
                }

                while SC_HELPER_DONE.load(Ordering::Acquire) < round {
                    crate::tasks::checkpoint();
                    std::thread::yield_now();
                }
                let helper_none = SC_HELPER_NONE.load(Ordering::Relaxed);
                assert!(
                    !(root_none && helper_none),
                    "SeqCst StoreLoad anomaly at round {round}: both units observed None"
                );
            }

            hirsel_core_posted_publisher_drop(c, r1.publisher);
            hirsel_core_posted_reader_drop(c, r2.reader);

            let mut out_slot = 0u64;
            let j: Join = hirsel_core_join(c, spawned.task, (&raw mut out_slot).cast(), 0);
            assert_eq!((j.kind, j.status), (0, 0));

            let u = crate::units_lang::unit();
            crate::units_lang::pump(u);
            assert_eq!((*c).available(), before);
            0
        }
    }
    let status = crate::units::launch(1, 2, 0, 0, &|| run_root_fn(4 << 20, sc_root));
    assert_eq!(status, 0);
}

// Host-bridge stubs so `hirsel-rt-kernel-unittest` can link `units_lang` helpers
// without pulling in `hirsel-rt-host` (exact mirror of `hirsel-rt-sim/src/sim_tests.rs`).
mod test_host_stubs {
    use crate::{
        Context,
        funding::{Payer, charge::HandedOver},
        provider::Provider,
        readiness::Readies,
        tasks::channel_clock::{Arm, ChannelClock},
        unit::{
            files::{Grants, Sockets, UnitFiles},
            ledger::conn::Client,
            sockets::CrossingSockets,
        },
    };
    use std::ptr;

    #[unsafe(export_name = "hirsel_rt_unit_files_grants")]
    unsafe fn hirsel_rt_unit_files_grants(_context: *const Context) -> Option<Grants> {
        None
    }

    #[unsafe(export_name = "hirsel_rt_unit_files_open")]
    fn hirsel_rt_unit_files_open(_grants: Option<&Grants>) -> *mut Sockets {
        ptr::null_mut()
    }

    #[unsafe(export_name = "hirsel_rt_unit_files_hand_over")]
    unsafe fn hirsel_rt_unit_files_hand_over(_files: &UnitFiles, _payer: Payer) -> HandedOver {
        Vec::new()
    }

    #[unsafe(export_name = "hirsel_rt_unit_files_close")]
    unsafe fn hirsel_rt_unit_files_close(_files: *mut Sockets, _context: *mut Context) {}

    #[unsafe(export_name = "hirsel_rt_unit_files_detach")]
    unsafe fn hirsel_rt_unit_files_detach(
        _files: *mut Sockets,
        _keys: &[u64],
    ) -> Option<CrossingSockets> {
        None
    }

    #[unsafe(export_name = "hirsel_rt_unit_conn_opened")]
    fn hirsel_rt_unit_conn_opened(_client: &Client) {}

    #[unsafe(export_name = "hirsel_rt_channel_clock_of")]
    unsafe fn hirsel_rt_channel_clock_of(
        _provider: &Provider,
        _handle: u64,
    ) -> Option<ChannelClock> {
        None
    }

    #[unsafe(export_name = "hirsel_rt_channel_clock_arm")]
    unsafe fn hirsel_rt_channel_clock_arm(
        _clock: ChannelClock,
        _at: u64,
        _observed: bool,
        _readies: &Readies,
        _token: u64,
    ) -> Option<Arm> {
        None
    }

    #[unsafe(export_name = "hirsel_rt_provider_os_epoch")]
    fn hirsel_rt_provider_os_epoch(_provider: &Provider) -> Option<u64> {
        None
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn hirsel_core_capability_provider(
        _context: *const Context,
        _handle: u64,
    ) -> *const Provider {
        ptr::null()
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn hirsel_core_capability_handle(
        _context: *const Context,
        _handle: u64,
    ) -> u64 {
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn hirsel_core_media_drop(_context: *mut Context, _handle: u64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn hirsel_core_socket_drop(_context: *mut Context, _key: u64) {}
}
