/// `child_mode_authority`, launcher half (launch.md "Child modes"): the serving child holds
/// its endpoint on 4 and its Front on 7. A prepare child holds only the private
/// round endpoint and its export directory. Describe and preview answer on standard output.
#[test]
fn child_mode_authority() {
    // Darwin can report inode zero for the first Unix socket it stats. Check each
    // stream's family and peer.
    let serving_sockets = r#"
python3 -c '
import socket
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
            "out=\"$PWD/fds-{name}\"; : > \"$out\"\nfor n in 3 4 5 6 7 8 9; do {}; done\n{sockets}\necho \"args $* worker=${{HIRSEL_LAUNCH_COMPILER-unset}}\" >> \"$out\"",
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
    let describing = role(Role::Describe(attempt(1)));
    rig.ask(launch(1, Mode::Describe(attempt(1))));
    let events = rig.until(|e| ended(e, &describing));
    answer_before_end(&events, describing, b"described".to_vec());
    let previewing = role(Role::Preview(attempt(2)));
    let old = b"old entries".to_vec();
    rig.ask(launch(2, Mode::Preview(attempt(2), old.clone())));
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
    rig.ask(launch(
        3,
        Mode::Prepare(attempt(3), "export-1".into(), vec![0xf0]),
    ));
    rig.until(|events| events.contains(&Event::Placed(preparing.clone(), ready.clone())));
    rig.ask(Request::Command(preparing.clone(), command));
    let events = rig.until(|e| ended(e, &preparing));
    assert!(events.contains(&Event::Placed(preparing.clone(), completed)));
    let lines = held("prepare");
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].starts_with("4 socket:["));
    assert_eq!(lines[1], "connected prepare endpoint");
    for name in ["describe", "preview"] {
        let lines = held(name);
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
    rig.ask(forwarding(4, install));
    rig.until(|events| ended(events, &role(Role::Install(1))));
    assert_eq!(
        held("install"),
        [format!(
            "args --hirsel-n-place=65536 --hirsel-install-child=0 app worker={}",
            hirsel_host_tools::compiler_executable().unwrap().display()
        )]
    );

    rig.ask(forwarding(0, Mode::Serving(1, serve(5, None))));
    let end = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(work.join("fds-serving")).is_ok_and(|s| s.contains("args")) {
        assert!(Instant::now() < end);
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    let lines = held("serving");
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert!(lines[0].starts_with("4 socket:[") && lines[1].starts_with("7 socket:["));
    assert_eq!(lines[2], "connected Unix endpoint", "control {control}");
    assert_eq!(lines[3], "connected Front stream");
    assert!(lines[4].starts_with("args --hirsel-wake --hirsel-generation=1 --hirsel-idle=250 "));
    assert!(lines[4].ends_with("--hirsel-activation=5 app worker=unset"));
    rig.ask(Request::Kill(serving(1)));
    rig.until(|e| ended(e, &serving(1)));
}

#[test]
fn dev_host_options_precede_the_store_boundary() {
    let arguments = [
        "--hirsel-compiler-settings=/work/settings.hcfg",
        "--hirsel-compiler-set=host.compiler.workers=2",
        "--hirsel-set=host.foreign.wasm_stack=65536",
        "--hirsel-exec=approval",
        "--origin",
        "http://127.0.0.1:8080",
        "--hirsel-compiler-set=literal-guest-word",
    ];
    let command = super::dev::command(
        Path::new("place"),
        65536,
        Some((1, 2)),
        Some(9),
        None,
        &arguments.map(String::from),
    );
    assert_eq!(
        command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "--hirsel-n-place=65536",
            "--hirsel-generation=9",
            "--hirsel-store-id=00000000000000010000000000000002",
            "--hirsel-compiler-settings=/work/settings.hcfg",
            "--hirsel-compiler-set=host.compiler.workers=2",
            "--hirsel-set=host.foreign.wasm_stack=65536",
            "--hirsel-exec=approval",
            "--hirsel-dev-store",
            "--origin",
            "http://127.0.0.1:8080",
            "--hirsel-compiler-set=literal-guest-word",
        ]
    );
}

/// Recording stays explicit (tape debugger S4): a dev start without `--record` drops the
/// recording variables it inherited, and a recorded start hands the child only its tape.
/// Every other toolchain name the session holds is dropped too: a leaked asset-tree
/// descriptor (`HIRSEL_ASSETS`) would refuse the child's startup or hand it a descriptor
/// it does not own, and activation names would hand it sockets. The runtime's network
/// settings still pass.
#[test]
fn dev_start_records_only_when_asked() {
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
    let tape = work.join("tapes/1.tape");
    for (recorded, expected) in [
        (None, "unset unset unset unset unset /n".to_owned()),
        (
            Some(tape.as_path()),
            format!("{} unset unset unset unset /n", tape.display()),
        ),
    ] {
        let _ = fs::remove_file(work.join("env"));
        let mut command = super::dev::plain(&program, &[]);
        command
            .env("HIRSEL_RECORD", work.join("inherited.tape"))
            .env("HIRSEL_RECORD_ID", "00112233445566778899aabbccddeeff")
            .env(hirsel_core_ids::launch::ASSETS_ENV, "12")
            .env("HIRSEL_LAW_UNLISTED", "secret")
            .env("LISTEN_FDNAMES", "front")
            .env("HIRSEL_NETWORK_SETTINGS", "/n");
        let mut child =
            super::dev::start_plain(command, work, &listener, timing, recorded, None).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while child.exited().unwrap().is_none() {
            assert!(Instant::now() < end, "dev child did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read_to_string(work.join("env")).unwrap().trim_end(),
            expected
        );
    }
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
    let mut child = super::dev::start_plain(command, &work, &listener, timing, None, None).unwrap();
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
            },
        )
    };
    let make = |mode, place, seat, recording| {
        Request::Start(Launch {
            group: group(),
            assembly: vec![0; 32],
            args: Vec::new(),
            mode,
            recording,
            assets: None,
            place,
            seat,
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
        destination: rig.dir.path().join("out.tape").display().to_string(),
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
