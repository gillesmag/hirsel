use crate::{
    SimCoordinator, SimProfile, SimRunOutcome, SkewMode, launch_sim_with,
    sim_tests::{
        CROSS_CLIENT, SIM_POOL_LOCK, cross_client, cross_plain, run_root_fn, value_layout,
    },
};
use hirsel_rt_kernel::{
    Context,
    shared::{hirsel_core_shared_new, hirsel_core_shared_release, hirsel_core_shared_share},
    tasks::{Join, hirsel_core_join, layout::TaskLayout},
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

const PAYLOAD_BYTES: u64 = 256;
// CONC-15: a node admits its payload's size + 40, rounded up to 8.
const NODE_CHARGE: u64 = PAYLOAD_BYTES + 40;
const TIGHT_LIMIT: u64 = NODE_CHARGE + 128;
const PROBE_ROUNDS: u64 = 100_000;
const CLOSED: u64 = 1;
const CROSS_SHARED: u64 = 3;
const SHARED_OWNER: [[u64; 4]; 1] = [[0, CROSS_SHARED, 0, 0]];
const CLIENT_PAIR: [[u64; 4]; 2] = [[0, CROSS_CLIENT, 0, 0], [8, CROSS_CLIENT, 0, 0]];

/// Probe rounds the home ran after the reader's acknowledgement before the refund was
/// spendable; `u64::MAX` when it never was.
static ROUNDS_AFTER_ACK: AtomicU64 = AtomicU64::new(u64::MAX);
static ROOM_LEFT_AT_ACK: AtomicU64 = AtomicU64::new(0);
static ROOM: AtomicU64 = AtomicU64::new(0);
static BUSY_HOME: AtomicBool = AtomicBool::new(false);

fn cross_shared() -> Cross {
    Cross {
        bytes: 8,
        owners: SHARED_OWNER.as_ptr(),
        count: 1,
        at: 0,
        len: 8,
    }
}

fn cross_client_pair() -> Cross {
    Cross {
        bytes: 16,
        owners: CLIENT_PAIR.as_ptr(),
        count: 2,
        at: 0,
        len: 16,
    }
}

#[repr(C)]
struct Clients {
    holders: *mut ClientH,
    park: *mut ClientH,
}

/// Takes the one holder, drops it as the last holder, acknowledges by dropping its
/// client to home, then waits until home lets it go: it never runs between the
/// acknowledgement and home's recovery.
unsafe extern "C" fn reader(c: *mut Context, out: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: `input` carries home's handshake client; every handle stays owned here.
    unsafe {
        let to_home = input.cast::<*mut ClientH>().read();
        let holders = hirsel_core_conn_new(c, 1, 64, &cross_shared(), 8, 0);
        let park = hirsel_core_conn_new(c, 1, 64, &cross_plain(8), 8, 0);
        assert!(!holders.inbox.is_null() && !park.inbox.is_null());
        let mut clients = Clients {
            holders: holders.client,
            park: park.client,
        };
        let sent = hirsel_core_conn_send(c, to_home, (&raw mut clients).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));

        let mut holder: *mut u8 = ptr::null_mut();
        let got = hirsel_core_conn_receive(c, holders.inbox, (&raw mut holder).cast(), 0, true);
        assert_eq!(got.code_and_requested, 0);
        let first_word = holder.add(8).cast::<u64>().read_unaligned();
        hirsel_core_shared_release(c, holder);
        hirsel_core_client_drop(c, to_home);

        let mut word = 0u64;
        let parked = hirsel_core_conn_receive(c, park.inbox, (&raw mut word).cast(), 0, true);
        assert_eq!(parked.code_and_requested & 0xff, CLOSED);
        hirsel_core_inbox_drop(c, park.inbox);
        hirsel_core_inbox_drop(c, holders.inbox);
        out.cast::<u64>().write(first_word);
        0
    }
}

unsafe extern "C" fn home(c: *mut Context, out: *mut u8, _input: *mut u8) -> u8 {
    // SAFETY: root context and stack buffers stay pinned across all runtime calls.
    unsafe {
        let handshake = hirsel_core_conn_new(c, 1, 64, &cross_client_pair(), 16, 0);
        let idle = hirsel_core_conn_new(c, 1, 64, &cross_plain(8), 8, 0);
        assert!(!handshake.inbox.is_null() && !idle.inbox.is_null());
        let mut arg = handshake.client;
        let entry = SpawnEntry {
            bridge: reader,
            adapter: 0,
            layout: TaskLayout {
                input: value_layout(8),
                result: value_layout(8),
            },
            x: cross_client(),
            r: cross_plain(8),
        };
        let spawned = hirsel_core_spawn_unit(c, 0, 8192, (&raw mut arg).cast(), &entry, 0);
        assert!(!spawned.task.is_null());
        let mut clients = Clients {
            holders: ptr::null_mut(),
            park: ptr::null_mut(),
        };
        let got = hirsel_core_conn_receive(c, handshake.inbox, (&raw mut clients).cast(), 0, true);
        assert_eq!(got.code_and_requested, 0);

        (*c).limit_enter(TIGHT_LIMIT).expect("tight limit");
        let room = (*c).available();
        ROOM.store(room, Ordering::Relaxed);
        let mut payload = [0u64; (PAYLOAD_BYTES / 8) as usize];
        payload[0] = 0xCAFE_BABE;
        let node = hirsel_core_shared_new(
            c,
            payload.as_ptr().cast(),
            &cross_plain(PAYLOAD_BYTES),
            NODE_CHARGE,
        );
        assert!(!node.node.is_null());
        assert_eq!((*c).available(), room - NODE_CHARGE);
        let mut holder = hirsel_core_shared_share(node.node);
        let sent = hirsel_core_conn_send(c, clients.holders, (&raw mut holder).cast(), 0, true);
        assert_eq!((sent.status, sent.outcome), (0, 0));
        hirsel_core_shared_release(c, node.node);

        let busy = BUSY_HOME.load(Ordering::Relaxed);
        let mut polls = 0;
        loop {
            let mut none = Clients {
                holders: ptr::null_mut(),
                park: ptr::null_mut(),
            };
            let ack =
                hirsel_core_conn_receive(c, handshake.inbox, (&raw mut none).cast(), 0, !busy);
            if ack.code_and_requested & 0xff == CLOSED {
                break;
            }
            polls += 1;
            assert!(
                busy && polls < PROBE_ROUNDS,
                "acknowledgement never arrived"
            );
        }
        ROOM_LEFT_AT_ACK.store((*c).available(), Ordering::Relaxed);

        let mut rounds = 0;
        while (*c).available() < room && rounds < PROBE_ROUNDS {
            let mut word = 0u64;
            let _ = hirsel_core_conn_receive(c, idle.inbox, (&raw mut word).cast(), 0, false);
            rounds += 1;
        }
        assert!((*c).available() <= room, "a refund was taken twice");
        if (*c).available() == room {
            ROUNDS_AFTER_ACK.store(rounds, Ordering::Relaxed);
        }
        (*c).limit_exit();

        hirsel_core_client_drop(c, clients.park);
        hirsel_core_client_drop(c, clients.holders);
        let mut read = 0u64;
        let j: Join = hirsel_core_join(c, spawned.task, (&raw mut read).cast(), 0);
        assert_eq!((j.kind, j.status, read), (0, 0, 0xCAFE_BABE));
        hirsel_core_client_drop(c, idle.client);
        hirsel_core_inbox_drop(c, idle.inbox);
        hirsel_core_inbox_drop(c, handshake.inbox);
        out.cast::<u64>().write(0);
        0
    }
}

/// CONC-15 refund progress: a reader's last drop is recovered by a home that keeps
/// taking inputs, whether home was waiting (idle) or probing (busy) when it arrived,
/// though the reader never runs again; the reader's acknowledgement is no evidence of
/// the refund. No clock is read, so skew cannot fire anything before delivery.
#[test]
fn last_drop_refund_reaches_idle_or_busy_home_independent_of_acknowledgement() {
    let _guard = SIM_POOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut taken_before_ack = false;
    let mut taken_after_ack = false;
    for busy in [false, true] {
        BUSY_HOME.store(busy, Ordering::Relaxed);
        for skew in [SkewMode::Off, SkewMode::Bounded, SkewMode::Adversarial] {
            for seed in 0..48u64 {
                ROUNDS_AFTER_ACK.store(u64::MAX, Ordering::Relaxed);
                let profile = SimProfile::from_seed_with_overrides(seed, None, Some(skew));
                let coord = SimCoordinator::with_profile(seed, profile);
                let run = launch_sim_with(coord, 1, 1 << 20, &|| run_root_fn(1 << 20, home))
                    .expect("launch_sim_with");
                let case = format!("busy {busy} seed {seed} {skew:?}");
                assert_eq!(run.outcome, SimRunOutcome::Exited(0), "{case}");
                let rounds = ROUNDS_AFTER_ACK.load(Ordering::Relaxed);
                assert_ne!(rounds, u64::MAX, "{case}: refund never taken");
                let (at_ack, room) = (
                    ROOM_LEFT_AT_ACK.load(Ordering::Relaxed),
                    ROOM.load(Ordering::Relaxed),
                );
                if at_ack == room {
                    taken_before_ack = true;
                    assert_eq!(rounds, 0, "{case}");
                } else {
                    taken_after_ack = true;
                    assert_eq!(at_ack + NODE_CHARGE, room, "{case}");
                    assert!(busy, "{case}: an idle home saw the ack before the refund");
                }
            }
        }
    }
    assert!(
        taken_before_ack,
        "no schedule refunded before the acknowledgement"
    );
    assert!(
        taken_after_ack,
        "no schedule delivered the acknowledgement first"
    );
}
