use super::*;
use crate::tape::tests::{Counted, REVISION, Store, encoded, expect, header, tape_frames};
use hirsel_core_net::{
    GrantRule, SecretPolicy,
    tls::negotiation::{BRIDGE_HYBRID, Negotiation},
};
use hirsel_rt_host::host_file;
use hirsel_rt_host::{
    net::{RulesStorage, SocketTape, TcpOrigin, TcpRoute},
    secret::{Made, Origin},
    tls_server::{
        TlsAcceptRequest, hirsel_core_host_tls_hello, hirsel_core_tls_accept_verified_v2,
        hirsel_core_tls_verified_name,
    },
};
use hirsel_rt_kernel::context;

const ROOTS: &[u8] = include_bytes!("../../testdata/tls/server/ca.pem");
const PIN: &str = "924ed5617f2b56749a7b1f2174d95109b7d9bddea17112055571e714f6dc7b4e";
const CHAIN: &[u8] = b"\x30\x08\x30\x00\x30\x00\x03\x02\x00\x01";
const PEER: [u8; 32] = [7; 32];
const PROFILE: [u8; 10] = [1, 1, 4, 3, 0xec, 0x11, 2, 0x13, 2, 0];

unsafe extern "C" fn scripted_issue(_: *mut u8, request: *mut Request, _: u64) -> Step {
    let request = unsafe { &*request };
    match request.operation {
        TLS_HELLO => Step::default(),
        TLS_ACCEPT | TLS_ACCEPT_PROFILED => {
            let accept = unsafe { &mut *request.path.cast_mut().cast::<TlsAcceptRequest>() };
            assert!(unsafe { accept.deliver_staged_client(b"beta.test", PEER) });
            if request.operation == TLS_ACCEPT_PROFILED {
                accept.receipt = Negotiation::decode(&PROFILE).unwrap().0;
            }
            Step {
                outcome: Outcome {
                    value: request.handle,
                    ..Outcome::default()
                },
                ..Step::default()
            }
        }
        op => panic!("unexpected host op {op}"),
    }
}

fn carrier(bytes: &[u8]) -> Buffer {
    Buffer {
        data: bytes.as_ptr().cast_mut(),
        len: bytes.len(),
        capacity: 0,
    }
}

fn handshake(
    store: &mut Store,
    mode: Mode,
    profile: u16,
    expected: Option<&[u8]>,
    fault: Option<Fault>,
) {
    let scripted = Provider {
        state: ptr::null_mut(),
        wait: hirsel_rt_host::provider::immediate::wait,
        issue: scripted_issue,
        resume: hirsel_rt_host::provider::immediate::resume,
        abort: hirsel_rt_host::provider::immediate::abort,
        deliver: hirsel_rt_host::provider::deliver,
    };
    let host = Counted::new((mode == Mode::Record).then_some(scripted));
    let rules = RulesStorage::new([GrantRule::parse(&format!(
        "TlsClient *.test 443-443 Roots=sha256:{PIN}"
    ))
    .unwrap()]);
    let h = header(REVISION);
    unsafe {
        let (tape, _) = Tape::open(REVISION, store.dir(), b"t", mode, &h, &expect()).unwrap();
        let (provider, handle) = tape
            .on_tape(BareGrant::Net, (host.provider(), rules.handle()))
            .unwrap();
        if mode == Mode::Replay {
            tape.bind_replay_net_rules(handle, rules.handle());
        }
        let mut files = host_file::Files::default();
        let mut context = context::new(1 << 20);
        context.host_files = files.handle().into();
        files.net_tape = Some(SocketTape::new(provider, handle));
        let n = files.registry.grant(provider, handle);
        let socket = u64::from(handle as u32) << 2;
        files.tcp_routes.insert(
            socket,
            TcpRoute {
                provider,
                origin: TcpOrigin::Accepted(443),
            },
        );
        let hello = hirsel_core_host_tls_hello(&mut context, socket, 0, 0, 0, 1);
        assert_eq!((hello.error, hello.value), (IoError::OK, socket));
        let key = files
            .registry
            .run_grants()
            .secrets()
            .lock()
            .unwrap()
            .arrived(
                Origin::root(Made::Granted(5)),
                SecretPolicy::parse("tls_serve").unwrap(),
            );
        let der = carrier(CHAIN);
        let chain = Buffer {
            data: ptr::from_ref(&der).cast_mut().cast(),
            len: 1,
            capacity: 0,
        };
        let mut receipt = 0;
        let accepted = hirsel_core_tls_accept_verified_v2(
            &mut context,
            n,
            socket,
            &chain,
            key,
            &carrier(ROOTS),
            u8::from(expected.is_some()),
            &carrier(expected.unwrap_or_default()),
            &carrier(b""),
            0,
            0,
            0,
            profile,
            &mut receipt,
            2,
        );
        if let Some(fault) = fault {
            assert_eq!(accepted.outcome.status, STATUS_REFUSED);
            assert_eq!(
                (accepted.outcome.value, accepted.peer, receipt),
                (0, [0; 4], 0)
            );
            let state = tape.cell.lock();
            let live = state.live.as_ref().unwrap();
            assert_eq!(live.fault, Some(fault));
            assert_eq!(live.objects.len(), 1);
        } else {
            assert_eq!(
                (accepted.outcome.status, accepted.outcome.error),
                (0, IoError::OK)
            );
            assert_eq!(accepted.peer, [u64::from_be_bytes([7; 8]); 4]);
            assert_eq!(receipt != 0, profile != 0);
            let name = hirsel_core_tls_verified_name(&mut context, accepted.outcome.value | 2, 3);
            assert_eq!(buffer_bytes(&*(name.value as *const Buffer)), b"beta.test");
            tape.end(&Ending::returned(&[])).unwrap();
        }
        if mode == Mode::Replay {
            assert_eq!(host.calls.get(), 0);
        }
    }
}

#[test]
fn selected_client_identity_pins_tape_arguments_and_delivery() {
    let mut store = Store::default();
    for (profile, expected) in [
        (0, None),
        (0, Some(b"BETA.TEST.".as_slice())),
        (BRIDGE_HYBRID, Some(b"beta.test".as_slice())),
    ] {
        handshake(&mut store, Mode::Record, profile, expected, None);
        let mut frames = tape_frames(store.file());
        let (mut issue, mut delivery) = (None, None);
        let op = if profile == 0 {
            TLS_ACCEPT
        } else {
            TLS_ACCEPT_PROFILED
        };
        for (index, frame) in frames.iter_mut().enumerate() {
            match frame {
                Frame::Op {
                    op: actual,
                    args,
                    out,
                    ..
                } if *actual == op => {
                    issue = Some((index as u64 + 1, args.clone()));
                    delivery = Some(out);
                }
                Frame::Issue {
                    op: actual, args, ..
                } if *actual == op => issue = Some((index as u64 + 1, args.clone())),
                Frame::Done { out, .. } if issue.is_some() && delivery.is_none() => {
                    delivery = Some(out)
                }
                _ => {}
            }
        }
        let mut canonical = if profile == 0 { vec![] } else { vec![1, 1] };
        canonical.extend_from_slice(&[1, 10]);
        canonical.extend_from_slice(CHAIN);
        canonical.extend_from_slice(b"\x00\x00\x00\x00\x00\x05\x09tls_serve\x00");
        canonical.push(if expected.is_some() { 3 } else { 1 });
        for i in (0..PIN.len()).step_by(2) {
            canonical.push(u8::from_str_radix(&PIN[i..i + 2], 16).unwrap());
        }
        if expected.is_some() {
            canonical.extend_from_slice(b"\x09beta.test");
        }
        canonical.push(0); // Never
        let (issue_at, args) = issue.unwrap();
        assert_eq!(args, Args::of(&canonical));
        let mut result = if profile == 0 {
            vec![]
        } else {
            PROFILE.to_vec()
        };
        result.extend_from_slice(b"\x00\x09beta.test");
        result.extend_from_slice(&PEER);
        let saved = delivery.unwrap();
        assert_eq!(saved.payload, result);
        handshake(
            &mut store,
            Mode::Replay,
            profile,
            expected.map(|_| b"beta.test".as_slice()),
            None,
        );
        if expected.is_some() {
            handshake(
                &mut store,
                Mode::Replay,
                profile,
                Some(b"zeta.test"),
                Some(Fault::Diverged(Divergence {
                    at: issue_at,
                    kind: Mismatch::Arg,
                })),
            );
            saved.payload[if profile == 0 { 2 } else { PROFILE.len() + 2 }] = b'z';
            let h = header(REVISION);
            let bytes = [
                block(&h.tape_id, 0, 0, &h.encode(REVISION).unwrap()),
                block(&h.tape_id, END, 1, &encoded(&frames)),
            ]
            .concat();
            let mut corrupted = Store::with(&bytes);
            handshake(
                &mut corrupted,
                Mode::Replay,
                profile,
                Some(b"beta.test"),
                Some(Fault::Corrupt),
            );
        }
        store = Store::default();
    }
}
