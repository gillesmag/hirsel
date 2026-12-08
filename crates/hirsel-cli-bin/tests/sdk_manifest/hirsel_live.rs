use super::{packed_consumer_workspace, run};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

#[test]
fn sdk_hirsel_compiles_and_round_trips_a_real_place() {
    let package_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = package_dir.join("../..").canonicalize().unwrap();
    let hirsel = package_dir
        .join(env!("CARGO_BIN_EXE_hirsel"))
        .canonicalize()
        .unwrap();
    let runtime = root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap());
    let work = tempfile::tempdir().unwrap();
    let store = work.path().join("store");
    let libraries = work.path().join("libraries");
    let place_dir = packed_consumer_workspace(&root, &libraries);

    let place_src = r#"
pub type Item: codec + key + shareable + send {
    title: String,
    done: bool,
}

pub type UpdateEvent: codec + key + shareable + send {
    id: u32,
    note: String,
}

type ServerOnlySecret: shareable + send {
    clock: Clock,
    salt: u64,
}

pub type Handles: shareable + send {
    ranked: store.Table[(u32, std.codec.Desc[String]), Item],
    counter: store.Cell[u64],
    notes: store.Table[u32, Option[String]],
}

pub fn schema(mut declaration: store.Declare) -> Result[Handles, store.Error] {
    let ranked_decl = store.declare_table(mut declaration, "ranked", (std.codec.key_of() : std.codec.Key[(u32, std.codec.Desc[String])]), (std.codec.of() : std.codec.Codec[Item]))?
    let ranked = store.finish(mut declaration, take ranked_decl)?
    let counter = store.declare_cell(mut declaration, "counter", (std.codec.of() : std.codec.Codec[u64]))?
    let notes_decl = store.declare_table(mut declaration, "notes", std.codec.key_u32(), (std.codec.of() : std.codec.Codec[Option[String]]))?
    let notes = store.finish(mut declaration, take notes_decl)?
    Ok(Handles(ranked: take ranked, counter: take counter, notes: take notes))
}

fn ranked_table(h: Handles) -> store.Table[(u32, std.codec.Desc[String]), Item] { clone(h.ranked) }
fn counter_cell(h: Handles) -> store.Cell[u64] { clone(h.counter) }
fn notes_table(h: Handles) -> store.Table[u32, Option[String]] { clone(h.notes) }

fn board_slots() -> Result[runner.Slots[Handles], runner.RegisterError] {
    let mut s: runner.Slots[Handles] = runner.slots()
    runner.slot(mut s, "ranked", code.describe(ranked_table))?
    runner.slot_cell(mut s, "counter", code.describe(counter_cell))?
    runner.slot(mut s, "notes", code.describe(notes_table))?
    Ok(take s)
}

fn board(_tx: store.Tx, h: Handles, take _arg: ()) -> Result[runner.Answer[()], Capacity] {
    let mut c = runner.covers()
    result.unwrap(runner.cover(mut c, "ranked", h.ranked, Unbounded, Unbounded))
    result.unwrap(runner.cover_cell(mut c, "counter", h.counter))
    result.unwrap(runner.cover(mut c, "notes", h.notes, Unbounded, Unbounded))
    Ok(runner.Answer(value: (), covers: take c))
}

fn add_item(mut tx: store.Tx, h: Handles, _c: runner.Caller, take item: Item) -> Result[u32, String] {
    if item.title == "bad" {
        return Error(string.from("rejected"))
    }
    let prev: u64 = match result.unwrap(store.cell_fetch(tx, h.counter)) {
        Some(n) => n,
        None => 0u64,
    }
    let next = prev + 1u64
    result.unwrap(store.cell_set(mut tx, h.counter, next))
    let title: String = clone(item.title)
    let key = (1u32, std.codec.Desc(value: take title))
    result.unwrap(store.put(mut tx, h.ranked, key, item))
    let id: u32 = int.narrow(next)
    if id == 1u32 {
        result.unwrap(store.put(mut tx, h.notes, id, (None : Option[String])))
    } else {
        result.unwrap(store.put(mut tx, h.notes, id, Some(string.from("saved"))))
    }
    Ok(id)
}

fn updates(_tx: store.Tx, _h: Handles, _c: runner.Caller, take _topic: ()) -> Result[runner.Access[()], Capacity] {
    Ok(Allow(runner.Answer(value: (), covers: runner.covers())))
}

fn secret_salt(s: ServerOnlySecret) -> u64 { s.salt + 41u64 }

fn secret_ping(g: ServerOnlySecret, _c: runner.Caller, take x: u64) -> Result[u64, Capacity] waits {
    host.sleep_until(g.clock, 1u64)
    Ok(x + secret_salt(g))
}

fn overlap(take _arg: ()) -> Result[u64, Capacity] { Ok(17u64) }

pub fn place(mut r: runner.Registry[ServerOnlySecret, Handles]) -> Result[(), runner.RegisterError] {
    runner.compute(mut r, code.describe(overlap), 65536u64, runner.DEFAULT_STEPS)?
    runner.compute(mut r, code.describe(main.overlap.leaf), 65536u64, runner.DEFAULT_STEPS)?
    let slots = board_slots()?
    runner.query(mut r, code.describe(board), take slots, 65536u64, runner.DEFAULT_STEPS)?
    runner.transact_recovered(mut r, code.describe(add_item), 65536u64, runner.DEFAULT_STEPS)?
    runner.event(mut r, runner.feed(code.describe(updates), (std.codec.of() : std.codec.Codec[UpdateEvent])), runner.slots(), 65536u64, runner.DEFAULT_STEPS)?
    runner.granted(mut r, code.describe(secret_ping), 65536u64, runner.DEFAULT_STEPS)
}

fn serve_live(clock: Clock, random: Random, tasks: Tasks, net: Net, out: Stdout, inp: Stdin,
    tel: Telemetry) -> Result[(), Exit] waits {
    let mut session = runner.wire_defaults(65536u64, std.http_origin.native_origin())
    session.n_pool = 4194304u64
    session.n_granted = 131072u64
    let cfg: runner.PlaceConfig[ServerOnlySecret, Handles, (), ()] = runner.PlaceConfig(
        startup: None,
        backing: runner.memory_backing(),
        sizes: store.default_settings(),
        selection: Current(0u64),
        place: code.describe(place),
        n_place: 16777216u64,
        schema: code.describe(schema),
        session: session,
        max_sessions: 4u64,
        proxies: list.new(),
        publisher_bytes: Some(1048576u64),
        listen: Network(std.net.localhost(0u16)),
        net: net,
        tasks: tasks,
        clock: clock,
        random: random,
        telemetry: tel,
        stop: runner.Stop(lag_ms: 0u64, grace_ms: 1000u64),
        wire: None,
        grants: None,
        triggers: None,
        idle: None,
        http: None,
        members: None,
    )
    let wired = result.unwrap(runner.fixture.start(take cfg, 5000u64))
    let Some(bound_addr) = runner.fixture.status(wired).addr else {
        fail("fixture started without listening address")
    }
    let mut line = string.from("")
    string.push_u64(mut line, int.widen(bound_addr.port))
    string.push(mut line, "\n")
    result.unwrap(stdout.write_bytes(out, string.as_bytes(line)))
    let mut buf: Bytes = list.with_capacity(16u64)
    let _ = stdin.read(inp, mut buf, Never)
    let _ = runner.fixture.end(take wired, 5000u64)
    Ok(())
}

pub fn main(args: Args, clock: Clock, random: Random, tasks: Tasks, net: Net, out: Stdout,
    inp: Stdin, tel: Telemetry) -> Result[(), Exit] waits {
    let serve = scoped fn() -> Result[(), Exit] waits {
        serve_live(clock, random, tasks, net, out, inp, tel)
    }
    runner.launch_server(args, clock, code.describe(place), code.describe(schema), serve)
}
"#;
    let place_manifest = r#"pkg_v1.Package(
    name: "local/server_place",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("place.hirsel", "main"), ("overlap.hirsel", "main.overlap")],
    program: Some(Program(
        module: Some("main"),
        function: Some("main"),
        grants: Some([
            Stdout,
            Stdin,
            Clock,
            Random,
            Tasks,
            Telemetry,
            Net(Listen(cidr: "127.0.0.0/8", first_port: 0, last_port: 65535)),
        ]),
    )),
    dependencies: [
        ("std", Toolchain(package: "std", major: 1, authority: [])),
        ("store", Path(package: "store", major: 1, path: "../store", authority: [Dir, Clock, Random, Telemetry, Tasks])),
        ("runner", Path(package: "runner", major: 1, path: "../runner", authority: [Dir, Net, Clock, Random, Stderr, Process, Tasks, Args, Secret, Cred, Telemetry])),
    ],
)
"#;
    std::fs::write(place_dir.join("place.hirsel"), place_src).unwrap();
    std::fs::write(
        place_dir.join("overlap.hirsel"),
        "pub fn leaf(take _arg: ()) -> Result[u64, Capacity] { Ok(41u64) }\n",
    )
    .unwrap();
    std::fs::write(place_dir.join("hirsel.hcfg"), place_manifest).unwrap();
    run(Command::new(&hirsel).arg("lock").arg(&place_dir));

    // Build the real server Place executable once; use it for both `hirsel sdk hirsel` and live round-trip!
    let server_exe = work.path().join("server_place_exe");
    run(Command::new(&hirsel)
        .current_dir(&root)
        .args([
            "build",
            "--locked",
            "--source-core",
            "--source-std",
            "--backend",
            "cranelift",
            "--set",
            "build.root_limit=536870912",
        ])
        .arg(&place_dir)
        .arg("--libraries")
        .arg(&libraries)
        .arg("--runtime")
        .arg(&runtime)
        .arg("--store")
        .arg(&store)
        .arg("-o")
        .arg(&server_exe));

    // Generate native Hirsel bindings into an isolated remote workspace (no server_place, no store!).
    let remote_ws = work.path().join("remote_ws");
    let place_sdk = remote_ws.join("place_sdk");
    run(Command::new(&hirsel)
        .current_dir(&root)
        .args(["sdk", "hirsel"])
        .arg(&server_exe)
        .arg("-o")
        .arg(&place_sdk));

    let gen_manifest = std::fs::read_to_string(place_sdk.join("hirsel.hcfg")).unwrap();
    let gen_place = std::fs::read_to_string(place_sdk.join("place.hirsel")).unwrap();
    let gen_live = std::fs::read_to_string(place_sdk.join("live.hirsel")).unwrap();
    // The published package is the printer's fixed point: a check pass with the
    // same CLI lists nothing.
    run(Command::new(&hirsel).current_dir(&place_sdk).args([
        "fmt",
        "--check",
        "hirsel.hcfg",
        "place.hirsel",
        "live.hirsel",
    ]));
    assert!(gen_manifest.contains("name: \"local/place_sdk\""));
    assert!(gen_manifest.contains("(\"place.hirsel\", \"place\")"));
    assert!(gen_manifest.contains("(\"live.hirsel\", \"live\")"));
    assert!(!gen_manifest.contains("store"));
    assert!(!gen_manifest.contains("server_place"));
    for (file, body) in [("place.hirsel", &gen_place), ("live.hirsel", &gen_live)] {
        for forbidden in [
            "type ServerOnlySecret",
            "type Handles",
            "secret_salt",
            "runner.Slots",
            "runner.table_slot",
            "store.",
        ] {
            assert!(
                !body.contains(forbidden),
                "leaked {forbidden} into generated Hirsel SDK {file}"
            );
        }
    }

    // Separate remote UI consumer workspace compiled against the installed toolchain:
    // ONLY std, runner, and generated place_sdk (no server_place, no store, no Dir/Process).
    let install_seed = root
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap();
    let install_prefix = work.path().join("install");
    run(Command::new("/bin/sh")
        .args([
            "-c",
            "mkdir -p \"$2\" && cp -R --reflink=auto \"$1\"/. \"$2\" && chmod -R u+w \"$2\"",
            "install",
        ])
        .arg(&install_seed)
        .arg(&install_prefix));
    let installed_hirsel = install_prefix.join("hirsel");

    let consumer_dir = remote_ws.join("remote_ui");
    std::fs::create_dir_all(&consumer_dir).unwrap();
    std::fs::write(
        remote_ws.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"place_sdk\", \"remote_ui\"])\n",
    )
    .unwrap();
    let consumer_manifest = r#"pkg_v1.Package(
    name: "local/remote_ui",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    program: Some(Program(
        module: Some("main"),
        function: Some("main"),
        grants: Some([
            Clock,
            Random,
            Tasks,
            Net(Connect(cidr: "127.0.0.0/8", first_port: 0, last_port: 65535)),
        ]),
    )),
    dependencies: [
        ("std", Toolchain(package: "std", major: 1, authority: [])),
        ("runner", Toolchain(package: "runner", major: 1, authority: [])),
        ("place_sdk", Path(package: "local/place_sdk", major: 1, path: "../place_sdk", authority: [Net, Clock, Random, Tasks, Secret])),
    ],
)
"#;
    let live_consumer_src = r#"
fn prefixed_key[K](k: K) -> Bytes {
    let mut raw: Bytes = list.new()
    list.put_word_be(mut raw, 7u32)
    let ordered: std.codec.Key[K] = std.codec.key_of()
    std.codec.encode_key(ordered, mut raw, k)
    take raw
}

fn encode_val[V: codec](v: V) -> Bytes {
    let mut raw: Bytes = list.new()
    let codec: std.codec.Codec[V] = std.codec.of()
    result.unwrap(std.codec.encode(codec, mut raw, v))
    take raw
}

fn parse_port(text: String) -> u16 {
    let mut port: u64 = 0u64
    for b in string.as_bytes(text) {
        if b < 48u8 || b > 57u8 {
            fail("invalid port argument")
        }
        port = port * 10u64 + int.widen(b - 48u8)
    }
    int.narrow(port)
}

fn wait_for_board(mut conn: place_sdk.live.Live, handle: place_sdk.live.Entry_main__board__zHandle,
    min_count: u64, wake_rx: Receiver[u64], clock: Clock) waits {
    let until = std.clock.deadline_after_ms(host.mono_ns(clock), 5000u64)
    let budget = runner.live.Budget(byte_count: 1048576u64, work: 4096u64)
    loop {
        if let Some(rows) = place_sdk.live.rows_slot_main__board__ranked__z(conn, handle) {
            if list.len(rows) >= min_count {
                return
            }
        }
        match place_sdk.live.pull(mut conn, budget) {
            Page(take held) => place_sdk.live.release(take held),
            Notice(_) => (),
            NeedBudget(_) => fail("unexpected NeedBudget"),
            Empty => {
                let _ = result.unwrap(channel.receive_until(wake_rx, At(clock, until)))
            },
        }
    }
}

pub fn main(a: Args, clock: Clock, random: Random, tasks: Tasks, net: Net) -> Result[(),
    Exit] waits {
    // 1. Entry keys and entry descriptors exist without linking server_place or store.
    let keys = place_sdk.place.entry_keys()
    if list.len(keys) != 6u64 {
        fail("expected 6 remote entry keys")
    }
    let _ = place_sdk.place.entry_main__board__z_entry()
    let _ = place_sdk.place.entry_main__add_item__z_entry()
    let _ = place_sdk.place.entry_main__updates__z_entry()
    let _ = place_sdk.place.entry_main__secret_ping__z_entry()

    // 2. Pure decoded slot round-trip: composite Desc[String] key, Cell[u64], Option[String] None vs delete.
    let k_alpha = (1u32, std.codec.Desc(value: string.from("alpha")))
    let k_zeta = (1u32, std.codec.Desc(value: string.from("zeta")))
    let mut rows: List[runner.Row] = list.new()
    list.push(mut rows, runner.Row(slot: 0u16, key: prefixed_key(k_alpha),
        value: Some(encode_val(place_sdk.place.Item(title: string.from("alpha"), done: false)))))
    list.push(mut rows, runner.Row(slot: 0u16, key: prefixed_key(k_zeta),
        value: Some(encode_val(place_sdk.place.Item(title: string.from("zeta"), done: true)))))
    list.push(mut rows, runner.Row(slot: 1u16, key: b"\x00\x00\x00\x07",
        value: Some(encode_val(42u64))))
    list.push(mut rows, runner.Row(slot: 2u16, key: prefixed_key(10u32),
        value: Some(encode_val((None : Option[String])))))
    list.push(mut rows, runner.Row(slot: 2u16, key: prefixed_key(11u32),
        value: Some(encode_val(Some(string.from("temp"))))))
    list.push(mut rows, runner.Row(slot: 2u16, key: prefixed_key(11u32), value: None))

    let restored = result.unwrap(place_sdk.place.entry_main__board__z_decode_rows((), rows, None))
    if place_sdk.place.entry_main__board__z_version(restored) != None {
        fail("restored snapshot should have version None")
    }
    let ranked = place_sdk.place.slot_main__board__ranked__z_rows(restored)
    if list.len(ranked) != 2u64 || ranked[0u64].key.1.value != "zeta" || ranked[1u64].key.1.value != "alpha" {
        fail("Desc[String] composite slot ordering failed")
    }
    let Some(zeta_item) = place_sdk.place.get_slot_main__board__ranked__z(restored, (1u32, std.codec.Desc(value: string.from("zeta")))) else {
        fail("get_ranked missed zeta")
    }
    if !zeta_item.done || map.len(place_sdk.place.slot_main__board__ranked__z_map(restored)) != 2u64 {
        fail("ranked_map / get_ranked mismatch")
    }
    let Some(cnt) = place_sdk.place.get_slot_main__board__counter__z(restored, ()) else {
        fail("get_counter missed cell")
    }
    if cnt != 42u64 {
        fail("cell value mismatch")
    }
    let Some(note10) = place_sdk.place.get_slot_main__board__notes__z(restored, 10u32) else {
        fail("present Option::None note was lost")
    }
    if note10 != None {
        fail("expected None value for note 10")
    }
    if let Some(_) = place_sdk.place.get_slot_main__board__notes__z(restored, 11u32) {
        fail("deleted note 11 was not removed")
    }

    // 3. Event payload decode + transact outcome decode.
    let ev_bytes = encode_val(place_sdk.place.UpdateEvent(id: 9u32, note: string.from("hi")))
    let ev = result.unwrap(place_sdk.place.decode_entry_main__updates__z_event(ev_bytes))
    if ev.id != 9u32 || ev.note != "hi" {
        fail("decode_updates_event failed")
    }
    let tx_out = encode_val((Ok(7u32) : Result[u32, String]))
    let decoded_tx = result.unwrap(place_sdk.place.decode_entry_main__add_item__z_outcome(Returned(take tx_out)))
    if let Returned(Ok(7u32)) = decoded_tx {} else {
        fail("decode_add_item_outcome failed")
    }

    // 4. Live-actor end-to-end round-trip against the real Place via `open_live_notifying` (LANG-14 safe!).
    let Some(port_arg) = args.get(a, 0u64) else {
        fail("missing live Place TCP port argument")
    }
    let port_text: String = clone(port_arg)
    let port = parse_port(port_text)
    let (wake_tx, wake_rx): (Sender[u64], Receiver[u64]) = channel.new(1u64)
    let access = place_sdk.live.default_access(
        TcpRoute(net, std.net.localhost(port), b"127.0.0.1", string.from("/hirsel")),
        Anonymous)
    let limits = place_sdk.live.default_limits(Anonymous)
    let mut conn = result.unwrap(place_sdk.live.open_live_notifying(tasks, clock, random,
        take access, limits, wake_tx, 1u64))
    result.unwrap(place_sdk.live.wait_ready(mut conn, wake_rx, clock, 5000u64))
    if let StateReady = place_sdk.live.status(conn) {} else {
        fail("live status did not reach StateReady")
    }

    let parent = result.unwrap(place_sdk.live.entry_main__overlap__z(mut conn, (), wake_rx, clock, 5000u32))
    let child = result.unwrap(place_sdk.live.entry_main__overlap__leaf__z(mut conn, (), wake_rx, clock, 5000u32))
    if let FateReplied(Returned(17u64), _) = parent {} else {
        fail("parent module export did not return 17")
    }
    if let FateReplied(Returned(41u64), _) = child {} else {
        fail("child module export did not return 41")
    }

    // Subscribe to `board` and receive initial Complete snapshot.
    let (sub_ticket, board_h) = result.unwrap(place_sdk.live.subscribe_entry_main__board__z(mut conn, ()))
    let _ = result.unwrap(place_sdk.live.wait_ticket(mut conn, sub_ticket, wake_rx, clock, 5000u64))
    wait_for_board(mut conn, board_h, 0u64, wake_rx, clock)
    if let Ready(Current, _) = place_sdk.live.entry_main__board__z_state(conn, board_h) {} else {
        fail("board_state did not reach Ready(Current, _)")
    }

    // Submit typed transaction #1 (`start_add_item` + `settle_add_item`) and verify live Delta update.
    let (tx1_ticket, tx1_intent) = result.unwrap(place_sdk.live.start_entry_main__add_item__z(mut conn,
        place_sdk.place.Item(title: string.from("alpha"), done: false), Some(5000u32), None))
    let _ = result.unwrap(place_sdk.live.wait_ticket(mut conn, tx1_ticket, wake_rx, clock, 5000u64))
    let tx1_ans = result.unwrap(place_sdk.live.settle_entry_main__add_item__z(mut conn, tx1_intent, wake_rx,
        clock, 5000u64))
    if let FateReplied(Returned(Ok(1u32)), _) = tx1_ans {} else {
        fail("tx1 did not return Ok(1)")
    }
    wait_for_board(mut conn, board_h, 1u64, wake_rx, clock)
    {
        if let Some(c1) = place_sdk.live.get_slot_main__board__counter__z(conn, board_h, ()) {
            if c1 != 1u64 {
                fail("live counter cell mismatch after tx1")
            }
        } else {
            fail("live get_counter missing after tx1")
        }
        let Some(n1) = place_sdk.live.get_slot_main__board__notes__z(conn, board_h, 1u32) else {
            fail("live get_notes missed present Option::None row")
        }
        if n1 != None {
            fail("live note 1 should be None")
        }
    }

    // Submit typed transaction #2 via one-shot `add_item` and verify Desc[String] live ordering.
    let tx2_ans = result.unwrap(place_sdk.live.entry_main__add_item__z(mut conn,
        place_sdk.place.Item(title: string.from("zeta"), done: true), wake_rx, clock, 5000u32))
    if let FateReplied(Returned(Ok(2u32)), _) = tx2_ans {} else {
        fail("tx2 did not return Ok(2)")
    }
    wait_for_board(mut conn, board_h, 2u64, wake_rx, clock)
    {
        let Some(live_ranked) = place_sdk.live.rows_slot_main__board__ranked__z(conn, board_h) else {
            fail("live rows_ranked missing after tx2")
        }
        if list.len(live_ranked) != 2u64 || live_ranked[0u64].key.1.value != "zeta" ||
            live_ranked[1u64].key.1.value != "alpha" {
            fail("live Desc[String] ordering mismatch after Delta")
        }
        let Some(live_map) = place_sdk.live.map_slot_main__board__ranked__z(conn, board_h) else {
            fail("live map_ranked missing")
        }
        if map.len(live_map) != 2u64 {
            fail("live map_ranked len mismatch")
        }
        let Some(live_zeta) = place_sdk.live.get_slot_main__board__ranked__z(conn, board_h, (1u32, std.codec.Desc(
            value: string.from("zeta")))) else {
            fail("live get_ranked missed zeta")
        }
        if !live_zeta.done {
            fail("live get_ranked returned wrong item")
        }
        if list.len(place_sdk.live.pending(conn)) != 0u64 {
            fail("succeeded transactions should retire from pending")
        }
    }

    // Submit failing domain transaction ("bad") -> verify `pending` retains it, then `acknowledge` clears it!
    let (_, bad_intent) = result.unwrap(place_sdk.live.start_entry_main__add_item__z(mut conn,
        place_sdk.place.Item(title: string.from("bad"), done: false), Some(5000u32), None))
    let bad_ans = result.unwrap(place_sdk.live.settle_entry_main__add_item__z(mut conn, bad_intent, wake_rx,
        clock, 5000u64))
    if let FateReplied(Returned(Error(msg)), _) = view bad_ans {
        if msg != "rejected" {
            fail("bad tx returned wrong domain error")
        }
    } else {
        fail("bad tx did not return domain Error")
    }
    {
        let pend = place_sdk.live.pending(conn)
        if list.len(pend) != 1u64 || pend[0u64].intent != bad_intent {
            fail("failed domain transact was not retained in pending")
        }
    }
    let ack_ticket = result.unwrap(place_sdk.live.acknowledge(mut conn, bad_intent))
    let _ = result.unwrap(place_sdk.live.wait_ticket(mut conn, ack_ticket, wake_rx, clock, 5000u64))
    if list.len(place_sdk.live.pending(conn)) != 0u64 {
        fail("acknowledge did not clear retained intent from pending")
    }

    // Clean close.
    let report = place_sdk.live.close(take conn)
    if let StateClosed(SessionClosed) = report.final_state {} else {
        fail("live close did not report clean SessionClosed")
    }
    Ok(())
}
"#;
    std::fs::write(consumer_dir.join("hirsel.hcfg"), consumer_manifest).unwrap();
    std::fs::write(consumer_dir.join("main.hirsel"), live_consumer_src).unwrap();
    let xdg_cache = work.path().join("cache");
    run(Command::new(&installed_hirsel)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .arg("lock")
        .arg(&remote_ws));

    // Verify `hirsel check` passes cleanly on the generated binding package and consumer.
    run(Command::new(&installed_hirsel)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .args(["check", "--locked"])
        .arg(&consumer_dir));

    let consumer_exe = work.path().join("remote_ui_exe");
    run(Command::new(&installed_hirsel)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .args([
            "build",
            "--locked",
            "--backend",
            "cranelift",
            "--set",
            "build.root_limit=134217728",
        ])
        .arg(&consumer_dir)
        .arg("-o")
        .arg(&consumer_exe));

    // Spawn the real Place server, read its bound TCP port, run the isolated live client, then stop cleanly.
    let mut server = Command::new(&server_exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let server_stdin = server.stdin.take().unwrap();
    let mut server_stdout = BufReader::new(server.stdout.take().unwrap());
    let mut port_line = String::new();
    server_stdout.read_line(&mut port_line).unwrap();
    let port: u16 = port_line.trim().parse().expect("server port line");

    let client_output = Command::new(&consumer_exe)
        .arg(port.to_string())
        .output()
        .unwrap();

    // Signal clean server shutdown before asserting client status so server never leaks on failure.
    drop(server_stdin);
    let server_status = server.wait().unwrap();
    assert!(
        client_output.status.success(),
        "remote_ui failed: {}\n{}\n{}",
        client_output.status,
        String::from_utf8_lossy(&client_output.stdout),
        String::from_utf8_lossy(&client_output.stderr),
    );
    assert!(
        server_status.success(),
        "server_place exited {server_status}"
    );
}
