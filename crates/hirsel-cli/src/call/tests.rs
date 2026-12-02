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
    let identity = b"\x02app@1/m/record(take app@1/m/R)->u64";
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
fn serve_stream_place(place: std::sync::Arc<std::sync::Mutex<StreamPlace>>) -> Url {
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
    use hirsel_client::codec;
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};

    fn message(stream: &mut TcpStream) -> Option<Vec<u8>> {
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
    fn send(stream: &mut TcpStream, frame: &wire::Frame) {
        let payload = codec::encode(frame).unwrap();
        assert!(payload.len() < 126);
        stream.write_all(&[0x82, payload.len() as u8]).unwrap();
        stream.write_all(&payload).unwrap();
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("ws://{}/", listener.local_addr().unwrap())).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0u8];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            let key = head
                .split("\r\n")
                .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
                .unwrap();
            let accept = BASE64.encode(hirsel_client::live::sha1(
                format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
            ));
            write!(stream, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: hirsel.10\r\n\r\n").unwrap();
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
                3,
                vec![],
                "t".into(),
                4,
                5,
                6,
                wire::StoreId { hi: 0, lo: 0 },
                0,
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
                        let item = &items[0];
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
                        )
                    }
                    _ => continue,
                };
                send(&mut stream, &reply);
            }
        }
    });
    url
}

/// Runs `hirsel call --each` over `lines` (JSONL) against `url`, on one
/// fixed stream. Returns the exit status, or the refusal text.
fn call_each(url: &Url, lines: &str) -> Result<i32, String> {
    let entry: Entry = serde_json::from_value(json!({
        "kind": "transact", "module": ["m"], "name": "put", "identity": [187],
        "args": Schema::value(json!([6]), vec![]),
        "result": put_result(),
        "args_fp": "1", "result_fp": "2", "slots": [],
        "recovery": hirsel_sdk::Recovery::Recovered,
    }))
    .unwrap();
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

fn stream_place() -> (std::sync::Arc<std::sync::Mutex<StreamPlace>>, Url) {
    let place = std::sync::Arc::default();
    let url = serve_stream_place(std::sync::Arc::clone(&place));
    (place, url)
}

#[test]
fn call_each_rerun_applies_nothing() {
    // Bug: --each sends each line as a fresh call (its own stream, or a
    // position that does not come from the line), so rerunning the file applies
    // every line again. Oracle: STORE-SPEC §1.8: line i at position i of one
    // stream is a Duplicate on resend; the Store rows after the rerun equal the
    // rows after the first run.
    let (place, url) = stream_place();
    let file = "{\"arg\": 1}\n{\"arg\": 2}\n{\"arg\": 3}\n";
    assert_eq!(call_each(&url, file), Ok(0));
    let after_first = place.lock().unwrap().rows.clone();
    assert_eq!(after_first, [1, 2, 3]);
    assert_eq!(call_each(&url, file), Ok(0));
    assert_eq!(place.lock().unwrap().rows, after_first);
}

#[test]
fn call_each_resumes_past_a_spent_line_without_rerunning_it() {
    // Bug: a rerun after an entry Error at line k stops again at k's stored
    // failure, or runs k again. Oracle: STORE-SPEC §1.8 P1: an Error spends
    // position k; the rerun reports it as already ran and applies k + 1 onward,
    // so every other line applies once and k's body ran once.
    let (place, url) = stream_place();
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
    let (place, url) = stream_place();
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
