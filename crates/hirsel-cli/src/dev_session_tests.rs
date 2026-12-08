use super::session::{self, Current, Release, Releases};
use hirsel_client::{
    codec::{decode, encode},
    protocol::{
        CallCredit, Caller, Entry, Fault, Frame, Outcome, Part, PartKind, Recovery, SUBPROTOCOL,
        StoreId, Want, WindowWant,
    },
};
use hirsel_sdk::{Describe, EntryKind, Exported, Schema};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
    thread,
    time::Duration,
};

fn upgrade_heads() -> (String, String) {
    let request = format!(
        "GET /hirsel HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: {SUBPROTOCOL}\r\n\r\n"
    );
    let switching = format!(
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
         Sec-WebSocket-Protocol: {SUBPROTOCOL}\r\n\r\n"
    );
    (request, switching)
}

fn entry_id(sig: &str) -> Vec<u8> {
    let mut out = vec![hirsel_core_ids::CODE_IDENTITY_VERSION];
    out.extend_from_slice(sig.as_bytes());
    out
}

const UNIT_SCHEMA: &[u8] = &[3, 0, 0, 0, 0, 0];

fn blob(wire: &mut Vec<u8>, bytes: &[u8]) {
    wire.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    wire.extend_from_slice(bytes);
}

fn describe_one(
    kind: EntryKind,
    sig: &str,
    args_fp: u64,
    result_fp: u64,
    recovery: Option<hirsel_sdk::Recovery>,
    result: &[u8],
) -> Result<Describe, Box<dyn std::error::Error>> {
    let mut wire = vec![255, 255, 255, 255, 12, 0, 0, 0];
    blob(&mut wire, &[1; 32]);
    blob(&mut wire, b"x86_64-unknown-linux-gnu");
    wire.extend_from_slice(&1024u64.to_le_bytes());
    blob(&mut wire, &[2; 32]);
    wire.extend_from_slice(&1u32.to_le_bytes());
    wire.extend_from_slice(&(kind as u32).to_le_bytes());
    blob(&mut wire, &entry_id(sig));
    blob(&mut wire, UNIT_SCHEMA);
    blob(&mut wire, result);
    wire.extend_from_slice(&u32::from(recovery.is_some()).to_le_bytes());
    if let Some(recovery) = recovery {
        wire.extend_from_slice(&(recovery as u32).to_le_bytes());
    }
    wire.extend_from_slice(&0u64.to_le_bytes());
    wire.extend_from_slice(&u32::from(kind == EntryKind::Query).to_le_bytes());
    if kind == EntryKind::Query {
        wire.extend_from_slice(&0u32.to_le_bytes()); // Reads::Primary
    }
    wire.extend_from_slice(&args_fp.to_le_bytes());
    wire.extend_from_slice(&result_fp.to_le_bytes());
    blob(&mut wire, &[1; 32]);
    wire.extend_from_slice(&[0; 20]); // tables, bindings, hooks, host entries, sizing
    Describe::read(&wire)
}

fn exported(
    kind: EntryKind,
    sig: &str,
    args_fp: u64,
    result_fp: u64,
    recovery: Option<hirsel_sdk::Recovery>,
) -> Exported {
    let mut result = Vec::new();
    match kind {
        EntryKind::Query => {
            blob(&mut result, UNIT_SCHEMA);
            result.extend_from_slice(&0u32.to_le_bytes());
        }
        EntryKind::Room => {
            for bytes in [UNIT_SCHEMA, &[0; 4], UNIT_SCHEMA, UNIT_SCHEMA] {
                blob(&mut result, bytes);
            }
            result.extend_from_slice(&[0; 16]);
        }
        _ => result.extend_from_slice(UNIT_SCHEMA),
    }
    describe_one(kind, sig, args_fp, result_fp, recovery, &result)
        .unwrap()
        .exported
        .pop()
        .unwrap()
}

fn describe_with(exported: Vec<Exported>) -> Arc<Describe> {
    Arc::new(Describe {
        digest: vec![1; 32],
        target: "x86_64-unknown-linux-gnu".into(),
        n_place: 1024,
        revision: vec![2; 32],
        exported,
        tables: Vec::new(),
        bindings: Vec::new(),
        hooks: Vec::new(),
        host_entries: Vec::new(),
        sizing: None,
    })
}

fn write_ws_frame(stream: &mut TcpStream, masked: bool, opcode: u8, payload: &[u8]) {
    let mut head = vec![0x80 | opcode];
    let flag = if masked { 0x80 } else { 0 };
    if payload.len() < 126 {
        head.push(flag | payload.len() as u8);
    } else {
        head.push(flag | 126);
        head.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    if masked {
        head.extend_from_slice(&[0, 0, 0, 0]);
    }
    stream.write_all(&head).unwrap();
    stream.write_all(payload).unwrap();
}

fn read_ws_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut h = [0u8; 2];
    stream.read_exact(&mut h).unwrap();
    let opcode = h[0] & 0x0f;
    let masked = h[1] & 0x80 != 0;
    let len = match h[1] & 0x7f {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).unwrap();
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).unwrap();
            u64::from_be_bytes(ext) as usize
        }
        n => n as usize,
    };
    let mask = if masked {
        let mut m = [0u8; 4];
        stream.read_exact(&mut m).unwrap();
        Some(m)
    } else {
        None
    };
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).unwrap();
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    (opcode, payload)
}

fn welcome_frame() -> Frame {
    Frame::Welcome(
        Caller {
            issuer: 1,
            subject: b"local".to_vec(),
        },
        1,
        CallCredit {
            calls: 8,
            byte_count: 65536,
            share_calls: 4,
            share_bytes: 32768,
        },
        65536,
        65536,
        vec![1; 32],
        "x86_64-unknown-linux-gnu".into(),
        1024,
        0,
        0,
        StoreId { hi: 1, lo: 2 },
        0,
    )
}

fn room_admission(peer: u32, incarnation: (u64, u64)) -> Frame {
    Frame::Live(vec![Part {
        sub: 2,
        kind: PartKind::Complete(Some(peer)),
        incarnation,
        revision: 1,
        snapshot: true,
        joined: vec![(
            peer,
            Caller {
                issuer: 1,
                subject: b"local".to_vec(),
            },
        )],
        states: vec![],
        msgs: vec![],
        left: vec![],
        gap: 0,
        lost: 0,
    }])
}

#[test]
fn describe_projection_has_one_source() {
    use serde_json::{Value, json};

    let describe = |result: &[u8], fp| {
        describe_one(
            EntryKind::Query,
            "pkg/main/board(())->()",
            0x679b0e2adaf39430,
            fp,
            None,
            result,
        )
    };
    let output = tempfile::tempdir().unwrap();
    let bindings = output.path().join("bindings");
    assert_eq!(
        describe(UNIT_SCHEMA, 0x679b0e2adaf39430)
            .err()
            .unwrap()
            .to_string(),
        "Malformed: truncated"
    );

    // Describe v12: unit value followed by a Table[u64, Text] and then a Cell.
    let mut result = Vec::new();
    blob(&mut result, UNIT_SCHEMA);
    result.extend_from_slice(&2u32.to_le_bytes());
    blob(&mut result, b"rows");
    result.extend_from_slice(&0u32.to_le_bytes());
    for schema in [
        &[4, 0, 0, 0, 0, 6],
        &[3, 0, 0, 0, 0, 6],
        &[3, 0, 0, 0, 0, 13],
    ] {
        blob(&mut result, schema);
    }
    blob(&mut result, b"count");
    result.extend_from_slice(&1u32.to_le_bytes());
    blob(&mut result, &[]);
    blob(&mut result, UNIT_SCHEMA);
    blob(&mut result, &[3, 0, 0, 0, 0, 5]);

    let current = Releases::for_member("app");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());
    let schema = |op, key| json!({"root": [op], "definitions": [], "key": key});
    for (row_op, fp) in [(5, 0xae8bd5fe0607a0d1u64), (1, 0x1d4cfb64db4ae739)] {
        *result.last_mut().unwrap() = row_op;
        let description = describe(&result, fp).unwrap();
        hirsel_sdk::write_with_frame(&description, hirsel_bundled::FRAME_SCHEMA, &bindings)
            .unwrap();
        let cli = std::fs::read(bindings.join("manifest.json")).unwrap();
        let manifest: Value = serde_json::from_slice(&cli).unwrap();
        let entry = &manifest["entries"][0];
        assert_eq!(entry["result_fp"], fp.to_string());
        assert_eq!(entry["result"], schema(0, false));
        assert_eq!(
            entry["slots"],
            json!([
                {"name": "rows", "kind": "table", "key": schema(6, true), "key_json": schema(6, false), "value": schema(13, false)},
                {"name": "count", "kind": "cell", "key": schema(0, true), "key_json": schema(0, false), "value": schema(row_op, false)}
            ])
        );
        current
            .lock()
            .unwrap()
            .publish(Some(Release::Place(Arc::new(description))));
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client
            .write_all(b"GET /hirsel/manifest.json HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let (relay, _) = listener.accept().unwrap();
        session::serve(relay, addr, Arc::clone(&current), None, Arc::clone(&codec)).unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        assert_eq!(body.as_bytes(), cli);
    }

    let manifest_entry = |kind: EntryKind, result: &[u8], fp| {
        let description = describe_one(
            kind,
            "pkg/main/control(())->()",
            0x679b0e2adaf39430,
            fp,
            None,
            result,
        )
        .unwrap();
        let files = hirsel_sdk::generate(&description).unwrap();
        let manifest: Value = serde_json::from_str(&files["manifest.json"]).unwrap();
        manifest["entries"][0].clone()
    };
    let compute = manifest_entry(EntryKind::Compute, &[3, 0, 0, 0, 0, 6], 1);
    assert_eq!(compute["result"], schema(6, false));
    assert_eq!(compute["slots"], json!([]));

    let mut room = Vec::new();
    for bytes in [
        UNIT_SCHEMA,
        &[0; 4],
        &[3, 0, 0, 0, 0, 3],
        &[3, 0, 0, 0, 0, 13],
    ] {
        blob(&mut room, bytes);
    }
    for bound in [2u32, 3, 8, 32] {
        room.extend_from_slice(&bound.to_le_bytes());
    }
    let room = manifest_entry(EntryKind::Room, &room, 2);
    assert_eq!(room["result"], schema(0, false));
    assert_eq!(
        room["room"],
        json!({
            "state": schema(3, false), "message": schema(13, false),
            "peers": 2, "spokes": 3, "state_max": 8, "message_max": 32,
        })
    );

    let mut event = Vec::new();
    blob(&mut event, b"hirsel.event.v1");
    blob(&mut event, UNIT_SCHEMA);
    event.extend_from_slice(&0u32.to_le_bytes());
    blob(&mut event, &[3, 0, 0, 0, 0, 3]);
    let event = manifest_entry(EntryKind::Event, &event, 0xcb169ffb36dbd486);
    assert_eq!(event["result"], schema(0, false));
    assert_eq!(event["event"]["payload"], schema(3, false));
}

#[test]
fn rejoin_rebinds_room_transact_compute_preserves_set_and_ends_incompatible_subs() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (relay, _) = listener.accept().unwrap();
    let backend = TcpListener::bind("127.0.0.1:0").unwrap();
    let backend_addr = backend.local_addr().unwrap();

    let v1 = describe_with(vec![
        exported(EntryKind::Query, "pkg/main/q(v1)", 10, 20, None),
        exported(EntryKind::Room, "pkg/main/lobby(v1)", 30, 40, None),
        exported(
            EntryKind::Transact,
            "pkg/main/write(v1)",
            50,
            60,
            Some(hirsel_sdk::Recovery::Recovered),
        ),
        exported(EntryKind::Compute, "pkg/main/calc(v1)", 70, 80, None),
    ]);
    let v2 = describe_with(vec![
        // Query result_fp changed (20 -> 21): incompatible, must not forge result_fp.
        exported(EntryKind::Query, "pkg/main/q(v2)", 10, 21, None),
        // Room, Transact, Compute changed identity suffix but kept exact fps + recovery.
        exported(EntryKind::Room, "pkg/main/lobby(v2)", 30, 40, None),
        exported(
            EntryKind::Transact,
            "pkg/main/write(v2)",
            50,
            60,
            Some(hirsel_sdk::Recovery::Recovered),
        ),
        exported(EntryKind::Compute, "pkg/main/calc(v2)", 70, 80, None),
    ]);
    assert!(session::schema_changed(&v1, &v2));

    let current = Releases::for_member("app");
    current
        .lock()
        .unwrap()
        .publish(Some(Release::Place(Arc::clone(&v1))));
    let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());
    let serving = thread::spawn({
        let current = Arc::clone(&current);
        move || session::serve(relay, backend_addr, current, None, codec).map_err(|e| e.to_string())
    });

    let (request, switching) = upgrade_heads();
    client.write_all(request.as_bytes()).unwrap();
    let (mut place1, _) = backend.accept().unwrap();
    for s in [&client, &place1] {
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    place1.read_exact(&mut vec![0; request.len()]).unwrap();
    place1.write_all(switching.as_bytes()).unwrap();
    client.read_exact(&mut vec![0; switching.len()]).unwrap();

    // Client sends Hello with 4 wants, receives Welcome + 4 Ready, subscribes to q (sub 1, slot 0)
    // and lobby (sub 2, slot 1), and sets room presence state on sub 2.
    let hello = Frame::Hello(
        vec![
            Want {
                identity: entry_id("pkg/main/q(v1)"),
                args_fp: 10,
                result_fp: 20,
                recovery: None,
            },
            Want {
                identity: entry_id("pkg/main/lobby(v1)"),
                args_fp: 30,
                result_fp: 40,
                recovery: None,
            },
            Want {
                identity: entry_id("pkg/main/write(v1)"),
                args_fp: 50,
                result_fp: 60,
                recovery: Some(Recovery::Recovered),
            },
            Want {
                identity: entry_id("pkg/main/calc(v1)"),
                args_fp: 70,
                result_fp: 80,
                recovery: None,
            },
        ],
        WindowWant {
            calls: 4,
            byte_count: 1024,
            head_bytes: 256,
        },
        None,
    );
    write_ws_frame(&mut client, true, 2, &encode(&hello).unwrap());
    let (_, raw_hello) = read_ws_frame(&mut place1);
    assert!(matches!(
        decode::<Frame>(&raw_hello).unwrap(),
        Frame::Hello(..)
    ));

    write_ws_frame(&mut place1, false, 2, &encode(&welcome_frame()).unwrap());
    for slot in 0..4u32 {
        write_ws_frame(
            &mut place1,
            false,
            2,
            &encode(&Frame::Placed(Entry::Ready(slot))).unwrap(),
        );
    }
    for _ in 0..5 {
        let _ = read_ws_frame(&mut client);
    }

    // Subscribe to Query (sub 1, slot 0) and Room (sub 2, slot 1), plus Set presence on sub 2.
    let sub_q = Frame::Subscribe(1, 0, vec![], None, None, None);
    let sub_room = Frame::Subscribe(2, 1, vec![], None, None, None);
    let set_room = Frame::Set(2, Some(vec![7, 9]));
    for f in [&sub_q, &sub_room, &set_room] {
        write_ws_frame(&mut client, true, 2, &encode(f).unwrap());
        let _ = read_ws_frame(&mut place1);
    }

    let live = room_admission(3, (1, 0));
    write_ws_frame(&mut place1, false, 2, &encode(&live).unwrap());
    let (_, raw_live) = read_ws_frame(&mut client);
    assert_eq!(decode::<Frame>(&raw_live).unwrap(), live);

    // Simulate incompatible resident switch: Place closes with 1012 and v2 publishes.
    current.lock().unwrap().switching(true);
    write_ws_frame(&mut place1, false, 8, &1012u16.to_be_bytes());
    let _ = read_ws_frame(&mut place1);
    drop(place1);
    current
        .lock()
        .unwrap()
        .publish(Some(Release::Place(Arc::clone(&v2))));

    // Second backend accepts rejoin.
    let (mut place2, _) = backend.accept().unwrap();
    place2
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    place2.read_exact(&mut vec![0; request.len()]).unwrap();
    place2.write_all(switching.as_bytes()).unwrap();

    // Verify replayed Hello: slot 0 kept old identity & result_fp=20 (NOT forged to 21!),
    // while Room (slot 1), Transact (slot 2), Compute (slot 3) rebound to v2 identities.
    let (_, raw_rejoin_hello) = read_ws_frame(&mut place2);
    let Frame::Hello(wants, _, _) = decode::<Frame>(&raw_rejoin_hello).unwrap() else {
        panic!("expected Hello on rejoin");
    };
    assert_eq!(wants[0].identity, entry_id("pkg/main/q(v1)"));
    assert_eq!(wants[0].result_fp, 20);
    assert_eq!(wants[1].identity, entry_id("pkg/main/lobby(v2)"));
    assert_eq!(wants[2].identity, entry_id("pkg/main/write(v2)"));
    assert_eq!(wants[3].identity, entry_id("pkg/main/calc(v2)"));

    // Place2 answers Welcome, Gone for slot 0, Ready for slots 1..3.
    write_ws_frame(&mut place2, false, 2, &encode(&welcome_frame()).unwrap());
    write_ws_frame(
        &mut place2,
        false,
        2,
        &encode(&Frame::Placed(Entry::Gone)).unwrap(),
    );
    for slot in 1..4u32 {
        write_ws_frame(
            &mut place2,
            false,
            2,
            &encode(&Frame::Placed(Entry::Ready(slot))).unwrap(),
        );
    }

    // Client receives Ended(1, Failed(Gone)) for the incompatible Query sub.
    let (_, raw_ended) = read_ws_frame(&mut client);
    assert!(matches!(
        decode::<Frame>(&raw_ended).unwrap(),
        Frame::Ended(1, Outcome::Failed(Fault::Gone))
    ));

    // Place2 receives only Subscribe for Room (sub 2, slot 1) — not sub 1, and not Set yet.
    let (_, raw_sub) = read_ws_frame(&mut place2);
    assert!(matches!(
        decode::<Frame>(&raw_sub).unwrap(),
        Frame::Subscribe(2, 1, _, None, _, _)
    ));
    place2
        .set_read_timeout(Some(Duration::from_millis(80)))
        .unwrap();
    let mut peek = [0u8; 1];
    assert!(
        place2.read(&mut peek).is_err(),
        "Set must wait for Live(Complete(Some(_))) before replay"
    );
    place2
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();

    // A rejoin takes the new Place's assigned peer and roster incarnation.
    // Presence is replayed to that admission without making the browser reconnect.
    let live = room_admission(5, (2, 0));
    write_ws_frame(&mut place2, false, 2, &encode(&live).unwrap());
    let (_, raw_live) = read_ws_frame(&mut client);
    assert_eq!(decode::<Frame>(&raw_live).unwrap(), live);
    let (_, raw_set) = read_ws_frame(&mut place2);
    assert!(matches!(
        decode::<Frame>(&raw_set).unwrap(),
        Frame::Set(2, Some(ref bytes)) if bytes == &[7, 9]
    ));

    // Close client cleanly.
    write_ws_frame(&mut client, true, 8, &1000u16.to_be_bytes());
    serving.join().unwrap().unwrap();
}

#[test]
fn sse_survives_a_swap_the_place_keeps_and_ends_with_retry_50_once_a_generation_is_ready() {
    let backend = TcpListener::bind("127.0.0.1:0").unwrap();
    let backend_addr = backend.local_addr().unwrap();
    let public = TcpListener::bind("127.0.0.1:0").unwrap();
    let public_addr = public.local_addr().unwrap();

    let v1 = describe_with(vec![exported(
        EntryKind::Query,
        "pkg/main/q(v1)",
        1,
        2,
        None,
    )]);
    let v2 = describe_with(vec![exported(
        EntryKind::Query,
        "pkg/main/q(v1)",
        1,
        2,
        None,
    )]);
    let current: Current = Releases::for_member("app");
    current
        .lock()
        .unwrap()
        .publish(Some(Release::Place(Arc::clone(&v1))));

    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let backend_task = thread::spawn(move || {
        let (mut stream, _) = backend.accept().unwrap();
        let mut req = [0u8; 1024];
        let _ = stream.read(&mut req);
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n\
                  d\r\ndata: first\n\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();
        ready_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        stream
            .write_all(b"f\r\ndata: second\r\n\r\r\n1\r\n\n\r\n")
            .unwrap();
        stream.flush().unwrap();
        // Wait until the test triggers restart, then exit.
        let _ = release_rx.recv();
        // One complete CR-delimited event, followed by a cut HTTP chunk.
        stream
            .write_all(b"d\r\ndata: third\r\r\r\n20\r\nid: discarded\ndata: cut")
            .unwrap();
    });

    let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());
    let server = thread::spawn({
        let current = Arc::clone(&current);
        move || {
            let (stream, _) = public.accept().unwrap();
            session::serve(stream, backend_addr, current, None, codec).unwrap();
        }
    });

    let mut client = TcpStream::connect(public_addr).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client
        .write_all(b"GET /stream HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: text/event-stream\r\n\r\n")
        .unwrap();
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    // Read response head + first de-chunked event.
    let mut received = Vec::new();
    let mut buf = [0u8; 1024];
    while !received.windows(13).any(|w| w == b"data: first\n\n") {
        let n = client.read(&mut buf).unwrap();
        assert!(n > 0);
        received.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&received);
    assert!(
        !head.to_ascii_lowercase().contains("transfer-encoding"),
        "{head}"
    );

    // A swap that leaves the Place's stream open keeps the client's stream.
    current
        .lock()
        .unwrap()
        .publish(Some(Release::Place(Arc::clone(&v2))));
    release_tx.send(()).unwrap();
    let second = b"data: second\r\n\r\n";
    while !received.ends_with(second) {
        let n = client.read(&mut buf).unwrap();
        assert!(n > 0, "a swap closed an SSE stream the Place kept");
        received.extend_from_slice(&buf[..n]);
    }

    // The Place ends the stream while no generation serves: the client is held.
    current.lock().unwrap().publish(None);
    let _ = release_tx.send(());
    let mut third = [0; b"data: third\r\r".len()];
    client.read_exact(&mut third).unwrap();
    assert_eq!(&third, b"data: third\r\r");
    client
        .set_read_timeout(Some(Duration::from_millis(150)))
        .unwrap();
    assert!(
        client.read(&mut buf).is_err(),
        "SSE must stay open while new generation is not Ready"
    );

    // A ready generation releases it with `retry: 50`, then the proxy closes.
    current
        .lock()
        .unwrap()
        .publish(Some(Release::Place(Arc::clone(&v2))));
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut tail = Vec::new();
    client.read_to_end(&mut tail).unwrap();
    assert_eq!(String::from_utf8(tail).unwrap(), "retry: 50\n\n");

    backend_task.join().unwrap();
    server.join().unwrap();
}

#[test]
fn sse_ends_on_an_event_boundary_for_fixed_and_close_delimited_bodies() {
    for fixed in [false, true] {
        let backend = TcpListener::bind("127.0.0.1:0").unwrap();
        let backend_addr = backend.local_addr().unwrap();
        let public = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(public.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (relay, _) = public.accept().unwrap();
        let current = Releases::for_member("app");
        current
            .lock()
            .unwrap()
            .publish(Some(Release::Place(describe_with(vec![]))));
        let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());
        let server = thread::spawn(move || {
            session::serve(relay, backend_addr, current, None, codec).unwrap();
        });
        client
            .write_all(b"GET /stream HTTP/1.1\r\nHost: localhost\r\nAccept: text/event-stream\r\nAccept-Encoding: gzip\r\n\r\n")
            .unwrap();

        let (mut place, _) = backend.accept().unwrap();
        place
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            place.read_exact(&mut byte).unwrap();
            request.extend(byte);
        }
        let request = String::from_utf8(request).unwrap();
        assert!(request.contains("\r\nAccept-Encoding: identity\r\n"));
        assert!(!request.contains("gzip"));

        let complete = b"\xef\xbb\xbf\ndata: kept\n\n";
        let partial = b"id: discard\ndata: cut\n";
        place
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n")
            .unwrap();
        if fixed {
            write!(
                place,
                "Content-Length: {}\r\n",
                complete.len() + partial.len()
            )
            .unwrap();
        }
        place.write_all(b"\r\n").unwrap();
        place.write_all(complete).unwrap();
        place.write_all(partial).unwrap();
        if !fixed {
            place.shutdown(std::net::Shutdown::Write).unwrap();
        }

        let mut reply = Vec::new();
        client.read_to_end(&mut reply).unwrap();
        let head_end = hirsel_client::live::upgrade_head_end(&reply).unwrap();
        let head = String::from_utf8_lossy(&reply[..head_end]);
        assert!(!head.contains("Content-Length"));
        assert_eq!(
            &reply[head_end..],
            [complete.as_slice(), b"retry: 50\n\n"].concat()
        );
        server.join().unwrap();
    }
}

#[test]
fn call_ring_captures_wire_call_and_batch_outcome() {
    use super::calls::CallRing;
    use hirsel_client::protocol::{CallItem, Done, Server, StreamId};
    use std::sync::Mutex;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (relay, _) = listener.accept().unwrap();
    let backend = TcpListener::bind("127.0.0.1:0").unwrap();
    let backend_addr = backend.local_addr().unwrap();

    let v1 = describe_with(vec![exported(
        EntryKind::Transact,
        "pkg/main/put_row(v1)",
        50,
        60,
        Some(hirsel_sdk::Recovery::Unrecovered),
    )]);
    let ring = Arc::new(Mutex::new(CallRing::in_memory()));
    let current = Releases::for_member("app");
    {
        let mut rel = current.lock().unwrap();
        rel.set_calls(Arc::clone(&ring));
        rel.publish(Some(Release::Place(Arc::clone(&v1))));
    }
    let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());
    let serving = thread::spawn({
        let current = Arc::clone(&current);
        move || session::serve(relay, backend_addr, current, None, codec).map_err(|e| e.to_string())
    });

    let (request, switching) = upgrade_heads();
    client.write_all(request.as_bytes()).unwrap();
    let (mut place, _) = backend.accept().unwrap();
    for s in [&client, &place] {
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    place.read_exact(&mut vec![0; request.len()]).unwrap();
    place.write_all(switching.as_bytes()).unwrap();
    client.read_exact(&mut vec![0; switching.len()]).unwrap();

    let hello = Frame::Hello(
        vec![Want {
            identity: entry_id("pkg/main/put_row(v1)"),
            args_fp: 50,
            result_fp: 60,
            recovery: Some(Recovery::Unrecovered),
        }],
        WindowWant {
            calls: 4,
            byte_count: 1024,
            head_bytes: 256,
        },
        None,
    );
    write_ws_frame(&mut client, true, 2, &encode(&hello).unwrap());
    let _ = read_ws_frame(&mut place);
    write_ws_frame(&mut place, false, 2, &encode(&welcome_frame()).unwrap());
    write_ws_frame(
        &mut place,
        false,
        2,
        &encode(&Frame::Placed(Entry::Ready(0))).unwrap(),
    );
    for _ in 0..2 {
        let _ = read_ws_frame(&mut client);
    }

    let call_frame = Frame::Call(
        vec![CallItem {
            stream: StreamId { t: 1, n: 2 },
            p: 0,
            slot: 0,
            deadline_ms: 1000,
            arg: vec![0xaa, 0xbb],
            trace: None,
        }],
        vec![],
    );
    write_ws_frame(&mut client, true, 2, &encode(&call_frame).unwrap());
    let _ = read_ws_frame(&mut place);

    let batch = Frame::Batch(
        5,
        Server::Holder,
        0,
        vec![],
        vec![Done {
            stream: StreamId { t: 1, n: 2 },
            p: 0,
            outcome: Outcome::Returned(vec![0x01, 0x02]),
        }],
        vec![],
    );
    write_ws_frame(&mut place, false, 2, &encode(&batch).unwrap());
    let _ = read_ws_frame(&mut client);

    write_ws_frame(&mut client, true, 8, &1000u16.to_be_bytes());
    serving.join().unwrap().unwrap();

    let recorded = ring.lock().unwrap().list();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let rec = &recorded[0];
    assert_eq!(rec.seq, 1);
    assert_eq!(rec.entry_path, "pkg/main/put_row");
    assert_eq!(rec.entry_kind, "Transact");
    assert_eq!(rec.args_hex, "aabb");
    assert_eq!(rec.pre_call_version, Some(4));
    assert_eq!(rec.post_call_version, Some(5));
    assert_eq!(rec.caller_issuer, 1);
    assert_eq!(rec.outcome_tag, "Returned");
    assert_eq!(rec.outcome_hex.as_deref(), Some("0102"));
}
