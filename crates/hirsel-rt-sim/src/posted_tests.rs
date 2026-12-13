use crate::{
    CrossingKind, SimCoordinator, SimProfile, SimRunOutcome, launch_sim_with,
    sim_tests::{SIM_POOL_LOCK, cross_client, cross_plain, run_root_fn, value_layout},
};
use hirsel_rt_kernel::{
    Context,
    posted::{
        PostedRoot, hirsel_core_posted_new, hirsel_core_posted_publish,
        hirsel_core_posted_publisher_drop, hirsel_core_posted_read,
        hirsel_core_posted_read_if_newer, hirsel_core_posted_reader_drop,
    },
    shared::{hirsel_core_shared_new, hirsel_core_shared_release},
    tasks::{Join, check_cancel, hirsel_core_cancel, hirsel_core_join, layout::TaskLayout},
    unit::{cross::Cross, spawn::SpawnEntry},
    units_lang::{
        ClientH, hirsel_core_client_drop, hirsel_core_conn_new, hirsel_core_conn_receive,
        hirsel_core_conn_send, hirsel_core_inbox_drop, hirsel_core_spawn_unit,
    },
};
use std::{
    ptr,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

const POSTED_ROOT: u64 = 64;
const SHARED_NODE: u64 = 40;
const CLIENT: u64 = 1;
const POSTED_READER: u64 = 130;

const PAYLOAD_BYTES: u64 = 128;
const SHARED_CHARGE: u64 = SHARED_NODE + PAYLOAD_BYTES;
// Fits ONE `PostedRoot` (64 B), NOT TWO (128 B).
const TIGHT_POSTED_ROOT_LIMIT: u64 = POSTED_ROOT + 32;

const READER_OWNER: [[u64; 4]; 1] = [[0, POSTED_READER, 0, 0]];
const CLIENT_PAIR_OWNERS: [[u64; 4]; 2] = [[0, CLIENT, 0, 0], [8, CLIENT, 0, 0]];

fn cross_reader() -> Cross {
    Cross {
        bytes: 8,
        owners: READER_OWNER.as_ptr(),
        count: 1,
        at: 0,
        len: 8,
    }
}

fn cross_client_pair() -> Cross {
    Cross {
        bytes: 16,
        owners: CLIENT_PAIR_OWNERS.as_ptr(),
        count: 2,
        at: 0,
        len: 16,
    }
}

unsafe fn make_payload(c: *mut Context, tag: u64) -> *mut u8 {
    let desc = cross_plain(PAYLOAD_BYTES);
    let mut words = [0u64; (PAYLOAD_BYTES / 8) as usize];
    words[0] = tag;
    // SAFETY: `c` is live; `words` holds `PAYLOAD_BYTES`.
    let made = unsafe { hirsel_core_shared_new(c, words.as_ptr().cast(), &desc, SHARED_CHARGE) };
    made.node
}

static SIM_READER_FIRST_VER: AtomicU64 = AtomicU64::new(0);
static SIM_SECOND_POSTED_OK: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct HandshakeInput {
    send_reader_client: *mut ClientH,
    done: *mut ClientH,
}

unsafe extern "C" fn posted_sim_reader(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` transfers two `Client` handles.
    unsafe {
        let inp = input.cast::<HandshakeInput>().read();
        let reader_desc = cross_reader();
        let rx_ch = hirsel_core_conn_new(c, 1, 0, &reader_desc, 8, 0);
        assert!(!rx_ch.inbox.is_null());

        let mut back = rx_ch.client;
        let sent =
            hirsel_core_conn_send(c, inp.send_reader_client, (&raw mut back).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        let mut reader: *mut PostedRoot = ptr::null_mut();
        let rec = hirsel_core_conn_receive(c, rx_ch.inbox, (&raw mut reader).cast(), 0, true);
        assert_eq!(rec.code_and_requested, 0);
        assert!(!reader.is_null());

        let snap1 = hirsel_core_posted_read(reader);
        SIM_READER_FIRST_VER.store(snap1.version, Ordering::Relaxed);
        let first_val = snap1.node.add(8).cast::<u64>().read_unaligned();
        hirsel_core_shared_release(c, snap1.node);

        let snap2 = hirsel_core_posted_read_if_newer(reader, snap1.version);
        let final_ver = if snap2.version != 0 {
            let v = snap2.version;
            hirsel_core_shared_release(c, snap2.node);
            v
        } else {
            snap1.version
        };

        hirsel_core_posted_reader_drop(c, reader);

        let mut msg = final_ver;
        let sent_done = hirsel_core_conn_send(c, inp.done, (&raw mut msg).cast(), 0, true);
        assert_eq!((sent_done.status, sent_done.outcome), (0, 0));

        hirsel_core_client_drop(c, inp.send_reader_client);
        hirsel_core_client_drop(c, inp.done);
        hirsel_core_inbox_drop(c, rx_ch.inbox);
        out.cast::<u64>().write(first_val);
        0
    }
}

unsafe extern "C" fn posted_sim_producer_root(
    c: *mut Context,
    out: *mut u8,
    _input: *mut u8,
) -> u8 {
    // SAFETY: live root context on single-worker sim.
    unsafe {
        let client_desc = cross_client();
        let handshake = hirsel_core_conn_new(c, 1, 0, &client_desc, 8, 0);
        let u64_desc = cross_plain(8);
        let done_ch = hirsel_core_conn_new(c, 1, 0, &u64_desc, 8, 0);
        assert!(!handshake.inbox.is_null() && !done_ch.inbox.is_null());

        let mut arg = HandshakeInput {
            send_reader_client: handshake.client,
            done: done_ch.client,
        };
        let entry = SpawnEntry {
            bridge: posted_sim_reader,
            adapter: 0,
            layout: TaskLayout {
                input: value_layout(16),
                result: value_layout(8),
            },
            x: cross_client_pair(),
            r: cross_plain(8),
        };
        let spawned = hirsel_core_spawn_unit(c, 0, 8192, (&raw mut arg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());

        let mut to_reader: *mut ClientH = ptr::null_mut();
        let rec =
            hirsel_core_conn_receive(c, handshake.inbox, (&raw mut to_reader).cast(), 0, true);
        assert_eq!(rec.code_and_requested, 0);

        let v1 = make_payload(c, 0x1111);
        let v2 = make_payload(c, 0x2222);
        let v3 = make_payload(c, 0x3333);
        assert!(!v1.is_null() && !v2.is_null() && !v3.is_null());

        (*c).limit_enter(TIGHT_POSTED_ROOT_LIMIT)
            .expect("enter tight 96-byte posted root bound");

        let reg1 = hirsel_core_posted_new(c, v1);
        assert!(!reg1.publisher.is_null());

        let mut rdr = reg1.reader;
        let sent = hirsel_core_conn_send(c, to_reader, (&raw mut rdr).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        assert_eq!(hirsel_core_posted_publish(c, reg1.publisher, v2), 2);
        hirsel_core_posted_publisher_drop(c, reg1.publisher);

        let mut reported = 0u64;
        let probe =
            hirsel_core_conn_receive(c, done_ch.inbox, (&raw mut reported).cast(), 0, false);
        let got_done_early = (probe.code_and_requested & 0xff) == 0;

        let reg2 = hirsel_core_posted_new(c, v3);
        let second_ok = !reg2.publisher.is_null();
        SIM_SECOND_POSTED_OK.store(second_ok, Ordering::Relaxed);
        if second_ok {
            hirsel_core_posted_publisher_drop(c, reg2.publisher);
            hirsel_core_posted_reader_drop(c, reg2.reader);
        } else {
            hirsel_core_shared_release(c, v3);
        }

        if !got_done_early {
            let rec_done =
                hirsel_core_conn_receive(c, done_ch.inbox, (&raw mut reported).cast(), 0, true);
            assert_eq!(rec_done.code_and_requested, 0);
        }
        assert!(reported == 1 || reported == 2);

        hirsel_core_client_drop(c, to_reader);
        let mut joined_val = 0u64;
        let j: Join = hirsel_core_join(c, spawned.task, (&raw mut joined_val).cast(), 0);
        assert_eq!((j.kind, j.status), (0, 0));
        assert!(joined_val == 0x1111 || joined_val == 0x2222);

        hirsel_core_inbox_drop(c, handshake.inbox);
        hirsel_core_inbox_drop(c, done_ch.inbox);
        (*c).limit_exit();

        out.cast::<u64>().write(u64::from(second_ok));
        0
    }
}

#[test]
fn posted_register_sim_explores_publish_read_and_delayed_refund_deterministically() {
    let _guard = SIM_POOL_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let run_seed = |seed: u64| {
        SIM_READER_FIRST_VER.store(0, Ordering::Relaxed);
        SIM_SECOND_POSTED_OK.store(false, Ordering::Relaxed);
        let mut coord = SimCoordinator::new(seed);
        coord.enable_recording(true);
        let res = launch_sim_with(coord, 1, 1 << 20, &|| {
            run_root_fn(1 << 20, posted_sim_producer_root)
        })
        .expect("launch_sim_with");
        assert_eq!(res.outcome, SimRunOutcome::Exited(0));
        let digest = res
            .coordinator
            .recorder
            .as_ref()
            .expect("recorder enabled")
            .trace_digest(&res.coordinator.crossing_log);
        let script = res
            .coordinator
            .recorder
            .as_ref()
            .expect("recorder enabled")
            .to_script();
        (
            SIM_READER_FIRST_VER.load(Ordering::Relaxed),
            SIM_SECOND_POSTED_OK.load(Ordering::Relaxed),
            digest,
            script,
            res.coordinator.crossing_log.clone(),
        )
    };

    let (ver_a, ok_a, digest_a, script_a, log_a) = run_seed(0x42);
    let (ver_b, ok_b, digest_b, _script_b, log_b) = run_seed(0x42);
    assert_eq!(ver_a, ver_b);
    assert_eq!(ok_a, ok_b);
    assert_eq!(digest_a, digest_b);
    assert_eq!(log_a, log_b);

    SIM_READER_FIRST_VER.store(0, Ordering::Relaxed);
    SIM_SECOND_POSTED_OK.store(false, Ordering::Relaxed);
    let replay_coord = SimCoordinator::with_script(0x42, SimProfile::from_seed(0x42), script_a);
    let replay = launch_sim_with(replay_coord, 1, 1 << 20, &|| {
        run_root_fn(1 << 20, posted_sim_producer_root)
    })
    .expect("script replay");
    assert_eq!(replay.outcome, SimRunOutcome::Exited(0));
    assert_eq!(SIM_READER_FIRST_VER.load(Ordering::Relaxed), ver_a);
    assert_eq!(SIM_SECOND_POSTED_OK.load(Ordering::Relaxed), ok_a);
    assert_eq!(replay.coordinator.crossing_log, log_a);

    let mut saw_pub_crossing = false;
    let mut saw_read_crossing = false;
    let mut saw_last_release_crossing = false;
    let mut saw_v1 = false;
    let mut saw_v2 = false;
    let mut saw_second_ok = false;
    let mut saw_second_capacity = false;
    for seed in 0..120u64 {
        let (first_ver, second_ok, _, _, log) = run_seed(seed);
        if first_ver == 1 {
            saw_v1 = true;
        } else if first_ver == 2 {
            saw_v2 = true;
        }
        if second_ok {
            saw_second_ok = true;
        } else {
            saw_second_capacity = true;
        }
        for rec in &log {
            match rec.point.kind {
                CrossingKind::RegisterPublish(_) => saw_pub_crossing = true,
                CrossingKind::RegisterRead(_) => saw_read_crossing = true,
                CrossingKind::RegisterLastRelease(_) => saw_last_release_crossing = true,
                _ => {}
            }
        }
        if saw_pub_crossing
            && saw_read_crossing
            && saw_last_release_crossing
            && saw_v1
            && saw_v2
            && saw_second_ok
            && saw_second_capacity
        {
            break;
        }
    }
    assert!(saw_pub_crossing, "expected RegisterPublish crossings");
    assert!(saw_read_crossing, "expected RegisterRead crossings");
    assert!(
        saw_last_release_crossing,
        "expected RegisterLastRelease crossings"
    );
    assert!(
        saw_v1 && saw_v2,
        "expected sim to explore both stale v1 ({saw_v1}) and published v2 ({saw_v2}) reads"
    );
    assert!(
        saw_second_ok && saw_second_capacity,
        "expected sim to explore both immediate ({saw_second_ok}) and delayed PostedRefund ({saw_second_capacity})"
    );
}

unsafe extern "C" fn cancelling_publisher_helper(
    c: *mut Context,
    out: *mut u8,
    input: *mut u8,
) -> u8 {
    // SAFETY: `input` transfers `Client[Reader]`.
    unsafe {
        let to_parent = input.cast::<*mut ClientH>().read();
        let v1 = make_payload(c, 1);
        assert!(!v1.is_null());
        let reg = hirsel_core_posted_new(c, v1);
        assert!(!reg.publisher.is_null());

        let mut rdr = reg.reader;
        let sent = hirsel_core_conn_send(c, to_parent, (&raw mut rdr).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        let mut published = 1u64;
        for step in 2..=10u64 {
            if check_cancel(c, 0) != 0 {
                hirsel_core_posted_publisher_drop(c, reg.publisher);
                hirsel_core_client_drop(c, to_parent);
                return 1;
            }
            let next = make_payload(c, step);
            assert!(!next.is_null());
            published = hirsel_core_posted_publish(c, reg.publisher, next);
        }
        hirsel_core_posted_publisher_drop(c, reg.publisher);
        hirsel_core_client_drop(c, to_parent);
        out.cast::<u64>().write(published);
        0
    }
}

unsafe extern "C" fn cancel_race_root(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: live root context on single-worker sim.
    unsafe {
        let before = (*c).available();
        let reader_desc = cross_reader();
        let ch = hirsel_core_conn_new(c, 1, 0, &reader_desc, 8, 0);
        assert!(!ch.inbox.is_null());

        let mut arg = ch.client;
        let entry = SpawnEntry {
            bridge: cancelling_publisher_helper,
            adapter: 0,
            layout: TaskLayout {
                input: value_layout(8),
                result: value_layout(8),
            },
            x: cross_client(),
            r: cross_plain(8),
        };
        let spawned = hirsel_core_spawn_unit(c, 0, 16384, (&raw mut arg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());

        let mut reader: *mut PostedRoot = ptr::null_mut();
        let rec = hirsel_core_conn_receive(c, ch.inbox, (&raw mut reader).cast(), 0, true);
        assert_eq!(rec.code_and_requested, 0);
        assert!(!reader.is_null());

        let snap1 = hirsel_core_posted_read(reader);
        assert!(snap1.version >= 1);
        let v1_tag = snap1.node.add(8).cast::<u64>().read_unaligned();
        assert_eq!(v1_tag, snap1.version);

        hirsel_core_cancel(c, spawned.task);
        let mut joined_val = 0u64;
        let j: Join = hirsel_core_join(c, spawned.task, (&raw mut joined_val).cast(), 0);
        assert_eq!(j.status, 0);
        assert!(j.kind == 0 || j.kind == 2);
        if !j.causes.is_null() {
            drop(hirsel_rt_kernel::causes::Causes::from_raw(j.causes));
        }

        assert_eq!(
            snap1.node.add(8).cast::<u64>().read_unaligned(),
            snap1.version
        );
        let snap_after = hirsel_core_posted_read(reader);
        assert!(snap_after.version >= snap1.version);
        assert_eq!(
            snap_after.node.add(8).cast::<u64>().read_unaligned(),
            snap_after.version
        );
        hirsel_core_shared_release(c, snap1.node);
        hirsel_core_shared_release(c, snap_after.node);
        hirsel_core_posted_reader_drop(c, reader);
        hirsel_core_inbox_drop(c, ch.inbox);

        assert_eq!((*c).available(), before);
        0
    }
}

#[test]
fn posted_register_sim_cancel_and_survivor_accounting() {
    let _guard = SIM_POOL_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for seed in 0..30u64 {
        let res = launch_sim_with(SimCoordinator::new(seed), 1, 1 << 20, &|| {
            run_root_fn(1 << 20, cancel_race_root)
        })
        .expect("launch_sim_with");
        assert_eq!(res.outcome, SimRunOutcome::Exited(0), "seed {seed}");
    }
}
