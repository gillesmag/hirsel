/// `child_mode_authority`, launcher half (launch.md "Child modes"): the serving child holds
/// its endpoint on 4 and its Front on 7. A prepare child holds only the private
/// round endpoint and its export directory. Describe and preview answer on standard output.
#[test]
fn child_mode_authority() {
    // Darwin can report inode zero for the first Unix socket it stats. Check each
    // stream's family and peer.
    let serving_sockets = r#"
python3 -c '
import socket, os
from pathlib import Path
if os.environ.get("HIRSEL_HUB_BINDINGS") == "16":
    Path("hub-bindings").write_bytes(os.fdopen(16, "rb").read())
endpoint = socket.socket(fileno=4)
assert endpoint.family == socket.AF_UNIX
endpoint.getpeername()
print("connected Unix endpoint")
front = socket.socket(fileno=7)
assert front.family == socket.AF_UNIX and front.type == socket.SOCK_STREAM
front.getpeername()
front.sendall(b"place ready")
print("connected Front stream")
' >> "$out" 2>&1
"#;
    let prepare_socket = r#"
python3 -c '
import socket, struct
from pathlib import Path
endpoint = socket.socket(fileno=4)
assert endpoint.family == socket.AF_UNIX
endpoint.getpeername()
endpoint.sendall(Path("rows-ready").read_bytes())
length = endpoint.recv(4, socket.MSG_WAITALL)
command = length + endpoint.recv(struct.unpack("<I", length)[0], socket.MSG_WAITALL)
assert command == Path("row-command").read_bytes()
endpoint.sendall(Path("row-answer").read_bytes())
print("connected prepare endpoint")
' >> "$out" 2>&1
"#;
    // Each stand-in writes its inherited descriptors 3-9 with what they are, then its
    // arguments, to fds-<name>. The serving child also reports its socket roles.
    let report = |name: &str| {
        let sockets = match name {
            "serving" => serving_sockets,
            "prepare" => prepare_socket,
            _ => "",
        };
        format!(
            "out=\"$PWD/fds-{name}\"; : > \"$out\"\nfor n in 3 4 5 6 7 8 9; do {}; done\n{sockets}\nif [ \"${{HIRSEL_RETENTION-unset}}\" = 15 ]; then python3 -c 'import os, sys; sys.stdout.buffer.write(os.fdopen(15, \"rb\").read())' > \"$PWD/retention-{name}\"; fi\necho \"args $* worker=${{HIRSEL_LAUNCH_COMPILER-unset}}\" >> \"$out\"",
            crate::host::fixtures::FD_REPORT
        )
    };
    let scripts = [
        format!("{}\n{SLEEP}", report("serving")),
        format!("{}\nprintf described", report("describe")),
        format!("{}\ncat", report("preview")),
        report("prepare"),
        report("install"),
    ];
    let scripts: Vec<&str> = scripts.iter().map(String::as_str).collect();
    let mut rig = rig(&scripts);
    rig.launcher.objects.images.compiler = Some(4);
    let work = rig.work();
    rig.bind();
    rig.launcher
        .listen(UnixListener::bind(work.join("control")).unwrap())
        .unwrap();
    let control = crate::host::fixtures::fd_report(rig.launcher.control_fd().unwrap());
    let held = |name: &str| -> Vec<String> {
        fs::read_to_string(work.join(format!("fds-{name}")))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    };

    let answer_before_end = |events: &[Event], child: Child, answer: Vec<u8>| {
        let end = events
            .iter()
            .position(|event| matches!(event, Event::Ended(id, _) if id == &child))
            .unwrap();
        assert!(
            events[..end].contains(&Event::Answered(child, answer)),
            "{events:?}"
        );
    };
    // A standalone adoption carries a seat even though these modes only inspect
    // the release or its export. The children report every inherited descriptor.
    let seat = Seat {
        endpoint: "http://127.0.0.1:9001".into(),
        region: "us-east-1".into(),
        bucket: "fleet".into(),
        prefix: "place/41/".into(),
    };
    rig.launcher.supervisor.bucket = Some(super::seat::Credentials::Local {
        broker: None,
        root: Seat {
            prefix: String::new(),
            ..seat.clone()
        },
        material: br#"{"AccessKeyId":"INSPECT","SecretAccessKey":"test-worker"}"#
            .to_vec()
            .into(),
    });
    let seated = |image, mode| {
        let Request::Start(mut start) = launch(image, mode) else {
            unreachable!()
        };
        start.seat = Some((seat.clone(), "acme".into()));
        Request::Start(start)
    };
    let describing = role(Role::Describe(attempt(1)));
    rig.launcher.handle(seated(1, Mode::Describe(attempt(1))));
    let events = rig.until(|e| ended(e, &describing));
    answer_before_end(&events, describing, b"described".to_vec());
    let previewing = role(Role::Preview(attempt(2)));
    let old = b"old entries".to_vec();
    rig.launcher
        .handle(seated(2, Mode::Preview(attempt(2), old.clone())));
    let events = rig.until(|e| ended(e, &previewing));
    answer_before_end(&events, previewing, old);
    let preparing = role(Role::Prepare(attempt(3)));
    let ready = HostReply::Rows(vec![1]);
    let command = HostCommand::Rows(vec![2]);
    let completed = HostReply::Rows(vec![3]);
    for (name, value) in [("rows-ready", &ready), ("row-answer", &completed)] {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, value).unwrap();
        fs::write(work.join(name), bytes).unwrap();
    }
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &command).unwrap();
    fs::write(work.join("row-command"), bytes).unwrap();
    let prepare = Mode::Prepare(attempt(3), "export-1".into(), vec![0xf0]);
    rig.launcher.handle(seated(3, prepare));
    rig.until(|events| events.contains(&Event::Placed(preparing.clone(), ready.clone())));
    rig.launcher
        .handle(Request::Command(preparing.clone(), command));
    let events = rig.until(|e| ended(e, &preparing));
    assert!(events.contains(&Event::Placed(preparing.clone(), completed)));
    let lines = held("prepare");
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].starts_with("4 socket:["));
    assert_eq!(lines[1], "connected prepare endpoint");
    // A describe or preview of a group with no Place works in the launch's scratch, not in
    // the group's directory (launch.md "Working directory").
    let scratch = rig.launcher.scratch_of(&group());
    for name in ["describe", "preview"] {
        let report = format!("fds-{name}");
        assert!(
            !work.join(&report).exists(),
            "{name} ran in the group directory"
        );
        let lines: Vec<String> = fs::read_to_string(scratch.join(&report))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert!(
            lines.len() == 1 && lines[0].starts_with("args "),
            "{name}: {lines:?}"
        );
    }
    let export = rig.launcher.scratch_of(&group()).join("export-1");
    let attempt_hex = "03".to_owned() + &"00".repeat(7) + "03" + &"00".repeat(7);
    let image_hex = "03".repeat(32);
    assert!(lines[2].ends_with(&format!(
        "--hirsel-prepare {} {attempt_hex} {image_hex} f0 worker=unset",
        export.display()
    )));

    let install = Mode::Install(1, InstallKind::Genesis, Vec::new());
    let forwarding = |image, mode| {
        let Request::Start(mut launch) = launch(image, mode) else {
            unreachable!()
        };
        launch.args = vec!["app".into()];
        Request::Start(launch)
    };
    rig.launcher.handle(forwarding(4, install));
    rig.until(|events| ended(events, &role(Role::Install(1))));
    assert_eq!(
        held("install"),
        [format!(
            "args --hirsel-n-place=65536 --hirsel-install-child=0 app worker={}",
            hirsel_host_tools::compiler_executable().unwrap().display()
        )]
    );
    use super::session::{HorizonPolicy, SignedHorizonPolicy};
    let horizon = [9, 0]
        .into_iter()
        .enumerate()
        .map(|(i, days)| {
            let revision = i as u64 + 1;
            SignedHorizonPolicy {
                policy: HorizonPolicy {
                    request: revision + 10,
                    fleet: vec![0xa0; 32],
                    scope: b"class/x".to_vec(),
                    revision,
                    days,
                    committed_at_ms: revision + 100,
                },
                signature: vec![days as u8; 64],
            }
        })
        .collect::<Vec<_>>();
    let delivery = |recipe: u8| {
        let mut want = 2u32.to_le_bytes().to_vec();
        for (revision, days) in [(1u64, 9u32), (2, 0)] {
            want.extend((revision + 10).to_le_bytes());
            want.extend(32u32.to_le_bytes());
            want.extend([0xa0; 32]);
            want.extend(7u32.to_le_bytes());
            want.extend(b"class/x");
            want.extend(revision.to_le_bytes());
            want.extend(days.to_le_bytes());
            want.extend((revision + 100).to_le_bytes());
            want.extend(64u32.to_le_bytes());
            want.extend([days as u8; 64]);
        }
        want.extend(1u32.to_le_bytes());
        want.extend(32u32.to_le_bytes());
        want.extend([recipe; 32]);
        want.extend([0; 32]);
        want
    };
    assert!(!work.join("retention-install").exists());
    rig.launcher.handle(forwarding(
        4,
        Mode::Install(
            2,
            InstallKind::Class {
                activation: 5,
                store: (11, 12),
                binding: vec![7; 32],
                candidate: vec![8; 32],
                horizon: horizon.clone(),
                recipe: Some([4; 32]),
            },
            Vec::new(),
        ),
    ));
    rig.until(|events| ended(events, &role(Role::Install(2))));
    assert_eq!(
        fs::read(work.join("retention-install")).unwrap(),
        delivery(4)
    );
    let mut selected = serve(5, None);
    let bindings = b"installed Hub descriptor";
    selected.hub_bindings = bindings.to_vec();
    selected.horizon = horizon;
    selected.recipe = Some([1; 32]);
    let Request::Start(mut recorded) = forwarding(0, Mode::Serving(9, selected.clone())) else {
        unreachable!()
    };
    recorded.recording = Some(Recording {
        id: vec![1; 16],
        capture: None,
    });
    assert_eq!(
        rig.ask(Request::Start(recorded)),
        [Event::Refused(
            serving(9),
            Refusal::Image("recording a Hub with installed calls is unsupported".into())
        )]
    );
    rig.ask(forwarding(0, Mode::Serving(1, selected)));
    let end = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(work.join("fds-serving")).is_ok_and(|s| s.contains("args")) {
        assert!(Instant::now() < end);
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    assert_eq!(fs::read(work.join("hub-bindings")).unwrap(), bindings);
    let lines = held("serving");
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert!(lines[0].starts_with("4 socket:[") && lines[1].starts_with("7 socket:["));
    assert_eq!(lines[2], "connected Unix endpoint", "control {control}");
    assert_eq!(lines[3], "connected Front stream");
    assert!(lines[4].starts_with("args --hirsel-wake --hirsel-generation=1 --hirsel-idle=250 "));
    assert!(lines[4].ends_with("--hirsel-activation=5 app worker=unset"));
    assert_eq!(
        fs::read(work.join("retention-serving")).unwrap(),
        delivery(1)
    );
    rig.ask(Request::Hello);
    for (child, table) in [(serving(1), bindings.as_slice()), (serving(2), &[])] {
        assert_eq!(
            rig.ask(Request::ReadHubBindings(child.clone())),
            [Event::InstalledHubBindings(child, table.to_vec())]
        );
    }
    rig.launcher.handle(Request::Kill(serving(1)));
    rig.until(|e| ended(e, &serving(1)));
}

#[test]
fn dev_start_drops_inherited_recording_and_launch_rights() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let program = work.join("place");
    fs::write(
        &program,
        "#!/bin/sh\necho \"${HIRSEL_RECORD-unset} ${HIRSEL_RECORD_ID-unset} \
         ${HIRSEL_ASSETS-unset} ${HIRSEL_LAW_UNLISTED-unset} ${LISTEN_FDNAMES-unset} \
         ${HIRSEL_NETWORK_SETTINGS-unset}\" > \"$PWD/env\"\n",
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let timing = crate::launch_settings::DevTiming::resolve(&mut Default::default(), None).unwrap();
    let mut command = super::dev::plain(&program, &[]);
    command
        .env("HIRSEL_RECORD", work.join("inherited.tape"))
        .env("HIRSEL_RECORD_ID", "00112233445566778899aabbccddeeff")
        .env(hirsel_core_ids::launch::ASSETS_ENV, "12")
        .env("HIRSEL_LAW_UNLISTED", "secret")
        .env("LISTEN_FDNAMES", "front")
        .env("HIRSEL_NETWORK_SETTINGS", "/n");
    let mut child = super::dev::start_plain(command, work, &listener, timing, None).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while child.exited().unwrap().is_none() {
        assert!(Instant::now() < end, "dev child did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        fs::read_to_string(work.join("env")).unwrap().trim_end(),
        "unset unset unset unset unset /n"
    );
}

/// A development slab Hirsel starts sees the caller's environment and working
/// directory unchanged, as an executable does: `/bin/sh` on the script's line
/// would replace a `PWD` naming another directory and drop `A.B`. This test
/// binary is the slab's host; started as `HOST SCRIPT LAW`, it reports what it saw.
#[test]
fn dev_slab_keeps_the_callers_environment() {
    const LAW: &str = "launcher::laws::dev_slab_keeps_the_callers_environment";
    const REPORT: &str = "SLAB_ENVIRONMENT_LAW_REPORT";
    if let Some(report) = std::env::var_os(REPORT) {
        let seen = |name| std::env::var(name).unwrap_or_else(|_| "unset".into());
        fs::write(report, format!("{} {}", seen("PWD"), seen("A.B"))).unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    fs::create_dir(&work).unwrap();
    let program = dir.path().join("place");
    let host = std::env::current_exe().unwrap();
    // An empty image: the launcher reads its (empty) launch section; the host,
    // this test binary, never maps it.
    let image = hirsel_mod::slab::Image {
        target: hirsel_core_layout::Target::X86_64Linux,
        text_align: 16,
        data_align: 16,
        entry: 0,
        text: Vec::new(),
        data: Vec::new(),
        imports: Vec::new(),
        words: Vec::new(),
        text_fixups: Vec::new(),
        data_fixups: Vec::new(),
        launch: Vec::new(),
        symbols: Vec::new(),
    };
    let prefix = hirsel_mod::slab::script_prefix(host.as_os_str().as_encoded_bytes());
    fs::write(&program, image.encode_with_prefix(&prefix)).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let report = dir.path().join("report");
    let elsewhere = dir.path().display().to_string();
    let mut command =
        super::dev::plain(&program, &[LAW, "--exact", "--nocapture"].map(String::from));
    command
        .env(REPORT, &report)
        .env("PWD", &elsewhere)
        .env("A.B", "1");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let timing = crate::launch_settings::DevTiming::resolve(&mut Default::default(), None).unwrap();
    let mut child = super::dev::start_plain(command, &work, &listener, timing, None).unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while child.exited().unwrap().is_none() {
        assert!(Instant::now() < end, "dev slab did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        fs::read_to_string(&report).unwrap(),
        format!("{elsewhere} 1")
    );
}

/// Launch carrier validation (9424 §3.2, §7): a launch with `place` and no `seat` in any
/// Store-opening mode (Serving, every InstallKind, StoreControl), one whose Place or seat
/// incarnation is 0, or one with both `recording` and `seat`, is refused. A non-Store-opening
/// mode (Describe) with `place` and no `seat` is admitted in `STATE/places/<P>/<I>/`.
#[test]
fn launch_place_and_seat_carrier_invariants() {
    let mut rig = rig(&["printf '%s' \"$PWD\""]);
    rig.bind();
    let state = rig.dir.path().join("state");
    let seat = Seat {
        endpoint: "http://127.0.0.1:9000".into(),
        region: "us-east-1".into(),
        bucket: "fleet".into(),
        prefix: "place/5/".into(),
    };
    let control = |generation| {
        Mode::StoreControl(
            generation,
            StoreControl {
                activation: 1,
                store: (1, 2),
                binding: [7; 32],
                allowance: 32 << 20,
                n_place: 1 << 16,
                witness: None,
                claim: Vec::new(),
                horizon: Vec::new(),
                recipe: None,
                opening_recipe: None,
                opening_generation: [0; 32],
            },
        )
    };
    let make = |mode, place, seat: Option<Seat>, recording| {
        Request::Start(Launch {
            group: group(),
            assembly: vec![0; 32],
            args: Vec::new(),
            mode,
            recording,
            generation: [0; 32],
            place,
            seat: seat.map(|home| (home, "acme".into())),
            memory: None,
            net_allowances: None,
            core_allowances: None,
        })
    };

    // 1. Zero Place or zero seat incarnation is refused in every mode.
    for (i, bad_place) in [(0, 1), (5, 0), (0, 0)].into_iter().enumerate() {
        let generation = i as u64 + 1;
        let serving_req = make(
            Mode::Serving(generation, serve(0, None)),
            Some(bad_place),
            Some(seat.clone()),
            None,
        );
        assert_eq!(
            rig.ask(serving_req),
            [Event::Refused(serving(generation), Refusal::Mismatch)],
            "zero place/incarnation {bad_place:?} must be refused in Serving"
        );
        let desc_a = attempt(generation);
        let desc_req = make(Mode::Describe(desc_a), Some(bad_place), None, None);
        assert_eq!(
            rig.ask(desc_req),
            [Event::Refused(
                role(Role::Describe(desc_a)),
                Refusal::Mismatch
            )],
            "zero place/incarnation {bad_place:?} must be refused in Describe"
        );
    }

    // 2. `place: Some(_)` with `seat: None` is refused in every Store-opening mode.
    let store_opening_modes: Vec<(&str, Mode)> = vec![
        ("Serving", Mode::Serving(10, serve(0, None))),
        (
            "Install::Genesis",
            Mode::Install(11, InstallKind::Genesis, Vec::new()),
        ),
        (
            "Install::Standalone",
            Mode::Install(12, InstallKind::Standalone(1), Vec::new()),
        ),
        (
            "Install::Class",
            Mode::Install(
                13,
                InstallKind::Class {
                    activation: 1,
                    store: (1, 2),
                    binding: vec![1; 32],
                    candidate: vec![2; 32],
                    horizon: Vec::new(),
                    recipe: None,
                },
                Vec::new(),
            ),
        ),
        ("StoreControl", control(14)),
    ];
    for (label, mode) in store_opening_modes {
        let child = role(mode.role());
        let events = rig.ask(make(mode, Some((5, 1)), None, None));
        assert_eq!(
            events,
            [Event::Refused(child, Refusal::Mismatch)],
            "{label} with place and no seat must be refused"
        );
    }

    // 3. `recording: Some(_)` with `seat: Some(_)` is refused.
    let rec = Recording {
        id: vec![1; 16],
        capture: None,
    };
    let ev = rig.ask(make(
        Mode::Serving(20, serve(0, None)),
        Some((5, 1)),
        Some(seat),
        Some(rec),
    ));
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::Refused(c, _) if *c == serving(20))),
        "recording a seated launch must be refused: {ev:?}"
    );
    assert!(
        !state.join("places/5").exists() && !state.join("groups/g").exists(),
        "refused launches must create neither Place nor group directory"
    );

    // 4. Non-Store-opening Describe with `place: Some((5, 1))` and `seat: None` runs in
    //    `STATE/places/5/1` and creates no group directory.
    let a = attempt(30);
    let desc = role(Role::Describe(a));
    rig.ask(make(Mode::Describe(a), Some((5, 1)), None, None));
    let events = rig.until(|e| ended(e, &desc));
    let expected_cwd = state
        .join("places/5/1")
        .canonicalize()
        .unwrap()
        .into_os_string()
        .into_encoded_bytes();
    assert!(
        events.contains(&Event::Answered(desc, expected_cwd)),
        "Describe with place must run in STATE/places/5/1: {events:?}"
    );
    assert!(!state.join("groups/g").exists());
}

/// 30434 S3 (`launch.md` "Secret rights" and "Journal slot right"):
/// - A dedicated streamed seat carries its workspace ceiling, bucket coordinates and three
///   journal slot descriptor numbers (`10` data, `11` control, `14` object link); it holds no
///   bucket credential (`7`, `9`) and no `Net` (`5`), while the journal helper and a standalone
///   seat still hold both.
/// - The journal slot right's third descriptor (transferred third to the helper and inherited
///   at fd `14` by a dedicated child) is the connected unnamed Unix stream object link.
///
/// The oracle parses the v1 secret-rights binary format and checks the descriptor numbers
/// directly from `launch.md`, independent of the launcher's builder.
#[test]
fn streamed_seat_rights_and_object_link() {
    const LAW: &str = "launcher::laws::streamed_seat_rights_and_object_link";
    const ISOLATED: &str = "HIRSEL_LAW_STREAMED_SEAT_ISOLATED";
    if std::env::var_os(ISOLATED).is_none() {
        // Isolate XDG_CONFIG_HOME so the sealed vault never touches the user's host key.
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let xdg = dir.path().join("xdg");
        fs::create_dir_all(&xdg).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", LAW, "--nocapture"])
            .env(ISOLATED, dir.path())
            .env("XDG_CONFIG_HOME", &xdg)
            .status()
            .unwrap();
        assert!(status.success(), "streamed seat law failed: {status}");
        return;
    }

    let root = PathBuf::from(std::env::var_os(ISOLATED).unwrap());
    let cred_doc =
        br#"{"Version":1,"AccessKeyId":"SYNTH_AK","SecretAccessKey":"SYNTHETIC_BUCKET_SECRET"}"#;
    let init_vault = |state: &Path| -> super::seat::Credentials {
        let vault = crate::sealed_store::Vault::at(state);
        vault.init([7u8; 32]).unwrap();
        let recipient = vault.recipient().unwrap();
        let envelope =
            crate::sealed_store::encrypt("fleet_bucket", 1, &recipient, cred_doc).unwrap();
        vault.install("fleet_bucket", &envelope, false).unwrap();
        super::seat::Credentials::resolve(Some("sealed:fleet_bucket".into()), false, state)
            .unwrap()
            .unwrap()
    };

    // Spec-derived Python decoder for launch.md "Secret rights" v1 records.
    let parse_rights_py = r#"
import os, socket, struct, array

def read_secret_rights(expected_fd):
    val = os.environ["HIRSEL_SECRET_RIGHTS"]
    assert val == f"{os.getppid()}:{expected_fd}", val
    raw = b""
    while True:
        chunk = os.read(expected_fd, 65536)
        if not chunk:
            break
        raw += chunk
    assert len(raw) >= 1 and raw[0] == 1, raw[:8]
    off = 1
    out = {}
    while off < len(raw):
        label, = struct.unpack_from("<Q", raw, off); off += 8
        plen, = struct.unpack_from("<H", raw, off); off += 2
        policy = raw[off:off+plen].decode("utf-8"); off += plen
        mlen, = struct.unpack_from("<I", raw, off); off += 4
        assert mlen > 0
        mat = raw[off:off+mlen]; off += mlen
        s, n = label >> 32, label & 0xffffffff
        assert (s, n) not in out, (s, n)
        out[(s, n)] = (policy, mat)
    assert off == len(raw)
    return raw, out

def checkpoint_receipt(rights):
    import hashlib
    policy, key = rights.pop((3, 16))
    assert policy == "sign(ed25519)"
    assert rights.pop((3, 17)) == ("text", b"deploy-a")
    assert rights.pop((3, 18)) == ("text", b"acme")
    policy, public = rights.pop((3, 19))
    assert policy == "text"
    return hashlib.sha256(key).hexdigest() + " " + public.decode("ascii")

def check_unnamed_stream(fd):
    s = socket.socket(fileno=fd)
    assert s.family == socket.AF_UNIX and s.type == socket.SOCK_STREAM
    assert s.getsockopt(socket.SOL_SOCKET, socket.SO_ACCEPTCONN) == 0
    assert s.getsockname() == "" and s.getpeername() == ""
    return s
"#;

    // 1. Streamed Fleet seat: journal helper gets 3 connected fds + cred/Net; child gets no
    //    cred/Net in set 3 and receives data (10), control (11), and object link (14).
    let streamed_work = root.join("streamed");
    fs::create_dir_all(&streamed_work).unwrap();
    let streamed_state = super::private_dir(streamed_work.join("state")).unwrap();
    let init_checkpoint = |state: &Path| {
        use sha2::{Digest, Sha256};
        let published =
            crate::operator_cli::store_custody::custody_init(state, "deploy-a", "acme", &[], false)
                .unwrap();
        assert_eq!(published, 0);
        let vault = crate::sealed_store::Vault::at(state);
        let key = vault
            .resolve(crate::sealed_store::STORE_BACKUP_CHECKPOINT)
            .unwrap();
        let fingerprint = hirsel_core_ids::hex::encode(&Sha256::digest(&key));
        let signer = hirsel_core_net::key_wrap::ed25519_public(&key).unwrap();
        (
            format!("{} {}", fingerprint, hirsel_core_ids::hex::encode(&signer)),
            hirsel_core_ids::hex::encode(&key),
        )
    };
    let streamed_bucket = init_vault(&streamed_state);
    let (streamed_checkpoint, streamed_key) = init_checkpoint(&streamed_state);
    let _catalog_sock = UnixListener::bind(streamed_state.join("fleet-journal.sock")).unwrap();

    let janitor_path = streamed_work.join("fleet_janitor");
    fs::write(
        &janitor_path,
        format!(
            "#!/usr/bin/env python3\n{parse_rights_py}\n{}",
            r#"
import sys
assert os.environ["HIRSEL_JOURNAL"] == f"{os.getppid()}:3:6"
raw, rights = read_secret_rights(5)
# The journal helper itself keeps the host bucket credential, Net and custody key in set 3.
receipt = checkpoint_receipt(rights)
assert set(rights.keys()) == {(3, 0), (3, 1), (3, 2), (3, 3), (3, 5), (3, 7), (3, 9)}, rights.keys()
assert b"SYNTHETIC_BUCKET_SECRET" in raw

ctl = socket.socket(fileno=3)
challenge = ctl.recv(64)
assert len(challenge) == 22 and challenge[:2] == b"\x01\x02"
assert struct.unpack("<I", challenge[2:6])[0] == os.getpid()
ctl.send(b"\x01\x03" + challenge[2:])

# Receive each slot's atomic SCM_RIGHTS datagram carrying its three descriptors in order.
# Keep every slot's sockets open until the launcher stops the helper.
kept = []
while True:
    msg, ancdata, flags, _ = ctl.recvmsg(64, socket.CMSG_SPACE(4 * 4))
    assert len(msg) == 26 and msg[:2] == b"\x01\x01"
    fds = array.array("i")
    for cmsg_level, cmsg_type, cmsg_data in ancdata:
        if cmsg_level == socket.SOL_SOCKET and cmsg_type == socket.SCM_RIGHTS:
            fds.frombytes(cmsg_data[:len(cmsg_data) - (len(cmsg_data) % fds.itemsize)])
    assert len(fds) == 3, f"expected 3 slot descriptors, got {len(fds)}"
    for fd, tag in zip(fds, [b"slot-data-ok", b"slot-control-ok", b"slot-object-ok"]):
        s = check_unnamed_stream(fd)
        s.sendall(tag)
        kept.append(s)
    with open("janitor-ok", "w") as f:
        f.write(receipt)
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&janitor_path, fs::Permissions::from_mode(0o755)).unwrap();

    let streamed_child = streamed_work.join("streamed-child");
    fs::write(
        &streamed_child,
        format!(
            "#!/usr/bin/env python3\n{parse_rights_py}\nCUSTODY_KEY = bytes.fromhex(\"{streamed_key}\")\n{}",
            r#"
raw, rights = read_secret_rights(3)
# The custody key stays with the journal helper (STORE-SPEC §15.3).
assert CUSTODY_KEY not in raw, "streamed seat leaked the custody key"
assert b"SYNTHETIC_BUCKET_SECRET" not in raw, "streamed seat leaked bucket credential"
assert (3, 5) not in rights, "streamed seat must not carry Net"
assert (3, 7) not in rights, "streamed seat must not carry Cred source"
assert (3, 9) not in rights, "streamed seat must not carry Cred material"
assert set(rights.keys()) == {(3, 0), (3, 1), (3, 2), (3, 3), (3, 10), (3, 11), (3, 13), (3, 14)}, rights.keys()
assert rights[(3, 14)] == ("text", b"18446744073709551615")
assert rights[(3, 0)] == ("text", b"http://127.0.0.1:9000")
assert rights[(3, 1)] == ("text", b"us-east-1")
assert rights[(3, 2)] == ("text", b"drill")
assert rights[(3, 3)] == ("text", b"fleet/place/1/")
assert rights[(3, 10)] == ("fd", b"10")
assert rights[(3, 11)] == ("fd", b"11")
assert rights[(3, 13)] == ("fd", b"14")

for fd, expected in [(10, b"slot-data-ok"), (11, b"slot-control-ok"), (14, b"slot-object-ok")]:
    s = check_unnamed_stream(fd)
    s.settimeout(5.0)
    got = s.recv(len(expected), socket.MSG_WAITALL)
    assert got == expected, (fd, got, expected)
with open("streamed-ok", "w") as f:
    f.write("ok")
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&streamed_child, fs::Permissions::from_mode(0o755)).unwrap();

    let objects = streamed_work.join("objects");
    fs::create_dir_all(&objects).unwrap();
    let scripts = Scripts {
        scripts: vec![streamed_child],
        objects,
        ..Default::default()
    };
    let mut launcher = Launcher::new(&streamed_state, Leader, || Ok(scripts)).unwrap();
    launcher.supervisor.bucket = Some(streamed_bucket);
    launcher.supervise_journal(
        janitor_path,
        super::journal::Config::fixture(),
        streamed_state.clone(),
    );
    let mut rig = Rig {
        dir: tempfile::tempdir().unwrap(),
        launcher,
    };
    rig.bind();
    let connected = rig.ask(Request::StartJournal(
        1,
        "http://127.0.0.1:9000".into(),
        "us-east-1".into(),
        "drill".into(),
        "fleet/".into(),
    ));
    assert!(
        matches!(connected.as_slice(), [Event::JournalConnected(_)]),
        "{connected:?}"
    );
    let seat = Seat {
        endpoint: "http://127.0.0.1:9000".into(),
        region: "us-east-1".into(),
        bucket: "drill".into(),
        prefix: "fleet/place/1/".into(),
    };
    rig.ask(Request::Start(Launch {
        group: group(),
        assembly: vec![0; 32],
        args: vec!["app".into()],
        mode: Mode::Serving(1, serve(1, None)),
        recording: None,
        generation: [0; 32],
        place: Some((1, 1)),
        seat: Some((seat.clone(), "acme".into())),
        memory: None,
        net_allowances: None,
        core_allowances: None,
    }));
    let offered = rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::JournalOffered(..)))
    });
    let transfer = offered
        .iter()
        .find_map(|e| match e {
            Event::JournalOffered(t, c) if *c == serving(1) => Some(*t),
            _ => None,
        })
        .expect("expected JournalOffered for serving(1)");
    rig.ask(Request::JournalDecision(transfer, serving(1), None));
    let events = rig.until(|e| ended(e, &serving(1)));
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::Ended(
                c,
                End {
                    status: Status::Code(0),
                    ..
                }
            ) if *c == serving(1)
        )),
        "streamed child failed: {events:?}"
    );
    assert_eq!(
        fs::read_to_string(streamed_state.join("places/1/1/streamed-ok")).unwrap(),
        "ok"
    );
    assert_eq!(
        fs::read_to_string(streamed_state.join("janitor-ok")).unwrap(),
        streamed_checkpoint
    );

    // A seated Store-control helper takes the same journal decision and the same slot: no
    // bucket credential or Net, and the data, control and object link at 10, 11 and 14
    // (9424 SPEC §4.2).
    let control_helper = streamed_work.join("store-control");
    fs::write(
        &control_helper,
        format!(
            "#!/usr/bin/env python3\n{parse_rights_py}\n{}",
            r#"
raw, rights = read_secret_rights(3)
assert b"SYNTHETIC_BUCKET_SECRET" not in raw, "streamed Store control leaked bucket credential"
assert set(rights.keys()) == {(3, 0), (3, 1), (3, 2), (3, 3), (3, 10), (3, 11), (3, 13), (3, 14)}, rights.keys()
assert rights[(3, 14)] == ("text", b"18446744073709551615")
assert rights[(3, 3)] == ("text", b"fleet/place/2/")
assert rights[(3, 10)] == ("fd", b"10")
assert rights[(3, 11)] == ("fd", b"11")
assert rights[(3, 13)] == ("fd", b"14")
for fd, expected in [(10, b"slot-data-ok"), (11, b"slot-control-ok"), (14, b"slot-object-ok")]:
    s = check_unnamed_stream(fd)
    s.settimeout(5.0)
    got = s.recv(len(expected), socket.MSG_WAITALL)
    assert got == expected, (fd, got, expected)
with open("control-ok", "w") as f:
    f.write("control-ok")
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&control_helper, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervisor.store_control = Some(control_helper);
    let control = role(Role::StoreControl(2));
    let mut offered = rig.ask(Request::Start(Launch {
        group: group(),
        assembly: vec![0; 32],
        args: Vec::new(),
        mode: Mode::StoreControl(
            2,
            StoreControl {
                activation: 1,
                store: (11, 12),
                binding: [4; 32],
                allowance: 32 << 20,
                n_place: 1 << 16,
                witness: None,
                claim: vec![1],
                horizon: Vec::new(),
                recipe: None,
                opening_recipe: None,
                opening_generation: [0; 32],
            },
        ),
        recording: None,
        generation: [0; 32],
        place: Some((2, 1)),
        seat: Some((
            Seat {
                prefix: "fleet/place/2/".into(),
                ..seat.clone()
            },
            "other-tenant".into(),
        )),
        memory: None,
        net_allowances: None,
        core_allowances: None,
    }));
    if !offered
        .iter()
        .any(|e| matches!(e, Event::JournalOffered(_, c) | Event::Refused(c, _) if *c == control))
    {
        offered.extend(rig.until(|events| {
            events
                .iter()
                .any(|e| matches!(e, Event::JournalOffered(_, c) if *c == control))
        }));
    }
    let transfer = offered
        .iter()
        .find_map(|e| match e {
            Event::JournalOffered(t, c) if *c == control => Some(*t),
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!("a seated Store-control start takes a journal decision: {offered:?}")
        });
    rig.ask(Request::JournalDecision(transfer, control.clone(), None));
    let events = rig.until(|e| ended(e, &control));
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::Ended(
                c,
                End {
                    status: Status::Code(0),
                    ..
                }
            ) if *c == control
        )),
        "streamed Store control failed: {events:?}"
    );
    assert_eq!(
        fs::read_to_string(streamed_state.join("places/2/1/control-ok")).unwrap(),
        "control-ok"
    );

    // 2. Standalone Fleet seat (no journal helper): still receives bucket credential and Net,
    //    and receives no journal descriptors.
    let standalone_work = root.join("standalone");
    fs::create_dir_all(&standalone_work).unwrap();
    let standalone_state = super::private_dir(standalone_work.join("state")).unwrap();
    let standalone_bucket = init_vault(&standalone_state);
    let (standalone_checkpoint, _) = init_checkpoint(&standalone_state);
    let standalone_child = standalone_work.join("standalone-child");
    fs::write(
        &standalone_child,
        format!(
            "#!/usr/bin/env python3\n{parse_rights_py}\n{}",
            r#"
import errno
raw, rights = read_secret_rights(3)
receipt = checkpoint_receipt(rights)
assert set(rights.keys()) == {(3, 0), (3, 1), (3, 2), (3, 3), (3, 5), (3, 7), (3, 9)}, rights.keys()
assert b"SYNTHETIC_BUCKET_SECRET" in raw
for fd in (10, 11, 14):
    try:
        os.fstat(fd)
        raise AssertionError(f"standalone seat unexpectedly inherited fd {fd}")
    except OSError as e:
        assert e.errno == errno.EBADF, e
with open("standalone-ok", "w") as f:
    f.write(receipt)
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&standalone_child, fs::Permissions::from_mode(0o755)).unwrap();

    let objects = standalone_work.join("objects");
    fs::create_dir_all(&objects).unwrap();
    let scripts = Scripts {
        scripts: vec![standalone_child],
        objects,
        ..Default::default()
    };
    let mut launcher = Launcher::new(&standalone_state, Leader, || Ok(scripts)).unwrap();
    launcher.supervisor.bucket = Some(standalone_bucket);
    let mut rig = Rig {
        dir: tempfile::tempdir().unwrap(),
        launcher,
    };
    rig.bind();
    rig.ask(Request::Start(Launch {
        group: group(),
        assembly: vec![0; 32],
        args: vec!["app".into()],
        mode: Mode::Serving(1, serve(1, None)),
        recording: None,
        generation: [0; 32],
        place: None,
        seat: Some((seat, "acme".into())),
        memory: None,
        net_allowances: None,
        core_allowances: None,
    }));
    let events = rig.until(|e| ended(e, &serving(1)));
    let ok = events.iter().any(
        |e| matches!(e, Event::Ended(c, End { status: Status::Code(0), .. }) if *c == serving(1)),
    );
    assert!(ok, "standalone child failed: {events:?}");
    assert_eq!(
        fs::read_to_string(standalone_state.join("groups/g/standalone-ok")).unwrap(),
        standalone_checkpoint
    );
}
