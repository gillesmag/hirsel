//! Rust fixture for the native C, ASan and refusing-allocator ABI checks.
use hirsel_core_ids::embed::{HEADER_V2, manifest_fingerprint};
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_rt::embed::EmbedProgram;
use hirsel_core_rt::embed::abi::*;
use hirsel_core_rt::embed::dial::server::{DialServer, DialServerEvent};
use hirsel_core_rt::embed::ws;
use hirsel_rt_kernel::Context;
use hirsel_rt_kernel::process::Config;
use hirsel_rt_kernel::run_stop;
use hirsel_rt_kernel::{entry::Requirement, process::MainResult};
use std::{
    collections::HashMap,
    ptr,
    sync::{
        Condvar, Mutex,
        atomic::{AtomicI32, Ordering},
    },
};

const FIXTURE_MANIFEST: &[u8] = br#"{"version":2,"launch":{"digest":[],"target":"x86_64-unknown-linux-gnu","n_place":"16777216","revision":[]},"tables":[],"entries":[{"module":["app"],"name":"echo","kind":"transact","recovery":"recovered","identity":[1,2,3],"revision":[],"args_fp":"101","result_fp":"202","args":{"root":[0],"definitions":[],"key":false},"result":{"root":[0],"definitions":[],"key":false},"slots":[]}]}"#;

static PARAMS: &[Requirement] = &[
    Requirement {
        kind: GrantKind::Dir as u8,
        index: 0,
    },
    Requirement {
        kind: GrantKind::Process as u8,
        index: 0,
    },
];
static PARAM_NAMES: &[&str] = &["store", "process"];

// Modes select echo, spontaneous end, capacity refusal, stalled dial, and protocol replies.
static PEER_RELEASED: Mutex<bool> = Mutex::new(false);
static PEER_WAKE: Condvar = Condvar::new();
static STOP_ENTERED: Mutex<bool> = Mutex::new(false);
static STOP_WAKE: Condvar = Condvar::new();
static FIXTURE_MODE: AtomicI32 = AtomicI32::new(0);

fn emit_bytes(ctx: *const Context, data: &[u8]) {
    let buf = hirsel_rt_kernel::provider::Buffer {
        data: data.as_ptr().cast_mut(),
        len: data.len(),
        capacity: data.len(),
    };
    // SAFETY: `ctx` is live run context and `buf` borrows `data`.
    unsafe {
        hirsel_core_rt::process::hirsel_core_describe_emit(ctx, &buf);
    }
}

fn encode_server_ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let len = payload.len();
    let mut out = Vec::with_capacity(len + 10);
    out.push(0x80 | (opcode & 0x0f));
    if len <= 125 {
        out.push(len as u8);
    } else if len <= 65535 {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

fn pop_masked_client_ws(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    if buf.len() < 6 {
        return None;
    }
    let opcode = buf[0] & 0x0f;
    let masked = (buf[1] & 0x80) != 0;
    let len7 = (buf[1] & 0x7f) as usize;
    let (len, hdr) = match len7 {
        0..=125 => (len7, 2),
        126 => {
            if buf.len() < 8 {
                return None;
            }
            (u16::from_be_bytes([buf[2], buf[3]]) as usize, 4)
        }
        127 => {
            if buf.len() < 14 {
                return None;
            }
            (
                u64::from_be_bytes(buf[2..10].try_into().unwrap()) as usize,
                10,
            )
        }
        _ => return None,
    };
    let mask_len = if masked { 4 } else { 0 };
    if buf.len() < hdr + mask_len + len {
        return None;
    }
    let mut payload = buf[hdr + mask_len..hdr + mask_len + len].to_vec();
    if masked {
        let mask = &buf[hdr..hdr + 4];
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    }
    buf.drain(..hdr + mask_len + len);
    Some((opcode, payload))
}

unsafe extern "C" fn foreign_call(_args: *mut u64) -> u64 {
    *STOP_ENTERED.lock().unwrap() = true;
    STOP_WAKE.notify_all();
    drop(
        PEER_WAKE
            .wait_while(PEER_RELEASED.lock().unwrap(), |released| !*released)
            .unwrap(),
    );
    42
}

unsafe extern "C" fn fixture_entry(
    ctx: *mut Context,
    _cfg: *const Config,
    _res: *mut MainResult,
) -> u8 {
    let mode = FIXTURE_MODE.load(Ordering::Acquire);
    if mode == 7 || mode == 8 {
        while !hirsel_rt_kernel::run_stop::is_ended() {
            if mode == 7 {
                std::hint::spin_loop();
            } else {
                std::thread::park_timeout(std::time::Duration::from_millis(5));
            }
        }
        hirsel_rt_kernel::run_stop::leave_on_ended();
    }
    if mode == 2 {
        let mut out = vec![4u8];
        out.extend_from_slice(&4_000_000u64.to_le_bytes());
        out.extend_from_slice(&1024u64.to_le_bytes());
        emit_bytes(ctx, &out);
        return 1;
    }

    emit_bytes(ctx, &[1u8]);
    let mut server = DialServer::bind_and_capture();
    if mode == 9 {
        server.accept_code = 503;
    }
    let mut ready = vec![2];
    let max: u64 = if mode == 14 { 1024 } else { 524288 };
    ready.extend_from_slice(&max.to_le_bytes());
    emit_bytes(ctx, &ready);

    if mode == 10 {
        let mut args = [0];
        let mut result = 0;
        // SAFETY: the Foreign program starts a helper pool; both words live through settlement.
        let status = unsafe {
            hirsel_rt_kernel::foreign::hirsel_core_foreign_wait(
                ctx,
                foreign_call,
                args.as_mut_ptr(),
                0,
                &mut result,
                0,
            )
        };
        assert_eq!((status, result), (0, 42));
    }
    if mode == 1 || mode == 3 {
        drop(
            PEER_WAKE
                .wait_while(PEER_RELEASED.lock().unwrap(), |released| !*released)
                .unwrap(),
        );
    }
    if mode == 1 {
        hirsel_rt_kernel::run_stop::raise(hirsel_rt_kernel::run_stop::Stop::from_static(
            b"AsanFault",
        ));
    }

    let mut bufs: HashMap<usize, Vec<u8>> = HashMap::new();

    loop {
        match server.next_event() {
            DialServerEvent::DialerClosed => break,
            DialServerEvent::Connected(id) => {
                if mode == 11 {
                    // Leave a staged binary message ahead of the exact Close, then seal the write side.
                    server.disconnect(id, &[0x82, 1, 42, 0x88, 2, 0x11, 0x33]);
                } else if mode == 15 {
                    if let Some(stalled) = server.stalled_reader.take() {
                        // The host queued this second dial after its max-size send. The IO
                        // worker already filled the first inbox and registered the waiting tail.
                        server.disconnect(stalled, &[]);
                    } else {
                        server.stalled_reader = Some(id);
                        server.send_bytes(id, &[0x82, 1, 42, 0x88, 2, 0x11, 0x33]);
                    }
                } else {
                    bufs.insert(id, Vec::new());
                }
            }
            DialServerEvent::Closed(id) => {
                bufs.remove(&id);
            }
            DialServerEvent::Bytes(id, chunk) => {
                let mut replies: Vec<Vec<u8>> = Vec::new();
                if let Some(ws_buf) = bufs.get_mut(&id) {
                    ws_buf.extend_from_slice(&chunk);
                    while let Some((opcode, payload)) = pop_masked_client_ws(ws_buf) {
                        if opcode == ws::OP_CLOSE {
                            replies
                                .push(encode_server_ws_frame(ws::OP_CLOSE, &1000u16.to_be_bytes()));
                            continue;
                        }
                        if opcode == ws::OP_PONG && mode == 4 {
                            assert_eq!(payload, b"p");
                            replies.push(encode_server_ws_frame(ws::OP_CLOSE, &[0x11, 0x33, b'x']));
                        }
                        if opcode != ws::OP_BINARY {
                            continue;
                        }
                        match mode {
                            4 => {
                                replies.push(vec![2, 1, b'a', 0x89, 1, b'p', 0x80, 1, b'b']);
                            }
                            5 => replies.push(vec![0x82, 127, 0, 0, 0, 0, 0, 8, 0, 1]),
                            6 => replies.push(vec![0x80, 0]),
                            12 => replies.push(vec![0x81, 0]),
                            13 => replies.push(vec![0x88, 3, 3, 232, 0xff]),
                            17 => replies.push(vec![0x82, 126, 0, 125]),
                            18 => replies.push(vec![0x82, 127, 0, 0, 0, 0, 0, 0, 255, 255]),
                            3 => {}
                            _ => replies.push(encode_server_ws_frame(ws::OP_BINARY, &payload)),
                        }
                    }
                }
                for raw in replies {
                    for chunk in raw.chunks(16384) {
                        server.send_bytes(id, chunk);
                    }
                }
            }
        }
    }

    server.shutdown();

    0
}

static PROGRAM: EmbedProgram = EmbedProgram {
    manifest: FIXTURE_MANIFEST,
    target: "x86_64-unknown-linux-gnu",
    root_limit: 16 << 20,
    parameters: PARAMS,
    parameter_names: PARAM_NAMES,
    revision: None,
    place: true,
    foreign_waits: false,
    foreign_pins: &[],
    sources: ptr::null(),
    entry: fixture_entry,
    probe_dir: Some(|_, _| Ok(())),
    ops: hirsel_core_rt::embed::EmbedGrantOps::all(),
};

#[unsafe(no_mangle)]
pub extern "C" fn embed_abi_fixture_init() {
    hirsel_core_rt::embed::register_program(&PROGRAM);
}

#[unsafe(no_mangle)]
pub extern "C" fn embed_abi_fixture_set_mode(mode: i32) {
    static FOREIGN: EmbedProgram = EmbedProgram {
        foreign_waits: true,
        parameters: &[
            Requirement {
                kind: GrantKind::Dir as u8,
                index: 0,
            },
            Requirement {
                kind: GrantKind::Process as u8,
                index: 0,
            },
            Requirement {
                kind: GrantKind::Foreign as u8,
                index: 0,
            },
        ],
        parameter_names: &["store", "process", "foreign"],
        ..PROGRAM
    };
    hirsel_core_rt::embed::register_program(if mode == 10 { &FOREIGN } else { &PROGRAM });
    *STOP_ENTERED.lock().unwrap() = false;
    *PEER_RELEASED.lock().unwrap() = false;
    FIXTURE_MODE.store(mode, Ordering::Release);
}

#[unsafe(no_mangle)]
pub extern "C" fn embed_abi_fixture_release_peer() {
    *PEER_RELEASED.lock().unwrap() = true;
    PEER_WAKE.notify_all();
}

#[unsafe(no_mangle)]
pub extern "C" fn embed_abi_fixture_wait_for_stop() {
    drop(
        STOP_WAKE
            .wait_while(STOP_ENTERED.lock().unwrap(), |entered| !*entered)
            .unwrap(),
    );
}

/// # Safety
/// `out_32` must point to 32 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn embed_abi_fixture_manifest_fp(out_32: *mut u8) {
    let fp = manifest_fingerprint(FIXTURE_MANIFEST).unwrap();
    // SAFETY: caller provides 32 writable bytes.
    unsafe {
        ptr::copy_nonoverlapping(fp.as_ptr(), out_32, 32);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn embed_abi_fixture_header() -> HirselBytes {
    HirselBytes::from_slice(HEADER_V2.as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn embed_abi_fixture_discriminants(visit: extern "C" fn(HirselBytes, i64)) {
    macro_rules! visit_codes {
        ($($code:ident),+ $(,)?) => {
            $(visit(HirselBytes::from_slice(stringify!($code).as_bytes()), i64::try_from($code).unwrap());)+
        };
    }
    visit_codes!(
        HIRSEL_OK,
        HIRSEL_ABI_MISMATCH,
        HIRSEL_REFUSED,
        HIRSEL_STOPPED,
        HIRSEL_ALREADY_RUNNING,
        HIRSEL_AGAIN,
        HIRSEL_TOO_SMALL,
        HIRSEL_TOO_LARGE,
        HIRSEL_ENDED,
        HIRSEL_TIMEOUT,
        HIRSEL_FULL,
        HIRSEL_HOST_MEMORY,
        HIRSEL_END_STOPPED,
        HIRSEL_END_PLACE_FAILED,
        HIRSEL_END_RUN_STOP,
        HIRSEL_END_HANGUP,
        HIRSEL_END_REFUSED,
        HIRSEL_END_PEER,
        HIRSEL_END_PROTOCOL,
        HIRSEL_READY_RECV,
        HIRSEL_READY_SEND,
        HIRSEL_READY_END,
        HIRSEL_READY_OPEN,
        HIRSEL_DIAL_TOKEN_MAX,
    );
}
