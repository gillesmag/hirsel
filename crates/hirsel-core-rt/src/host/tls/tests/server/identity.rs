use super::client::paused_client;
use super::*;
use std::sync::mpsc::Sender;

#[test]
fn selected_client_identity_authorizes_only_the_bound_name() {
    use hirsel_core_net::tls::{negotiation::PUBLIC_WEB, peer_words};
    use ring::digest::{SHA256, digest};

    let mut run = Run::new();
    let server = run.serving();
    let leaf = fixture("alpha.der");
    let roots = fixture("client-ca.pem");
    let pin = hirsel_core_ids::hex::encode(digest(&SHA256, &roots).as_ref());
    let rule =
        |names: &str, port: u16| format!("TlsClient {names} {port}-{port} Roots=sha256:{pin}");
    let n = run.grant(&rule("*", server.port));
    let split = run.grant(&format!(
        "{};{}",
        rule("alpha.test", server.port),
        rule("beta.test", server.port.wrapping_add(1)),
    ));
    let secret = run.serving_key("alpha", b"tls_serve");
    let hello = |run: &mut Run, certificate| {
        let client = certified_client(server.port, Some("alpha.test"), &[], certificate);
        let key = run.take(&server, &client);
        let hello = run.hello(key);
        assert_eq!(hello.error, IoError::OK);
        (client, hello.value)
    };

    for (certificate, expected, bound, profile) in [
        ("client-multi", Some("BETA.TEST."), "beta.test", PUBLIC_WEB),
        ("client-reordered", Some("beta.test"), "beta.test", 0),
        ("client-multi", Some("alpha.test"), "alpha.test", 0),
        ("client-multi", Some("192.0.2.7"), "192.0.2.7", 0),
        ("client-singleton", None, "beta.test", 0),
    ] {
        let (client, hello) = hello(&mut run, Some(certificate));
        let (accepted, receipt) = run.serve_identity(
            n,
            hello,
            &[&leaf],
            secret,
            &roots,
            (expected.map(str::as_bytes), profile),
        );
        assert_eq!(
            accepted.outcome.error,
            IoError::OK,
            "{certificate} {expected:?}"
        );
        let key = accepted.outcome.value;
        assert_eq!(run.verified_name(key | 2), bound.as_bytes());
        let evidence = run.files.tls_peer_evidence(key).unwrap();
        assert_eq!(evidence.name.as_deref(), Some(bound));
        let digest = digest(&SHA256, &fixture(&format!("{certificate}.der")));
        assert_eq!(
            accepted.peer,
            peer_words(digest.as_ref().try_into().unwrap())
        );
        if profile != 0 {
            assert_eq!(receipt as u16, 0x0304);
            assert_eq!(receipt >> 48, 2);
        }
        let wrong = if bound == "alpha.test" {
            b"tls_send(beta.test)".as_slice()
        } else {
            b"tls_send(alpha.test)"
        };
        let (sent, calls) = send_named_secret(&mut run, key, wrong);
        assert_error(sent, DENIED);
        assert!(calls.is_empty(), "{calls:?}");
        let uses = format!("tls_send({bound})");
        let (sent, _) = send_named_secret(&mut run, key, uses.as_bytes());
        assert_error(sent, Outcome::default());
        run.release_halves(key);
        assert_eq!(client.peer.joined().unwrap().2, b"ABCDE");
    }

    let mismatch = tls_failure(0, 1);
    for (grant, certificate, expected, trust, refusal) in [
        (n, Some("client-multi"), None, roots.as_slice(), mismatch),
        (
            n,
            Some("client-multi"),
            Some("absent.test"),
            &roots,
            mismatch,
        ),
        (
            n,
            Some("client-multi"),
            Some("::ffff:192.0.2.7"),
            &roots,
            mismatch,
        ),
        (
            n,
            Some("client-duplicate"),
            Some("beta.test"),
            &roots,
            mismatch,
        ),
        (
            n,
            Some("client-dns-ip"),
            Some("192.0.2.7"),
            &roots,
            mismatch,
        ),
        (
            n,
            Some("client-wildcard"),
            Some("beta.test"),
            &roots,
            mismatch,
        ),
        (n, Some("client-cn"), Some("beta.test"), &roots, mismatch),
        (
            split,
            Some("client-multi"),
            Some("beta.test"),
            &roots,
            mismatch,
        ),
        (
            n,
            Some("client-invalid-ip"),
            Some("beta.test"),
            &roots,
            tls_failure(0, 4),
        ),
        (
            n,
            Some("client-server-eku"),
            Some("beta.test"),
            &roots,
            tls_failure(0, 4),
        ),
        (
            n,
            Some("beta"),
            Some("beta.test"),
            &roots,
            tls_failure(0, 0),
        ),
        (n, None, Some("beta.test"), &roots, tls_failure(0, 5)),
        (n, Some("client-multi"), Some(""), &roots, tls_failure(1, 0)),
        (
            n,
            Some("client-multi"),
            Some("*.test"),
            &roots,
            tls_failure(1, 0),
        ),
        (
            n,
            Some("client-multi"),
            Some(""),
            &fixture("ca.pem"),
            DENIED,
        ),
    ] {
        let (client, hello) = hello(&mut run, certificate);
        let (rejected, receipt) = run.serve_identity(
            grant,
            hello,
            &[&leaf],
            secret,
            trust,
            (expected.map(str::as_bytes), PUBLIC_WEB),
        );
        assert_error(rejected.outcome, refusal);
        assert_eq!(
            (rejected.outcome.value, rejected.peer, receipt),
            (0, [0; 4], 0)
        );
        assert!(run.files.tls_peer_evidence(hello).is_none());
        assert!(run.verified_name(hello | 2).is_empty());
        if let Ok((_, _, received)) = client.peer.joined() {
            assert!(received.is_empty());
        }
    }
    run.release(server.listener);
}

struct ParkedAccept<'a> {
    net: u64,
    hello: u64,
    server_key: u64,
    leaf: &'a [u8],
    roots: &'a [u8],
    expected: &'static [u8],
    outcome: Outcome,
}

unsafe extern "C" fn parked_accept(context: *mut Context, _: *mut u8, input_at: *mut u8) -> u8 {
    unsafe {
        let call = &mut *input_at.cast::<*mut ParkedAccept<'_>>().read();
        call.outcome = hirsel_core_tls_accept_verified_v2(
            context,
            call.net,
            call.hello,
            &list(&[input(call.leaf)]),
            call.server_key,
            &input(call.roots),
            1,
            &input(call.expected),
            &list(&[]),
            0,
            0,
            0,
            0,
            &mut 0,
            28,
        )
        .outcome;
    }
    0
}

struct Overlap<'a> {
    accepts: [ParkedAccept<'a>; 2],
    releases: [Sender<()>; 2],
    cancel_first: bool,
}

unsafe extern "C" fn overlap(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    unsafe {
        let pair = &mut *input.cast::<*mut Overlap<'_>>().read();
        let children = pair.accepts.each_mut().map(|call| {
            let mut call = ptr::from_mut(call);
            let child = hirsel_core_spawn(
                context,
                0,
                65536,
                (&raw mut call).cast(),
                parked_accept,
                crate::tasks_tests::layout::<*mut ParkedAccept<'_>, ()>(0),
                5,
            );
            assert!(!child.task.is_null());
            child.task
        });
        checkpoint();
        assert!(
            children
                .into_iter()
                .all(|task| task_waits_for_provider(task))
        );
        pair.releases[1].send(()).unwrap();
        assert_eq!(
            hirsel_core_join(context, children[1], ptr::null_mut(), 5).status,
            0
        );
        if pair.cancel_first {
            hirsel_core_cancel(context, children[0]);
        } else {
            pair.releases[0].send(()).unwrap();
        }
        assert_eq!(
            hirsel_core_join(context, children[0], ptr::null_mut(), 5).status,
            0
        );
        if pair.cancel_first {
            pair.releases[0].send(()).unwrap();
        }
    }
    0
}

#[test]
fn selected_client_identity_is_per_handshake_through_completion_and_cancel() {
    use ring::digest::{SHA256, digest};

    let mut run = Run::new();
    let server = run.serving();
    let leaf = fixture("alpha.der");
    let roots = fixture("client-ca.pem");
    let pin = hirsel_core_ids::hex::encode(digest(&SHA256, &roots).as_ref());
    let net = run.grant(&format!(
        "TlsClient *.test {0}-{0} Roots=sha256:{pin}",
        server.port
    ));
    let server_key = run.serving_key("alpha", b"tls_serve");
    for cancel_first in [false, true] {
        let (first, release_first) = paused_client(server.port);
        let (second, release_second) = paused_client(server.port);
        let jobs = [
            (&first, b"alpha.test".as_slice()),
            (&second, b"beta.test".as_slice()),
        ];
        let accepts = jobs.map(|(client, expected)| {
            let socket = run.take(&server, client);
            let hello = run.hello(socket);
            assert_eq!(hello.error, IoError::OK);
            ParkedAccept {
                net,
                hello: hello.value,
                server_key,
                leaf: &leaf,
                roots: &roots,
                expected,
                outcome: Outcome::default(),
            }
        });
        let mut pair = Overlap {
            accepts,
            releases: [release_first, release_second],
            cancel_first,
        };
        let mut argument = &raw mut pair;
        unsafe {
            hirsel_rt_kernel::causes::task_start(&mut run.context).unwrap();
            assert_eq!(
                run_root(
                    &raw mut *run.context,
                    overlap,
                    (&raw mut argument).cast(),
                    ptr::null_mut(),
                    size_of::<*mut Overlap<'_>>(),
                    0,
                    Default::default(),
                ),
                0
            );
        }
        for (i, (accepted, client)) in pair.accepts.into_iter().zip([first, second]).enumerate() {
            if i == 0 && cancel_first {
                assert_eq!((accepted.outcome.value, accepted.outcome.error.tag), (0, 7));
                assert!(run.files.tls_peer_evidence(accepted.hello).is_none());
            } else {
                assert_eq!(accepted.outcome.error, IoError::OK);
                let key = accepted.outcome.value;
                assert_eq!(run.verified_name(key | 2), accepted.expected);
                run.release_halves(key);
            }
            if let Ok((_, _, received)) = client.peer.joined() {
                assert!(received.is_empty());
            }
        }
    }
    run.release(server.listener);
}
