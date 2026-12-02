//! The issue arguments of the TLS operations (recording.md, Sockets).
use super::*;

/// `TLS_CONNECT`'s name, trust, ALPN list and, for `connect_presenting`, its
/// chain and key designation and policy; `TLS_ACCEPT`'s chain, key
/// designation and policy, and ALPN list. Other operations add nothing.
pub(super) unsafe fn args(request: &Request, args: &mut Vec<u8>) {
    // SAFETY: the network adapter pins the request's views and state.
    unsafe {
        if request.operation == TLS_CONNECT {
            let tls = &*request.path.cast::<hirsel_rt_host::tls::TlsRequest>();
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
        if request.operation == TLS_ACCEPT {
            // The chain in order, the key's designation and policy, and the
            // server's ALPN list; never the key's bytes (TLS-9).
            let tls = &*request
                .path
                .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>();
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
            // `accept_verified` adds its roots' digest (TLS-9).
            if tls.verifies() {
                args.push(1);
                args.extend_from_slice(&tls.roots_digest());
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
        let request = Request {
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
}
