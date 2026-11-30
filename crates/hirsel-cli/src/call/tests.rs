use super::websocket::{sha1, upgrade_head_end};
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use std::io::Read;
use std::net::TcpStream;

#[test]
fn call_reports_a_server_that_closed_before_the_read() {
    use std::net::{Shutdown, TcpListener};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    drop(server);
    // Wait for the EOF before the session sets its read timeout.
    assert_eq!(stream.peek(&mut [0]).unwrap(), 0);

    let mut session = Session {
        stream,
        input: Vec::new(),
        deadline: Some(Instant::now() + Duration::from_secs(10)),
    };
    assert_eq!(
        session.message().unwrap_err().to_string(),
        "server closed the connection"
    );
}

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
    // (kind, identity, args, result, no recovery, reply bound, fingerprints,
    // revision, no slots, no value), no tables, no HTTP bindings, no hooks.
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
    describe.extend(1u64.to_le_bytes());
    describe.extend(2u64.to_le_bytes());
    blob(&mut describe, &[]);
    describe.extend(0u32.to_le_bytes());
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

/// One `exchange` against a scripted hirsel.8 server that grants one call and
/// `grant` bytes, places the entry, then ends its side. Returns the client's
/// error, the demand in its Hello (calls, bytes, head) and the length of each
/// message it sent after the Hello.
fn call_under_grant(local: bool, grant: u64) -> (Value, (u32, u64, u32), Vec<usize>) {
    use std::net::{Shutdown, TcpListener};

    fn message(stream: &mut TcpStream) -> Option<Vec<u8>> {
        let mut head = [0u8; 6];
        stream.read_exact(&mut head).ok()?;
        let len = usize::from(head[1] & 0x7f);
        assert!(head[0] == 0x82 && head[1] & 0x80 != 0 && len < 126);
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).ok()?;
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= head[2 + i % 4];
        }
        Some(payload)
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("ws://{}/", listener.local_addr().unwrap())).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut head = Vec::new();
        while upgrade_head_end(&head).is_none() {
            let mut byte = [0u8];
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let key = head
            .split("\r\n")
            .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
            .unwrap();
        let accept = BASE64.encode(&sha1(
            format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        ));
        write!(stream, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: hirsel.8\r\n\r\n").unwrap();
        let hello = message(&mut stream).unwrap();
        let want = &hello[hello.len() - 16..];
        let demand = (
            u32::from_le_bytes(want[..4].try_into().unwrap()),
            u64::from_le_bytes(want[4..12].try_into().unwrap()),
            u32::from_le_bytes(want[12..].try_into().unwrap()),
        );
        // Welcome: Caller (issuer 2, subject aa), epoch 1, the grant, frame
        // limit 262144, budget 3, no digest, target "t", n_place, time, retention.
        let mut welcome = vec![4, 0, 0, 0, 2, 1, 0, 0, 0, 0xaa];
        welcome.extend(1u64.to_le_bytes());
        welcome.extend(1u64.to_le_bytes());
        welcome.extend(grant.to_le_bytes());
        welcome.extend(1u32.to_le_bytes());
        welcome.extend(grant.to_le_bytes());
        welcome.extend(262144u32.to_le_bytes());
        welcome.extend(3u64.to_le_bytes());
        welcome.extend([0, 0, 0, 0, 1, 0, 0, 0, b't']);
        for field in [4u64, 5, 6] {
            welcome.extend(field.to_le_bytes());
        }
        // Placed(Ready(3)).
        let placed = [5, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0];
        for payload in [&welcome[..], &placed[..]] {
            stream.write_all(&[0x82, payload.len() as u8]).unwrap();
            stream.write_all(payload).unwrap();
        }
        stream.shutdown(Shutdown::Write).unwrap();
        let mut sent = Vec::new();
        while let Some(payload) = message(&mut stream) {
            sent.push(payload.len());
        }
        (demand, sent)
    });
    let entry: Entry = serde_json::from_value(json!({
        "kind": "transact", "module": ["m"], "name": "echo", "identity": [187],
        "args": Schema::value(json!([0]), vec![]),
        "result": Schema::value(json!([0]), vec![]),
        "args_fp": "1", "result_fp": "2", "slots": [],
        "recovery": local.then_some(hirsel_sdk::Recovery::Unrecovered),
    }))
    .unwrap();
    let launch = Launch {
        digest: Vec::new(),
        target: String::new(),
        n_place: "0".into(),
    };
    let frame = Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap();
    let request = exchange::EntryRequest {
        url: &url,
        frame: &frame,
        launch: &launch,
        entry: &entry,
        timeout: Duration::from_secs(10),
        credential: None,
        cancel: None,
    };
    let outcome =
        exchange(request, &[0xaa, 0xbb], None).unwrap_or_else(|error| json!(error.to_string()));
    let (demand, sent) = server.join().unwrap();
    (outcome, demand, sent)
}

#[test]
fn call_item_bytes_match_runner_charge() {
    // Bug: `hirsel call` sizes its item differently from Runner's charge, so
    // it sends over its grant (close 1008) or holds back a Call that fits.
    // Oracle: RUNNER-SPEC 3.1 and frame-vectors.json: with a 2-byte argument
    // `call_streamid` is 50 bytes and `call_local` is 34, 12 of them the frame
    // header, so Runner charges 38 and 22. A Call that went out before the
    // server ended reports LocallyUnknown.
    for (local, charge) in [(false, 38u32), (true, 22)] {
        let demand = (1, u64::from(charge), charge);
        assert_eq!(
            call_under_grant(local, u64::from(charge) - 1),
            (json!("server closed the connection"), demand, vec![])
        );
        assert_eq!(
            call_under_grant(local, u64::from(charge)),
            (
                json!({"tag": "LocallyUnknown", "reason": "server closed the connection"}),
                demand,
                vec![charge as usize + 12]
            )
        );
    }
}
