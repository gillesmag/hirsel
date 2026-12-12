use super::*;
use hirsel_client::protocol as wire;

#[test]
fn call_wrong_typed_flags_refuse_before_any_connection() {
    // Bug: encoding a flag without checking it against the Describe schema.
    // Oracle: docs/spec/sdk.md, "Calling an entry from the terminal": a flag
    // that does not fit its type is refused before anything is sent.
    // Args = record R { n: u64, label: String }; the server is a stub that
    // only answers Describe, and --url names a port nothing listens on, so
    // an unchecked flag would fail later with a probe or connect error.
    let dir = tempfile::tempdir().unwrap();
    let mut args = vec![3u8, 1, 0, 0, 0, 1, 0, 0, 0, b'R', 0, 0, 0, 0, 0, 2, 0, 0, 0];
    args.extend([0, 1, 0, 0, 0, b'n', 6]);
    args.extend([0, 5, 0, 0, 0]);
    args.extend(b"label");
    args.extend([13, 19, 0, 0, 0, 0]);
    let identity = b"\x03app@1/m/record(take app@1/m/R)->u64";
    let mut describe = Vec::new();
    let blob = |out: &mut Vec<u8>, b: &[u8]| {
        out.extend((b.len() as u32).to_le_bytes());
        out.extend(b);
    };
    // Describe: digest, target, n_place, revision, one compute export
    // (kind, identity, args, result, no recovery, reply bound, no Reads, fingerprints,
    // revision), no tables, no HTTP bindings, no hooks.
    describe.extend(u32::MAX.to_le_bytes());
    describe.extend(hirsel_core_ids::launch::DESCRIBE_VERSION.to_le_bytes());
    blob(&mut describe, &[]);
    blob(&mut describe, b"t");
    describe.extend(17u64.to_le_bytes());
    blob(&mut describe, &[]);
    describe.extend(1u32.to_le_bytes());
    describe.extend(0u32.to_le_bytes());
    blob(&mut describe, identity);
    blob(&mut describe, &args);
    blob(&mut describe, &[3, 0, 0, 0, 0, 6]);
    describe.extend(0u32.to_le_bytes());
    describe.extend(48u64.to_le_bytes());
    describe.extend(0u32.to_le_bytes());
    describe.extend(1u64.to_le_bytes());
    describe.extend(2u64.to_le_bytes());
    blob(&mut describe, &[]);
    describe.extend(0u32.to_le_bytes());
    describe.extend(0u32.to_le_bytes());
    describe.extend(0u32.to_le_bytes());
    describe.extend(0u32.to_le_bytes());
    describe.extend(0u32.to_le_bytes());
    let server = dir.path().join("server");
    std::fs::write(&server, []).unwrap();
    let attempt = |flags: &[&str]| {
        let mut call = vec!["m/record".to_owned()];
        call.extend(flags.iter().map(|f| (*f).to_owned()));
        let options = Options {
            server: Some(server.clone()),
            url: Some("ws://127.0.0.1:1/".into()),
            n_place: 17,
            place_timeout: Duration::from_secs(1),
            timeout: Duration::from_secs(1),
            stream: None,
            each: None,
            credential: None,
            follow: false,
            list: false,
            call,
        };
        run_with(options, |_, _, _| Ok(describe.clone()))
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        attempt(&["--n", "seven", "--label", "x"]),
        "--n expects u64: `seven` is not a decimal integer"
    );
    assert_eq!(
        attempt(&["--n", "18446744073709551616", "--label", "x"]),
        "--n expects u64: 18446744073709551616 is outside 0..=18446744073709551615"
    );
    assert_eq!(attempt(&["--label", "x"]), "missing --n u64");
}

#[test]
fn call_malformed_tags_refuse_as_wrong_typed_arguments() {
    // A sum Choice with one variant, Pick(u8), and no type arguments.
    let choice = Schema::read(
        b"\x03\x01\x00\x00\x00\x06\x00\x00\x00Choice\x00\x00\x00\x00\
          \x01\x01\x00\x00\x00\x00\x04\x00\x00\x00Pick\x01\x00\x00\x00\x03\
          \x13\x00\x00\x00\x00",
    )
    .unwrap();
    let option = Schema::read(&[3, 0, 0, 0, 0, 16, 3]).unwrap();
    let result = Schema::read(&[3, 0, 0, 0, 0, 17, 3, 3]).unwrap();
    for (schema, name) in [
        (choice, "Choice"),
        (option, "Option[u8]"),
        (result, "Result[u8, u8]"),
    ] {
        for malformed in [
            "null",
            r#""Pick""#,
            "0",
            "false",
            "[]",
            "{}",
            r#"{"tag":null}"#,
            r#"{"tag":7}"#,
            r#"{"tag":"Unknown"}"#,
        ] {
            let error = arguments(&schema, &["--arg".into(), malformed.into()]).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("value expected {name}, got {malformed}")
            );
        }
    }
}

/// A scripted Place serving one recovered transact entry `put(v: u64) ->
/// Result[(), String]` by STORE-SPEC §1.8's recovery table: each stream keeps
/// only its latest position, the request digest there and the stored reply.
/// `put` stores `v` as a row, and returns `Error` without writing for `v = 0`.
#[derive(Default)]
struct StreamPlace {
    latest: std::collections::HashMap<(u64, u64), (u64, Vec<u8>, wire::Outcome)>,
    /// Store rows, one per applied `put`.
    rows: Vec<u64>,
    /// Each position whose body ran.
    ran: Vec<u64>,
}

impl StreamPlace {
    fn admit(&mut self, stream: &wire::StreamId, p: u64, arg: &[u8]) -> wire::Outcome {
        use sha2::Digest as _;
        let digest = sha2::Sha256::digest(arg).to_vec();
        let key = (stream.t, stream.n);
        match self.latest.get(&key) {
            Some((q, stored, outcome)) if p == *q => {
                return if *stored == digest {
                    outcome.clone()
                } else {
                    wire::Outcome::Refused(wire::Refusal::RequestMismatch)
                };
            }
            Some((q, ..)) if p == q + 1 => {}
            None if p == 0 => {}
            _ => return wire::Outcome::Refused(wire::Refusal::HistoryUnavailable),
        }
        let v = u64::from_le_bytes(arg.try_into().unwrap());
        self.ran.push(p);
        let value = if v == 0 {
            json!({"tag": "Error", "value": "zero"})
        } else {
            self.rows.push(v);
            json!({"tag": "Ok", "value": null})
        };
        let outcome = wire::Outcome::Returned(encode(&put_result(), &value).unwrap());
        self.latest.insert(key, (p, digest, outcome.clone()));
        outcome
    }
}

fn put_result() -> Schema {
    Schema::value(json!([17, [0], [13]]), vec![])
}

/// Serves `place` on every connection until the test ends: Welcome and
/// Placed(Ready(3)), then a LatestPosition per Latest and a Batch per Call.
fn serve_stream_place(
    place: std::sync::Arc<std::sync::Mutex<StreamPlace>>,
    tls: Option<std::sync::Arc<rustls::ServerConfig>>,
) -> (String, StreamPeer) {
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
    use hirsel_client::codec;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn message(stream: &mut impl Read) -> Option<Vec<u8>> {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).ok()?;
        if head[0] & 0x0f == 0x8 {
            return None;
        }
        let len = match head[1] & 0x7f {
            126 => {
                let mut n = [0u8; 2];
                stream.read_exact(&mut n).ok()?;
                usize::from(u16::from_be_bytes(n))
            }
            127 => {
                let mut n = [0u8; 8];
                stream.read_exact(&mut n).ok()?;
                usize::try_from(u64::from_be_bytes(n)).ok()?
            }
            n => usize::from(n),
        };
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask).ok()?;
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).ok()?;
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
        Some(payload)
    }
    fn send(stream: &mut impl Write, frame: &wire::Frame) {
        let payload = codec::encode(frame).unwrap();
        let len = u16::try_from(payload.len()).unwrap();
        if len < 126 {
            stream.write_all(&[0x82, len as u8]).unwrap();
        } else {
            stream.write_all(&[0x82, 126]).unwrap();
            stream.write_all(&len.to_be_bytes()).unwrap();
        }
        stream.write_all(&payload).unwrap();
        stream.flush().unwrap();
    }

    fn serve(mut stream: impl Read + Write, place: &Arc<Mutex<StreamPlace>>) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8];
            if stream.read_exact(&mut byte).is_err() {
                return;
            }
            head.push(byte[0]);
        }
        if head.starts_with(b"GET /place/manifest.json HTTP/1.1\r\n") {
            let body = json!({
                "version": 2,
                "launch": {"digest": [], "target": "", "n_place": "0"},
                "entries": [put_entry()],
            })
            .to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            stream.flush().unwrap();
            return;
        }
        if head.starts_with(b"GET /place") {
            assert!(head.starts_with(b"GET /place?from=test HTTP/1.1\r\n"));
        }
        let key = head
            .split(|byte| *byte == b'\n')
            .find_map(|line| {
                line.strip_prefix(b"Sec-WebSocket-Key: ")?
                    .strip_suffix(b"\r")
            })
            .and_then(|value| std::str::from_utf8(value).ok())
            .unwrap();
        let accept = BASE64.encode(hirsel_client::live::sha1(
            format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        ));
        write!(stream, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: hirsel.15\r\n\r\n").unwrap();
        stream.flush().unwrap();
        message(&mut stream).unwrap();
        let credit = wire::CallCredit {
            calls: 1 << 20,
            byte_count: 1 << 20,
            share_calls: 1 << 20,
            share_bytes: 1 << 20,
        };
        let caller = wire::Caller {
            issuer: 2,
            subject: vec![0xaa],
        };
        // An empty launch digest leaves the launch identity unchecked.
        let welcome = wire::Frame::Welcome(
            caller,
            1,
            credit,
            262_144,
            8, // put takes one encoded u64
            vec![],
            "t".into(),
            4,
            5,
            6,
            wire::StoreId { hi: 0, lo: 0 },
            0,
            wire::QueueLimits {
                item_bytes: 262144,
                positions: 64,
                retained_bytes: 65536,
            },
        );
        send(&mut stream, &welcome);
        send(&mut stream, &wire::Frame::Placed(wire::Entry::Ready(3)));
        let mut version = 7;
        while let Some(payload) = message(&mut stream) {
            let mut place = place.lock().unwrap();
            let reply = match codec::decode::<wire::Frame>(&payload).unwrap() {
                wire::Frame::Latest(id) => {
                    let latest = place
                        .latest
                        .get(&(id.t, id.n))
                        .map(|(q, digest, _)| (*q, digest.clone()));
                    wire::Frame::LatestPosition(id, latest)
                }
                wire::Frame::Call(items, _) => {
                    let wire::CallStart::StreamStart(_, item) = &items[0] else {
                        panic!("expected stream call")
                    };
                    let outcome = place.admit(&item.stream, item.p, &item.arg);
                    version += 1;
                    let done = wire::Done {
                        stream: item.stream.clone(),
                        p: item.p,
                        outcome,
                    };
                    wire::Frame::Batch(
                        version,
                        wire::Server::Holder,
                        0,
                        vec![],
                        vec![done],
                        vec![],
                        vec![],
                        None,
                    )
                }
                _ => continue,
            };
            send(&mut stream, &reply);
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let port = address.port();
    let url = if tls.is_some() {
        format!("wss://localhost:{port}/place?from=test")
    } else {
        format!("ws://127.0.0.1:{port}/")
    };
    let (stop, closed) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        for stream in listener.incoming() {
            if closed.try_recv().is_ok() {
                break;
            }
            let stream = stream.unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            match &tls {
                Some(config) => serve(
                    rustls::StreamOwned::new(
                        rustls::ServerConnection::new(Arc::clone(config)).unwrap(),
                        stream,
                    ),
                    &place,
                ),
                None => serve(stream, &place),
            }
        }
    });
    (
        url,
        StreamPeer {
            stop,
            address,
            worker: Some(worker),
        },
    )
}

struct StreamPeer {
    stop: std::sync::mpsc::Sender<()>,
    address: std::net::SocketAddr,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for StreamPeer {
    fn drop(&mut self) {
        if self.stop.send(()).is_ok() {
            let _ = std::net::TcpStream::connect(self.address);
        }
        let joined = self.worker.take().unwrap().join();
        if !std::thread::panicking() {
            joined.unwrap();
        }
    }
}

fn put_entry() -> Value {
    json!({
        "kind": "transact", "module": ["m"], "name": "put", "identity": b"\x03app@1/m/put(take u64)->u64".to_vec(),
        "args": Schema::value(json!([6]), vec![]),
        "result": put_result(),
        "args_fp": "1", "result_fp": "2", "slots": [],
        "recovery": hirsel_sdk::Recovery::Recovered,
    })
}

#[test]
fn call_catalog_lists_and_selects_canonical_export_keys() {
    let row = |module: &[&str], name: &str, identity: &[u8]| {
        let mut value = put_entry();
        value["module"] = json!(module);
        value["name"] = json!(name);
        value["identity"] = json!(identity);
        value
    };
    let child = b"\x03app@1/a/b/c(take u64)->u64";
    let parent = b"\x03app@1/a/b(take u64)->u64";
    let literal = b"\x03app@1/a%2Eb/c%2Fd(take u64)->u64";
    let mut manifest = json!({
        "version": 2, "launch": {"digest": [], "target": "test", "n_place": "0"},
        "entries": [row(&["a", "b"], "c", child), row(&["a"], "b", parent),
                    row(&["a.b"], "c/d", literal)],
    });
    let catalog = Catalog::read(manifest.to_string().as_bytes()).unwrap();
    let listing = listing(&catalog);
    assert_eq!(
        listing
            .lines()
            .skip(1)
            .take(3)
            .map(|line| line.split_whitespace().next().unwrap())
            .collect::<Vec<_>>(),
        ["a.b/c", "a/b", "a%2Eb/c%2Fd"],
    );
    for (key, identity) in [
        ("a.b/c", child.as_slice()),
        ("a/b", parent.as_slice()),
        ("a%2Eb/c%2Fd", literal.as_slice()),
    ] {
        assert_eq!(catalog.select(key).unwrap().identity, identity);
    }
    assert!(catalog.select("a.b/c/d").is_err());
    let alias = b"\x03elsewhere@1/a/%62(take u32)->u32";
    manifest["entries"]
        .as_array_mut()
        .unwrap()
        .push(row(&["a"], "b", alias));
    let error = Catalog::read(manifest.to_string().as_bytes())
        .err()
        .unwrap()
        .to_string();
    assert!(error.starts_with("DuplicateStubName("), "{error}");
    assert!(error.contains("app@1/a/b(take u64)->u64"), "{error}");
    assert!(
        error.contains("elsewhere@1/a/%62(take u32)->u32"),
        "{error}"
    );
}

/// Runs `hirsel call --each` over `lines` (JSONL) against `url`, on one
/// fixed stream. Returns the exit status, or the refusal text.
fn call_each(url: &Url, lines: &str) -> Result<i32, String> {
    let entry: Entry = serde_json::from_value(put_entry()).unwrap();
    let launch = Launch {
        digest: Vec::new(),
        target: String::new(),
        n_place: "0".into(),
    };
    let frame = Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap();
    let request = session::EntryRequest {
        url,
        frame: &frame,
        launch: &launch,
        entry: &entry,
        timeout: Duration::from_secs(10),
        credential: None,
        cancel: None,
    };
    let lines = each::lines(&entry.args, lines).map_err(|e| e.to_string())?;
    each::run(request, &entry.result, (5, 6), &lines, std::io::sink()).map_err(|e| e.to_string())
}

fn stream_place() -> (
    std::sync::Arc<std::sync::Mutex<StreamPlace>>,
    Url,
    StreamPeer,
) {
    let place = std::sync::Arc::default();
    let (url, peer) = serve_stream_place(std::sync::Arc::clone(&place), None);
    (place, Url::parse(&url).unwrap(), peer)
}

#[test]
fn call_each_rerun_applies_nothing() {
    // Bug: --each sends each line as a fresh call (its own stream, or a
    // position that does not come from the line), so rerunning the file applies
    // every line again. Oracle: STORE-SPEC §1.8: line i at position i of one
    // stream is a Duplicate on resend; the Store rows after the rerun equal the
    // rows after the first run.
    // A wss:// Place serves both its manifest and its WebSocket over TLS.
    // The certificate is valid for localhost, so the IP spelling must refuse.
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    std::fs::write(
        &ca,
        include_bytes!("../../../hirsel-core-rt/testdata/tls/sts-ca.pem"),
    )
    .unwrap();
    let cert = CertificateDer::from_pem_slice(include_bytes!(
        "../../../hirsel-core-rt/testdata/tls/sts.pem"
    ))
    .unwrap();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!(
        "../../../hirsel-core-rt/testdata/tls/sts.key.pem"
    ))
    .unwrap();
    let tls = rustls::ServerConfig::builder_with_provider(hirsel_tls::OwnedKex::Hybrid.provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let place = Arc::default();
    let (url, _peer) = serve_stream_place(Arc::clone(&place), Some(Arc::new(tls)));
    let file = dir.path().join("calls.jsonl");
    std::fs::write(&file, "{\"arg\": 1}\n{\"arg\": 2}\n{\"arg\": 3}\n").unwrap();
    let driver = std::env::var_os("HIRSEL_DEV_TEST_DRIVER").map_or_else(
        || {
            std::env::current_exe()
                .unwrap()
                .parent()
                .unwrap()
                .join("../hirsel")
        },
        |path| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path)
        },
    );
    let call = |url: &str| {
        Command::new(&driver)
            .env("SSL_CERT_FILE", &ca)
            .args([
                "call",
                "--url",
                url,
                "--stream",
                "05000000000000000600000000000000",
                "--each",
            ])
            .arg(&file)
            .args(["--", "m/put"])
            .output()
            .unwrap()
    };
    let first = call(&url);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let after_first = place.lock().unwrap().rows.clone();
    assert_eq!(after_first, [1, 2, 3]);
    let second = call(&url);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(place.lock().unwrap().rows, after_first);

    let mismatch = call(&url.replace("localhost", "127.0.0.1"));
    assert!(!mismatch.status.success(), "accepted the wrong TLS name");
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("certificate"));
    assert_eq!(place.lock().unwrap().rows, after_first);

    let mut mcp = Command::new(&driver)
        .env("SSL_CERT_FILE", &ca)
        .env("HIRSEL_TEST_PLACE_CREDENTIAL", "aa")
        .args([
            "mcp",
            "--url",
            &url,
            "--credential-env",
            "HIRSEL_TEST_PLACE_CREDENTIAL",
            "--allow",
            "m/put",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = mcp.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25"}})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "m.put", "arguments": {"arg": 4}}})
    )
    .unwrap();
    let mut replies = BufReader::new(mcp.stdout.take().unwrap()).lines();
    let mut tools = None;
    let mut outcome = None;
    while let Some(Ok(line)) = replies.next() {
        let reply: Value = serde_json::from_str(&line).unwrap();
        match reply["id"].as_u64() {
            Some(2) => tools = Some(reply),
            Some(3) => outcome = Some(reply),
            _ => {}
        }
        if tools.is_some() && outcome.is_some() {
            break;
        }
    }
    drop(input);
    let response = mcp.wait_with_output().unwrap();
    assert!(
        response.status.success(),
        "{}",
        String::from_utf8_lossy(&response.stderr)
    );
    assert_eq!(tools.unwrap()["result"]["tools"][0]["name"], "m.put");
    let outcome = outcome.unwrap();
    assert_eq!(outcome["result"]["isError"], false, "{outcome}");
    assert_eq!(
        outcome["result"]["structuredContent"]["tag"], "Returned",
        "{outcome}"
    );
    assert_eq!(place.lock().unwrap().rows, [1, 2, 3, 4]);
}

#[test]
fn call_each_resumes_past_a_spent_line_without_rerunning_it() {
    // Bug: a rerun after an entry Error at line k stops again at k's stored
    // failure, or runs k again. Oracle: STORE-SPEC §1.8 P1: an Error spends
    // position k; the rerun reports it as already ran and applies k + 1 onward,
    // so every other line applies once and k's body ran once.
    let (place, url, _peer) = stream_place();
    let file = "{\"arg\": 1}\n{\"arg\": 2}\n{\"arg\": 0}\n{\"arg\": 4}\n{\"arg\": 5}\n";
    assert_eq!(call_each(&url, file), Ok(1));
    assert_eq!(place.lock().unwrap().rows, [1, 2]);
    assert_eq!(call_each(&url, file), Ok(0));
    let place = place.lock().unwrap();
    assert_eq!(place.rows, [1, 2, 4, 5]);
    assert_eq!(place.ran, [0, 1, 2, 3, 4]);
}

#[test]
fn call_each_refuses_a_line_edited_after_it_ran() {
    // Bug: a rerun whose line at the stream's latest position changed carries
    // on past the RequestMismatch and applies later lines. Oracle: STORE-SPEC
    // §1.8 P2: the run is refused and applies nothing.
    let (place, url, _peer) = stream_place();
    assert_eq!(
        call_each(&url, "{\"arg\": 1}\n{\"arg\": 2}\n{\"arg\": 3}\n"),
        Ok(0)
    );
    assert_eq!(
        call_each(
            &url,
            "{\"arg\": 1}\n{\"arg\": 2}\n{\"arg\": 9}\n{\"arg\": 4}\n"
        ),
        Err("line 3 changed after it ran on this stream; use a new --stream".into())
    );
    assert_eq!(place.lock().unwrap().rows, [1, 2, 3]);
}
