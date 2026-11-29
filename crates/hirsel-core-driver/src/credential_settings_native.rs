/// A loopback IMDSv2 server (TLS-7) that answers `rounds` credential
/// fetches with `key` as the secret access key and `token` as the session
/// token.
fn fake_imds(
    key: &'static [u8],
    token: Vec<u8>,
    rounds: usize,
) -> (u16, std::thread::JoinHandle<()>) {
    let json = [
        &br#"{"Code":"Success","Type":"AWS-HMAC","AccessKeyId":"ASIAEXAMPLE","SecretAccessKey":""#
            [..],
        key,
        br#"","Token":""#,
        &token,
        br#"","Expiration":"2026-01-01T00:00:00Z"}"#,
    ]
    .concat();
    imds_script(vec![ImdsRound::Credentials(json); rounds], 21600)
}

/// One credential fetch as a scripted IMDSv2 server answers it.
#[derive(Clone)]
enum ImdsRound {
    /// The role's credentials document.
    Credentials(Vec<u8>),
    /// This status in place of the role's credentials.
    Status(u16),
    /// The session token request is read and never answered.
    Silent,
}

/// A loopback IMDSv2 server (TLS-7) that answers one fetch per round. It
/// asserts the TTL header on each `PUT` and its session token on each `GET`.
fn imds_script(rounds: Vec<ImdsRound>, expected_ttl: u32) -> (u16, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let accept = || {
            let mut socket = crate::loopback::accept_local(&listener).unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            (socket, String::from_utf8(request).unwrap())
        };
        let answer = |mut socket: std::net::TcpStream, status: u16, body: &[u8]| {
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .unwrap();
            socket.write_all(body).unwrap();
        };
        for round in rounds {
            let (mut socket, request) = accept();
            assert!(
                request.starts_with("PUT /latest/api/token HTTP/1.1\r\n"),
                "{request}"
            );
            assert!(request.contains(&format!(
                "\r\nX-aws-ec2-metadata-token-ttl-seconds: {expected_ttl}\r\n"
            )));
            if let ImdsRound::Silent = round {
                // Held open until the fetch gives up and closes it.
                let _ = socket.read(&mut [0]);
                continue;
            }
            answer(socket, 200, b"SESSION-1");
            let (socket, request) = accept();
            assert!(
                request.starts_with("GET /latest/meta-data/iam/security-credentials/ HTTP/1.1\r\n"),
                "{request}"
            );
            assert!(request.contains("\r\nX-aws-ec2-metadata-token: SESSION-1\r\n"));
            answer(socket, 200, b"app-role\n");
            let (socket, request) = accept();
            assert!(
                request.starts_with(
                    "GET /latest/meta-data/iam/security-credentials/app-role HTTP/1.1\r\n"
                ),
                "{request}"
            );
            assert!(request.contains("\r\nX-aws-ec2-metadata-token: SESSION-1\r\n"));
            match round {
                ImdsRound::Credentials(json) => answer(socket, 200, &json),
                ImdsRound::Status(status) => answer(socket, status, b""),
                ImdsRound::Silent => unreachable!(),
            }
        }
    });
    (port, server)
}

/// TLS-7 CR3: the IMDS exchange. Each line the program prints is the outcome
/// of one fetch against a scripted IMDSv2 server, in order: an expiry of
/// `2026-11-23T12:00:00Z` read as 1795435200000000000 (`date -ud`), a 404 on
/// the role's credentials, three malformed documents (no `SecretAccessKey`,
/// an escaped value, `Code` `Expired`), `Room(20, 7)` for a 7-byte token
/// with 3 bytes of room, both strings left empty, and `Net(TimedOut)` from a
/// server that never answers under a 50 ms deadline. A `static` source is
/// refused at its spelling.
#[test]
fn cr3_imds_exchange() {
    let source = r#"
fn say(out: Stdout, text: String) -> Result[(), Exit] waits {
    result.unwrap(stdout.write(out, text))
    Ok(())
}

fn malformed(c: Cred, out: Stdout) -> Result[(), Exit] waits {
    let mut key_id = string.with_capacity(64)
    let mut token = string.with_capacity(64)
    match cred.fetch(c, mut key_id, mut token, Never) {
        Error(Malformed) => say(out, "malformed\n"),
        _ => Error(Exit(status: 9)),
    }
}

pub fn main(c: Cred, clock: Clock, out: Stdout) -> Result[(), Exit] waits {
    let mut key_id = string.with_capacity(64)
    let mut token = string.with_capacity(64)
    let (_key, expires) = result.unwrap(cred.fetch(c, mut key_id, mut token, Never))
    if expires != 1795435200000000000u64 {
        return Error(Exit(status: 4))
    }
    say(out, "expiry\n")?
    let mut key_id_404 = string.with_capacity(64)
    let mut token_404 = string.with_capacity(64)
    match cred.fetch(c, mut key_id_404, mut token_404, Never) {
        Error(Status(code)) => if code == 404u16 {
            say(out, "404\n")?
        } else {
            return Error(Exit(status: 5))
        },
        _ => return Error(Exit(status: 6)),
    }
    malformed(c, out)?
    malformed(c, out)?
    malformed(c, out)?
    let mut key_id_room = string.with_capacity(64)
    let mut token_room = string.with_capacity(3)
    match cred.fetch(c, mut key_id_room, mut token_room, Never) {
        Error(Room(key_id: k, token: t)) => if k == 20u64 && t == 7u64 {
            say(out, "room[")?
            say(out, key_id_room)?
            say(out, "|")?
            say(out, token_room)?
            say(out, "]\n")?
        } else {
            return Error(Exit(status: 7))
        },
        _ => return Error(Exit(status: 8)),
    }
    let mut key_id_late = string.with_capacity(64)
    let mut token_late = string.with_capacity(64)
    match cred.fetch(c, mut key_id_late, mut token_late, At(clock, host.mono_ns(clock) + 50000000u64)) {
        Error(Net(TimedOut)) => say(out, "timeout\n"),
        _ => Error(Exit(status: 10)),
    }
}
"#;
    let document = |fields: &str| -> Vec<u8> {
        format!(
            r#"{{"Code":"Success","Type":"AWS-HMAC",{fields}"Expiration":"2026-11-23T12:00:00Z"}}"#
        )
        .into_bytes()
    };
    let good = document(
        r#""AccessKeyId":"ASIAIOSFODNN7EXAMPLE","SecretAccessKey":"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY","Token":"TOKEN07","#,
    );
    let (port, server) = imds_script(
        vec![
            ImdsRound::Credentials(good.clone()),
            ImdsRound::Status(404),
            ImdsRound::Credentials(document(
                r#""AccessKeyId":"ASIAIOSFODNN7EXAMPLE","Token":"TOKEN07","#,
            )),
            ImdsRound::Credentials(document(
                r#""AccessKeyId":"ASIA\u0049OSFODNN7EXAMPLE","SecretAccessKey":"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY","Token":"TOKEN07","#,
            )),
            ImdsRound::Credentials(
                String::from_utf8(good.clone())
                    .unwrap()
                    .replace(r#""Code":"Success""#, r#""Code":"Expired""#)
                    .into_bytes(),
            ),
            ImdsRound::Credentials(good),
            ImdsRound::Silent,
        ],
        42,
    );
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] = PackageManifest::directory(&root, package("core"), true).unwrap();
    let product = Driver::default()
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = (1 << grant_kind("Stdout").unwrap()) | (1 << grant_kind("Clock").unwrap());
    options.cred_grants = vec![
        hirsel_core_net::CredGrant::new("c", &format!("imds:127.0.0.1:{port}"), "mac").unwrap(),
    ];
    let build = product.build(&entry, &options).unwrap();
    let settings = dir.path().join("network.hcfg");
    let write_settings = |ttl| {
        std::fs::write(
            &settings,
            format!("host_v1.Network(credentials: Some(ImdsSettings(imds_ttl_s: Some({ttl}))))"),
        )
        .unwrap();
    };
    let run = || {
        Command::new(&build.executable)
            .env("HIRSEL_NETWORK_SETTINGS", &settings)
            .output()
            .unwrap()
    };
    for invalid in [0, 21601] {
        write_settings(invalid);
        let refused = run();
        assert_eq!(refused.status.code(), Some(103));
        assert_eq!(
            String::from_utf8_lossy(&refused.stderr),
            format!(
                "not started: host grants could not be configured: host.credentials.imds_ttl_s: {invalid} is outside 1..=21600\n"
            )
        );
    }
    write_settings(42);
    let output = run();
    assert!(
        output.status.success(),
        "{} {:?} {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "expiry\n404\nmalformed\nmalformed\nmalformed\nroom[|]\ntimeout\n"
    );
    assert_eq!(
        hirsel_core_net::CredGrant::parse("Cred:aws=static mac"),
        Err(hirsel_core_net::CredGrant::SYNTAX)
    );
}
