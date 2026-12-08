//! The issue arguments of the TLS operations (recording.md, Sockets).
use super::*;

#[cfg(test)]
#[path = "tls_accept_tests.rs"]
mod accept_tests;

/// `TLS_CONNECT`'s name, trust, ALPN list and, for `connect_presenting`, its
/// chain and key designation and policy; `TLS_ACCEPT`'s chain, key
/// designation and policy, and ALPN list. Other operations add nothing.
pub(super) unsafe fn args(request: &Request, args: &mut Vec<u8>) {
    // SAFETY: the network adapter pins the request's views and state.
    unsafe {
        if matches!(request.operation, TLS_CONNECT | TLS_CONNECT_PROFILED) {
            let tls = &*request.path.cast::<hirsel_rt_host::tls::TlsRequest>();
            if request.operation == TLS_CONNECT_PROFILED {
                args.extend_from_slice(&tls.profile.to_le_bytes());
            }
            let name = hirsel_rt_host::tls::view_bytes(&tls.name);
            put_varint(args, name.len() as u64);
            args.extend_from_slice(name);
            match tls.pin() {
                hirsel_core_net::TlsTrust::System => args.push(0),
                hirsel_core_net::TlsTrust::Roots(digest) => {
                    args.push(1);
                    args.extend_from_slice(&digest);
                }
                hirsel_core_net::TlsTrust::Any => args.push(2),
            }
            let alpn = hirsel_rt_host::tls::view_bytes(&tls.alpn);
            put_varint(args, alpn.len() as u64);
            args.extend_from_slice(alpn);
            // 0 for `connect`; 1, the chain in order and the key's
            // designation and policy for `connect_presenting`, never the
            // key's bytes (TLS-1).
            match &(*tls.state.cast::<hirsel_rt_host::tls::HandshakeState>()).client {
                None => args.push(0),
                Some(client) => {
                    args.push(1);
                    put_chain(args, client.chain.iter().map(|der| der.as_ref()));
                    put_key(args, &client.key);
                }
            }
        }
        if matches!(request.operation, TLS_ACCEPT | TLS_ACCEPT_PROFILED) {
            // The chain in order, the key's designation and policy, and the
            // server's ALPN list; never the key's bytes (TLS-9).
            let tls = &*request
                .path
                .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>();
            if request.operation == TLS_ACCEPT_PROFILED {
                args.extend_from_slice(&tls.profile.to_le_bytes());
            }
            put_chain(args, tls.chain_entries().into_iter());
            put_key(
                args,
                &(*tls.state.cast::<hirsel_rt_host::tls_server::AcceptState>()).key,
            );
            let alpn = hirsel_rt_host::tls::view_bytes(&tls.alpn);
            put_varint(args, alpn.len() as u64);
            args.extend_from_slice(alpn);
            let keys = &(*tls.state.cast::<hirsel_rt_host::tls_server::AcceptState>()).tickets;
            if !keys.is_empty() {
                args.push(2);
                put_varint(args, keys.len() as u64);
                for (issued_at, key) in keys {
                    put_varint(args, *issued_at);
                    put_key(args, key);
                }
            }
            // `accept_verified` adds its roots' digest and, in Expected mode,
            // the canonical expected identity (TLS-9).
            if tls.verifies() {
                let expected = hirsel_rt_host::tls::view_bytes(&tls.expected);
                args.push(if expected.is_empty() { 1 } else { 3 });
                args.extend_from_slice(&tls.roots_digest());
                if !expected.is_empty() {
                    put_varint(args, expected.len() as u64);
                    args.extend_from_slice(expected);
                }
            } else {
                args.push(0);
            }
        }
    }
}

fn put_chain<'a>(args: &mut Vec<u8>, entries: impl ExactSizeIterator<Item = &'a [u8]>) {
    put_varint(args, entries.len() as u64);
    for entry in entries {
        put_varint(args, entry.len() as u64);
        args.extend_from_slice(entry);
    }
}

fn put_key(args: &mut Vec<u8>, key: &hirsel_rt_host::secret::Secret) {
    key.origin.put(args);
    let policy = key.policy.text();
    put_varint(args, policy.len() as u64);
    args.extend_from_slice(policy.as_bytes());
}

fn receipt_payload(
    op: u8,
    bytes: &[u8],
    profile: u16,
    auth: hirsel_core_net::tls::negotiation::Authentication,
) -> Result<(hirsel_core_net::tls::negotiation::Negotiation, &[u8]), Fault> {
    use hirsel_core_net::tls::negotiation::Negotiation;
    if matches!(op, TLS_CONNECT | TLS_ACCEPT) {
        return Ok((Negotiation::default(), bytes));
    }
    let (receipt, payload) = Negotiation::decode(bytes).ok_or(Fault::Corrupt)?;
    receipt
        .permits(profile, auth)
        .then_some((receipt, payload))
        .ok_or(Fault::Corrupt)
}

/// The request pins all three output slots until delivery.
pub(super) unsafe fn deliver_connect(
    tls: &mut hirsel_rt_host::tls::TlsRequest,
    op: u8,
    bytes: &[u8],
) -> Result<(), Fault> {
    let (receipt, payload) = receipt_payload(op, bytes, tls.profile, tls.authentication())?;
    let (protocol, digest, binding) = tls_connect_payload(payload)?;
    let binding = hirsel_core_net::scram::Binding::from_bytes(binding).ok_or(Fault::Corrupt)?;
    unsafe {
        let buffer = &mut *tls.protocol_out;
        if protocol.len() > buffer.capacity || (!protocol.is_empty() && !tls.offers(protocol)) {
            return Err(Fault::Corrupt);
        }
        if !protocol.is_empty() {
            ptr::copy_nonoverlapping(protocol.as_ptr(), buffer.data, protocol.len());
        }
        buffer.len = protocol.len();
        *tls.peer_out = *digest;
        *tls.binding_out = binding;
    }
    tls.receipt = receipt;
    Ok(())
}

/// The request pins the server's offer and the verified client's output slots.
pub(super) unsafe fn deliver_accept(
    tls: &mut hirsel_rt_host::tls_server::TlsAcceptRequest,
    op: u8,
    bytes: &[u8],
) -> Result<(), Fault> {
    let (receipt, payload) = receipt_payload(op, bytes, tls.profile, tls.authentication())?;
    let (chosen, client) =
        hirsel_tape_format::tls_accept_payload(payload).map_err(|_| Fault::Corrupt)?;
    unsafe {
        let protocol = match chosen {
            None => u64::MAX,
            Some(i) if u64::from(i) < tls.protocol_count() => u64::from(i),
            Some(_) => return Err(Fault::Corrupt),
        };
        match client {
            Some((name, peer)) if tls.verifies() => {
                if !tls.deliver_staged_client(name, *peer) {
                    return Err(Fault::Corrupt);
                }
            }
            None if !tls.verifies() => {}
            _ => return Err(Fault::Corrupt),
        }
        *tls.protocol_out = protocol;
    }
    tls.receipt = receipt;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_net::{SecretGrant, TlsTrust};
    use hirsel_rt_host::{
        secret::{Granted, Made, Origin},
        tls::{Credential, HandshakeState, TlsRequest},
    };
    use hirsel_rt_kernel::process::View;

    const LEAF: &[u8] = include_bytes!("../../testdata/tls/server/alpha.der");
    const DOCUMENT: &[u8] = include_bytes!("../../testdata/tls/server/alpha.p8");
    const POLICY: &str = "mtls_client_id(beta.test)";

    fn view(bytes: &[u8]) -> View {
        View {
            data: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    /// `client_key_stays_off_tape` (TLS-1): `connect_presenting`'s issue
    /// frame holds the chain, the key's designation and its policy, laid out
    /// as recording.md's `TLS_CONNECT` row says, and no run of the PKCS#8
    /// document's bytes.
    #[test]
    fn client_key_stays_off_tape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        std::fs::write(&path, DOCUMENT).unwrap();
        let grant = SecretGrant::new("key", &format!("file:{}", path.display()), POLICY).unwrap();
        let mut key = Granted::read(grant, 0).unwrap().secret;
        key.origin = Origin::root(Made::Granted(3));
        let mut state = HandshakeState {
            profile: hirsel_rt_host::tls::TlsProfile::PublicWeb1,
            pin: TlsTrust::System,
            name: None,
            roots: None,
            run: std::ptr::null(),
            alpn: Vec::new(),
            cacheable: false,
            stream: None,
            client: Some(Credential {
                chain: vec![LEAF.to_vec().into()],
                key,
            }),
            consumed: false,
            pending_write: false,
        };
        let mut tls = TlsRequest {
            profile: 0,
            receipt: Default::default(),
            network: hirsel_rt_host::net::NetworkRequest {
                send_tail: std::ptr::null(),
                address: hirsel_rt_host::net::Address {
                    family: 0,
                    hi: 0,
                    lo: 0,
                    port: 0,
                },
                sockets: std::ptr::null_mut(),
                until: None,
                backlog: 0,
                connecting: None,
                denial: None,
                public: false,
                direction: 0,
                os: &hirsel_rt_host::os_net::TLS_OPERATIONS,
                tls: std::ptr::null_mut(),
                tls_send_pending: false,
                max_receive: 0,
            },
            name: view(b"beta.test"),
            trust: 0,
            roots: Buffer {
                data: std::ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            alpn: view(b"\x02h2"),
            chain: view(&[]),
            key: 1,
            protocol_out: std::ptr::null_mut(),
            peer_out: std::ptr::null_mut(),
            binding_out: std::ptr::null_mut(),
            state: (&raw mut state).cast(),
        };
        let mut request = Request {
            operation: TLS_CONNECT,
            mode: 0,
            handle: 0,
            path: (&raw mut tls).cast(),
            path_len: size_of::<TlsRequest>(),
            buffer: Buffer {
                data: std::ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            site: 0,
        };
        let mut frame = Vec::new();
        // SAFETY: the request, its views and its state live to the end.
        unsafe { args(&request, &mut frame) };

        // recording.md's TLS_CONNECT row, worked by hand: name, trust
        // System, ALPN list, 1 for presenting, one chain entry, then the
        // designation (granted, root stream, ordinal 3) and the policy.
        let mut expected = vec![9];
        expected.extend_from_slice(b"beta.test");
        expected.push(0);
        expected.extend_from_slice(b"\x03\x02h2");
        expected.extend_from_slice(&[1, 1]);
        put_varint(&mut expected, LEAF.len() as u64);
        expected.extend_from_slice(LEAF);
        expected.extend_from_slice(&[0, 0, 0, 0, 0, 3]);
        expected.push(POLICY.len() as u8);
        expected.extend_from_slice(POLICY.as_bytes());
        assert_eq!(frame, expected);
        request.operation = TLS_CONNECT_PROFILED;
        for code in [0x0101_u16, 0x0102, 0x0201] {
            tls.profile = code;
            request.path = (&raw mut tls).cast();
            let mut profiled = Vec::new();
            unsafe { args(&request, &mut profiled) };
            assert_eq!(
                profiled,
                [code.to_le_bytes().as_slice(), &expected].concat()
            );
        }
        // The document repeats the leaf's public key, so only its runs the
        // chain does not hold are secret.
        let holds = |bytes: &[u8], run: &[u8]| bytes.windows(run.len()).any(|w| w == run);
        let secret: Vec<&[u8]> = DOCUMENT
            .windows(16)
            .filter(|run| !holds(LEAF, run))
            .collect();
        assert!(!secret.is_empty());
        assert!(
            secret.iter().all(|run| !holds(&frame, run)),
            "a run of the key's document is on the tape"
        );
    }

    /// The widest channel binding (64 bytes, a SHA-512 leaf's RFC 5929
    /// value) a live connect delivered is the one replay delivers: Record
    /// writes it to the frame's payload and Replay reads it back into a
    /// fresh request's `binding_out`. The live half is
    /// `scram_channel_binding`'s SHA-512 row.
    #[test]
    fn widest_binding_round_trips_record_and_replay() {
        binding_delivery(false);
    }

    #[test]
    fn profiled_replay_requires_matching_fresh_evidence() {
        binding_delivery(true);
    }

    fn binding_delivery(profiled: bool) {
        use hirsel_core_net::{
            scram::Binding,
            tls::negotiation::{BRIDGE_HYBRID, Negotiation},
        };
        let operation = if profiled {
            TLS_CONNECT_PROFILED
        } else {
            TLS_CONNECT
        };
        let widest: Vec<u8> = (1..=64).collect();
        let delivered = Binding::from_bytes(&widest).unwrap();
        let connect =
            |binding: *mut Binding, protocol: *mut Buffer, peer: *mut [u8; 32]| TlsRequest {
                profile: if profiled { BRIDGE_HYBRID } else { 0 },
                receipt: Default::default(),
                network: hirsel_rt_host::net::NetworkRequest {
                    send_tail: std::ptr::null(),
                    address: hirsel_rt_host::net::Address {
                        family: 0,
                        hi: 0,
                        lo: 0,
                        port: 0,
                    },
                    sockets: std::ptr::null_mut(),
                    until: None,
                    backlog: 0,
                    connecting: None,
                    denial: None,
                    public: false,
                    direction: 0,
                    os: &hirsel_rt_host::os_net::TLS_OPERATIONS,
                    tls: std::ptr::null_mut(),
                    tls_send_pending: false,
                    max_receive: 0,
                },
                name: view(b"alpha.test"),
                trust: 0,
                roots: Buffer {
                    data: std::ptr::null_mut(),
                    len: 0,
                    capacity: 0,
                },
                alpn: view(&[]),
                chain: view(&[]),
                key: 0,
                protocol_out: protocol,
                peer_out: peer,
                binding_out: binding,
                state: std::ptr::null_mut(),
            };
        let request = |tls: &mut TlsRequest| Request {
            operation,
            mode: 0,
            handle: 0,
            path: (&raw mut *tls).cast(),
            path_len: size_of::<TlsRequest>(),
            buffer: Buffer {
                data: std::ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            site: 0,
        };
        let mut protocol_bytes = [0u8; 255];
        let mut protocol = Buffer {
            data: protocol_bytes.as_mut_ptr(),
            len: 0,
            capacity: protocol_bytes.len(),
        };
        let mut peer = [7; 32];
        let mut live_binding = delivered;
        let mut live = connect(&raw mut live_binding, &raw mut protocol, &raw mut peer);
        live.receipt = Negotiation {
            profile: BRIDGE_HYBRID,
            version: 0x0304,
            group: 0x11ec,
            cipher: 0x1302,
            authentication: 1,
            flags: 0,
        };
        let mut record =
            super::super::helper_replay::fresh([0; 16], format::Chooser::Fifo, Mode::Record);
        let inner = Inner {
            provider: super::super::run::NO_HOST,
            handle: 5,
        };
        // SAFETY: the request and its outputs live to the end of the call.
        let (out, _, _) = unsafe {
            super::super::record_delivery::record_out(
                &mut record,
                0,
                &request(&mut live),
                0,
                inner,
                Outcome {
                    value: 5,
                    ..Outcome::default()
                },
            )
        };
        // docs/recording.md's TLS_CONNECT success payload: the protocol after
        // its length byte (none), the 32-byte peer digest, then the binding
        // after its length byte.
        let mut payload = if profiled {
            vec![1, 1, 4, 3, 0xec, 0x11, 2, 0x13, 1, 0]
        } else {
            Vec::new()
        };
        payload.push(0);
        payload.extend([7; 32]);
        payload.push(64);
        payload.extend(1..=64u8);
        assert_eq!(out.payload, payload);
        let mut replayed = Binding::default();
        let mut peer_out = [0; 32];
        let mut replay = connect(&raw mut replayed, &raw mut protocol, &raw mut peer_out);
        let mut fresh =
            super::super::helper_replay::fresh([0; 16], format::Chooser::Fifo, Mode::Replay);
        if profiled {
            let legacy = &payload[Negotiation::SIZE..];
            let mut wrong_profile = payload.clone();
            wrong_profile[0] = 2;
            let mut wrong_revision = payload.clone();
            wrong_revision[1] = 2;
            let mut classical = payload.clone();
            classical[4..6].copy_from_slice(&0x001d_u16.to_le_bytes());
            for bytes in [legacy, &wrong_profile, &wrong_revision, &classical, &[]] {
                let mut bad = out.clone();
                bad.payload = bytes.to_vec();
                let result = unsafe {
                    super::super::replay_delivery::replay_out(
                        &mut fresh,
                        0,
                        operation,
                        0,
                        &mut request(&mut replay),
                        bad,
                        None,
                    )
                };
                assert!(matches!(result, Err(Fault::Corrupt)));
                assert_eq!(replay.receipt, Negotiation::default());
                assert!(fresh.objects.is_empty());
                assert_eq!(peer_out, [0; 32]);
                assert!(replayed.bytes().is_empty());
            }
        }
        // SAFETY: as above.
        unsafe {
            super::super::replay_delivery::replay_out(
                &mut fresh,
                0,
                operation,
                0,
                &mut request(&mut replay),
                out,
                None,
            )
        }
        .unwrap();
        assert_eq!(replayed.bytes(), widest.as_slice());
        assert_eq!(peer_out, [7; 32]);
        if profiled {
            assert_eq!(replay.receipt, live.receipt);
        }
    }
}
