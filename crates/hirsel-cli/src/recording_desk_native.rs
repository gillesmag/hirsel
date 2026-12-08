/// Record a request and reply on a published HTTP release, then replay at
/// a desk containing only the release objects, the export, and its key.
#[test]
#[ignore = "explicit native integration target"]
fn desk_replays_retained_http_release() {
    use crate::launcher::objects::Records;
    use hirsel_core_driver::native::recipe_build::{Publication, parse_root};
    use hirsel_tape_format::{Frame, op};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::process::Stdio;

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let driver = root
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let work = dir.path();
    let app = work.join("app");
    std::fs::create_dir(&app).unwrap();
    let source = include_str!("../../../core/front/fixtures/recording/http.hirsel");
    let main = app.join("main.hirsel");
    std::fs::write(&main, source).unwrap();
    let code = hirsel_core_driver::code_store::CodeStore::new(work.join("code"));
    let mut options = native_options(hirsel_compiler_id::IDENTITY, Backend::Cranelift, work);
    options.recording = true;
    options.runtime = env_record_runtime();
    let compile = [
        "--source-core",
        "--source-std",
        "--libraries",
        root.join("core").to_str().unwrap(),
        "--store",
        work.join("cache").to_str().unwrap(),
    ]
    .map(str::to_owned);
    let published = Command::new(&driver)
        .current_dir(work)
        .arg("build")
        .arg(&app)
        .args(&compile)
        .args([
            "--emit",
            "recipe",
            "--code-store",
            "code",
            "--backend",
            "cranelift",
            "--set",
            "build.root_limit=67108864",
            "--grant",
            "Clock",
            "--grant",
            "Tasks",
            "--grant",
            "Stdout",
            "--grant",
            "Net=Listen 127.0.0.0/8 0-65535;Listen 127.0.0.1/32 0-65535",
        ])
        .output()
        .unwrap();
    assert!(published.status.success(), "{published:?}");
    let recipe = parse_root(std::str::from_utf8(&published.stdout).unwrap().trim()).unwrap();
    let built = Publication::open(
        hirsel_compiler_id::IDENTITY,
        &code,
        recipe,
        &hirsel_core_driver::code_admission::limits::local_admission_limits(),
    )
    .unwrap()
    .assemble(&options, Default::default())
    .unwrap();
    let objects = work.join("objects");
    std::fs::create_dir(&objects).unwrap();
    let assembly = built.assembly.unwrap();
    Records::open(&objects)
        .unwrap()
        .put_assembly(
            &assembly,
            crate::launcher::objects::AssembledArtifact::Executable(
                &std::fs::read(&built.executable).unwrap(),
            ),
        )
        .unwrap();
    let tape = work.join("session.tape");
    let mut server = Command::new(built.executable)
        .current_dir(work)
        .env("HIRSEL_RECORD", &tape)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let (port, stop) = line.trim().split_once(' ').unwrap();
    const CREDENTIAL: &str = "test-operator-transfer-bearer";
    let mut client =
        BufReader::new(TcpStream::connect(("127.0.0.1", port.parse().unwrap())).unwrap());
    write!(
        client.get_mut(),
        "GET /transfer HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {CREDENTIAL}\r\n\r\n"
    )
    .unwrap();
    http_reply_bytes(&mut client, "HTTP/1.1 200 OK\r\n", b"/transfer");
    drop(client);
    TcpStream::connect(("127.0.0.1", stop.parse().unwrap()))
        .unwrap()
        .write_all(b"s")
        .unwrap();
    assert!(server.wait().unwrap().success());
    let raw = std::fs::read(&tape).unwrap();
    let contains = |data: &[u8]| {
        data.windows(CREDENTIAL.len())
            .any(|w| w == CREDENTIAL.as_bytes())
    };
    assert!(
        contains(&raw),
        "the input must exercise a credential-bearing delivery"
    );
    let key = work.join("key");
    std::fs::write(&key, [19; 32]).unwrap();
    let invoke = |args: &[&str], exit| {
        let out = Command::new(&driver)
            .current_dir(work)
            .env("HIRSEL_REPLAY_STATE", work)
            .env("HIRSEL_TAPE_KEY_FILE", &key)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    // The portable replay must work after the producing host goes away.
    let mut header = crate::tape_cli::header(&tape).unwrap();
    crate::launcher::admit::write_envelope(
        &work,
        &hirsel_core_driver::code_admission::limits::control_limits(),
        Default::default(),
    )
    .unwrap();
    let listener = std::os::unix::net::UnixListener::bind(work.join("operator.sock")).unwrap();
    let pin = assembly.identity.0;
    let id = header.tape_id;
    let host = std::thread::spawn(move || {
        use crate::launcher::session::Wire;
        use crate::operator::{Answer, Ask, Resolved};
        use std::io::Read;
        let (mut socket, _) = listener.accept().unwrap();
        let expected = Ask::Resolve(id.to_vec()).encode();
        let mut request = vec![0; 4 + expected.len()];
        socket.read_exact(&mut request).unwrap();
        assert_eq!(&request[..4], &(expected.len() as u32).to_le_bytes());
        assert_eq!(&request[4..], expected);
        let response = Answer::Pin(Resolved::Found(pin.to_vec())).encode();
        socket
            .write_all(&(response.len() as u32).to_le_bytes())
            .unwrap();
        socket.write_all(&response).unwrap();
    });
    invoke(
        &[
            "tape",
            "export",
            "session.tape",
            "--state",
            ".",
            "--out",
            "incident",
        ],
        0,
    );
    host.join().unwrap();
    std::fs::remove_file(work.join("operator.sock")).unwrap();
    let sealed = std::fs::read(work.join("incident")).unwrap();
    assert!(!contains(&sealed));
    let frames = rl8_root_frames(&tape);
    let send = frames
        .iter()
        .position(|f| {
            matches!(
                f,
                Frame::Op {
                    op: op::SEND_PAIR,
                    ..
                } | Frame::Issue {
                    op: op::SEND_PAIR,
                    ..
                }
            )
        })
        .unwrap()
        + 1;
    std::fs::remove_file(tape).unwrap();
    // Two assemblies retain the same executable. Only the authenticated pin
    // can identify the release after the source host goes away.
    let bytes = std::fs::read(
        Records::read_only(&objects)
            .unwrap()
            .image_path(assembly.digest),
    )
    .unwrap();
    let other = hirsel_core_driver::AssemblyRecord::new(
        hirsel_core_ir::release_recipe::ObjectRef {
            hash: assembly.recipe,
            len: assembly.recipe_len,
        },
        hirsel_core_ids::ContentHash([0; 32]),
        assembly.link_closure,
        assembly.decoded_bytes,
        &bytes,
        true,
    );
    Records::open(&objects)
        .unwrap()
        .put_assembly(
            &other,
            crate::launcher::objects::AssembledArtifact::Executable(&bytes),
        )
        .unwrap();
    assert_eq!(
        invoke(&["tape", "replay", "incident"], 0)["result"]["verdict"]["kind"],
        "Sealed"
    );
    std::fs::write(
        &main,
        source.replace(
            "std.http.copy_bytes(std.http.path(req))",
            "std.http.copy_bytes(string.as_bytes(\"/transfeX\"))",
        ),
    )
    .unwrap();
    let cc = match &options.link {
        Link::Driver(cc) => cc.to_str().unwrap(),
        Link::Installed(_) => unreachable!(),
    };
    let mut args = vec![
        "tape",
        "replay",
        "incident",
        "--candidate",
        "app",
        "--entry",
        std::str::from_utf8(&header.identity).unwrap(),
        "--cc",
        cc,
        "--runtime",
        options.runtime.to_str().unwrap(),
    ];
    args.extend(compile.iter().map(String::as_str));
    let verdict = &invoke(&args, 1)["result"]["verdict"];
    let diverged = serde_json::json!({"kind":"Different","reason":"Arg","unit":"root","record":send.to_string()});
    assert_eq!(verdict, &diverged);
    // The same candidate, built: an image replays to the same first divergence.
    let built = Command::new(&driver)
        .current_dir(work)
        .arg("build")
        .arg(&app)
        .args(&compile)
        .args([
            "--backend",
            "cranelift",
            "--set",
            "build.recording=true",
            "--cc",
            cc,
        ])
        .args([
            "--set",
            "build.root_limit=67108864",
            "--grant",
            "Clock",
            "--grant",
            "Tasks",
        ])
        .args(["--grant", "Stdout", "--grant"])
        .arg("Net=Listen 127.0.0.0/8 0-65535;Listen 127.0.0.1/32 0-65535")
        .arg("--runtime")
        .arg(&options.runtime)
        .args(["-o", "candidate"])
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let replayed = invoke(
        &["tape", "replay", "incident", "--candidate", "candidate"],
        1,
    );
    assert_eq!(replayed["result"]["verdict"], diverged);
    // An image for another target (no recording host is RISC-V) is refused before it runs.
    let foreign = object::write::Object::new(
        object::BinaryFormat::Elf,
        object::Architecture::Riscv64,
        object::Endianness::Little,
    );
    std::fs::write(work.join("foreign"), foreign.write().unwrap()).unwrap();
    assert_eq!(
        invoke(&["tape", "replay", "incident", "--candidate", "foreign"], 2)["result"]["verdict"],
        serde_json::json!({"kind":"Refused","reason":"Mismatch(target)"})
    );

    std::fs::remove_file(objects.join("assemblies").join(other.identity.to_string())).unwrap();
    let mut revision = header.revision;
    revision[0] ^= 1;
    let block = hirsel_tape_format::block(&header.tape_id, 0, 0, &header.encode(revision).unwrap());
    let mut mismatched = raw;
    mismatched[..block.len()].copy_from_slice(&block);
    std::fs::write(work.join("revision.tape"), &mismatched).unwrap();
    assert_eq!(
        invoke(&["tape", "replay", "revision.tape"], 2)["result"]["verdict"],
        serde_json::json!({"kind":"Refused","reason":"revision"})
    );
    *header.arg.last_mut().unwrap() ^= 1;
    let block = hirsel_tape_format::block(
        &header.tape_id,
        0,
        0,
        &header.encode(header.revision).unwrap(),
    );
    mismatched[..block.len()].copy_from_slice(&block);
    std::fs::write(work.join("build.tape"), mismatched).unwrap();
    assert_eq!(
        invoke(&["tape", "replay", "build.tape"], 2)["result"]["verdict"],
        serde_json::json!({"kind":"Refused","reason":"build"})
    );
    let mut damaged = sealed;
    *damaged.last_mut().unwrap() ^= 1;
    std::fs::write(work.join("damaged"), damaged).unwrap();
    assert_eq!(
        invoke(&["tape", "replay", "damaged"], 1)["error"]["code"],
        "tape_unreadable"
    );
}

/// TEL-L2: record with no sink, then compare the independently emitted live
/// records with a sealed replay, ignoring stamps when no sidecar was saved.
#[test]
#[ignore = "explicit native integration target"]
fn telemetry_replay_regenerates_live_records() {
    crate::openat2_required::require();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let driver = root
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let root = root.canonicalize().unwrap();
    let work = tempfile::tempdir().unwrap();
    let app = work.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(
        app.join("main.hirsel"),
        include_str!("../../../core/front/fixtures/recording/telemetry.hirsel"),
    )
    .unwrap();
    let image = work.path().join("program");
    let built = Command::new(&driver)
        .current_dir(work.path())
        .arg("build")
        .arg(&app)
        .args(["--source-core", "--source-std", "--libraries"])
        .arg(root.join("core"))
        .arg("--store")
        .arg(work.path().join("cache"))
        .arg("--runtime")
        .arg(env_record_runtime())
        .args([
            "--backend",
            "cranelift",
            "--set",
            "build.recording=true",
            "--grant",
            "Telemetry",
            "--grant",
            "Stdout",
            "-o",
        ])
        .arg(&image)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let tape = work.path().join("run.tape");
    let input = "recorded argument";
    let recorded = Command::new(&image)
        .arg(input)
        .env_remove(hirsel_core_ids::launch::TELEMETRY_SINK_ENV)
        .env("HIRSEL_RECORD", &tape)
        .output()
        .unwrap();
    assert!(recorded.status.success(), "{recorded:?}");
    assert_eq!(recorded.stdout, b"settled\n");
    assert!(tape.is_file());
    let replay = || {
        let output = Command::new(&driver)
            .args(["tape", "replay", "--telemetry", "--json"])
            .arg(&tape)
            .arg("--candidate")
            .arg(&image)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["result"]["verdict"]["kind"], "Sealed", "{result}");
        result["result"]["telemetry"].as_array().unwrap().clone()
    };
    use hirsel_rt_kernel::telemetry::{self, Config, Mapping, Record};
    use std::os::fd::AsFd;
    let config = Config {
        units: 0,
        tied: 1,
        ring_bytes: 128 * 1024,
        open_spans: 4,
        counters: 0,
        histograms: 10,
    };
    let shared = Mapping::create(config).unwrap();
    let reader = Mapping::open(shared.as_fd(), Some(config)).unwrap();
    let mut live = Command::new(&image);
    live.arg(input).env_remove("HIRSEL_RECORD");
    let _source = crate::tape_cli::telemetry::attach(&mut live, shared.as_fd()).unwrap();
    let live = live.output().unwrap();
    assert!(live.status.success(), "{live:?}");
    assert_eq!(recorded.stdout, live.stdout);
    let sink = reader.region().sink(0).unwrap();
    let mut raw = vec![0; config.ring_bytes as usize];
    let (n, corrupt) = sink.drain_into(&mut raw);
    assert!(!corrupt);
    assert!(sink.is_empty());
    assert_eq!(sink.unreported().dropped, [0, 0]);
    let raw = &raw[..n];
    let mut offset = 0;
    let mut want: Vec<(
        serde_json::Value,
        serde_json::Value,
        serde_json::Value,
        serde_json::Value,
    )> = Vec::new();
    let mut times = Vec::new();
    while offset < raw.len() {
        let (record, size) = telemetry::decode(&raw[offset..]).unwrap();
        offset += size;
        let (kind, name, id, body) = match record {
            Record::Event { name, body, .. } => ("Event", name, None, body),
            Record::Span {
                name,
                id,
                start,
                end,
                body,
            } => {
                times.push((id.to_string(), start.unwrap().to_string(), end.to_string()));
                ("Span", name, Some(id.to_string()), body)
            }
            Record::Loss(loss) => panic!("the live ring lost records: {loss:?}"),
        };
        want.push((
            kind.into(),
            name.into(),
            id.into(),
            hirsel_core_ids::hex::encode(body).into(),
        ));
    }
    let without_stamps = |records: &[serde_json::Value]| -> Vec<_> {
        records
            .iter()
            .map(|r| {
                (
                    r["kind"].clone(),
                    r["name"].clone(),
                    r["id"].clone(),
                    r["body"].clone(),
                )
            })
            .collect()
    };
    assert_eq!(want.len(), 3074);
    assert_eq!(
        times.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(),
        ["29", "17"]
    );
    let fresh = replay();
    assert_eq!(without_stamps(&fresh), want);
    assert!(fresh.iter().all(|r| r["clock"] == "replay"));

    let mut sidecar = crate::tape_cli::telemetry::RING_MAGIC.to_vec();
    // Reverse the spans in the sidecar. A timing join by name or record order
    // would attach the other span's times.
    let spans = 2 * 40;
    sidecar.extend_from_slice(&raw[raw.len() - 40..]);
    sidecar.extend_from_slice(&raw[raw.len() - spans..raw.len() - 40]);
    std::fs::write(crate::tape_cli::telemetry::sidecar(&tape), sidecar).unwrap();
    let timed = replay();
    assert_eq!(without_stamps(&timed), want);
    for (record, (id, start, end)) in timed[3072..].iter().zip(times) {
        assert_eq!(record["id"], id);
        assert_eq!(record["clock"], "recorded");
        assert_eq!(record["start"], start);
        assert_eq!(record["stamp"], end);
    }
}

/// A real Front exchange emits exactly one completed server span, even on refusal
/// or when the client disappears during upload.
#[test]
#[ignore = "explicit native integration target"]
fn http_request_spans_settle_at_the_front() {
    use hirsel_rt_kernel::telemetry::{Config, Mapping, Record};
    use std::os::fd::AsFd;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let driver = root
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let work = tempfile::tempdir().unwrap();
    for engine in ["cranelift", "llvm"] {
        let images = work.path().join(engine);
        let link = Command::new(&driver)
            .current_dir(&root)
            .env("HIRSEL_JOBS", "2")
            .env("HIRSEL_NO_RESIDENT", "1")
            .args([
                "test",
                "core/programs/runner",
                "--libraries",
                "core",
                "--source-core",
                "--source-std",
                "--exact",
                "runner@1/runner/http_request_span_exchange",
                "--backend",
                engine,
                "--link-only",
                "--runtime",
            ])
            .arg(root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap()))
            .arg("-o")
            .arg(&images)
            .output()
            .unwrap();
        assert!(link.status.success(), "{engine}: {link:?}");
        let mut files = std::fs::read_dir(images)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_file());
        let image = files.next().expect("linked span law").path();
        assert!(files.next().is_none());

        let config = Config {
            units: 16,
            tied: 4,
            ring_bytes: 4096,
            open_spans: 16,
            counters: 16,
            histograms: 16,
        };
        let writer = Mapping::create(config).unwrap();
        let reader = Mapping::open(writer.as_fd(), Some(config)).unwrap();
        let mut command = Command::new(image);
        command.env(hirsel_core_ids::launch::TEST_MANIFEST_GRANTS_ENV, "1");
        let _fd = crate::tape_cli::telemetry::attach(&mut command, writer.as_fd()).unwrap();
        let result = command.output().unwrap();
        assert!(result.status.success(), "{engine}: {result:?}");

        let mut spans = Vec::new();
        let region = reader.region();
        for i in 0..region.sinks() {
            let sink = region.sink(i).unwrap();
            assert_eq!(sink.unreported().dropped, [0, 0]);
            sink.drain(|record| {
                if let Record::Span {
                    name,
                    id,
                    start,
                    end,
                    body,
                } = record
                    && name & 0x7fff_ffff == 10
                {
                    assert!(start.is_some_and(|start| start <= end));
                    spans.push((name, id, body.to_vec()));
                }
            });
        }
        assert_eq!(spans.len(), 3, "{engine}: {spans:?}");
        let mut ids = spans.iter().map(|(_, id, _)| *id).collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 3);
        let mut outcomes = Vec::new();
        for (name, id, body) in spans {
            assert_eq!(u64::from_be_bytes(body[16..24].try_into().unwrap()), id);
            assert!(body[..16].iter().any(|byte| *byte != 0));
            assert_eq!(body[33], 2); // Server
            let word = |at| u64::from_le_bytes(body[at..at + 8].try_into().unwrap());
            let status = u16::from_le_bytes(body[64..66].try_into().unwrap());
            assert_eq!(word(40), 0); // First registered route, POST /hook
            assert_eq!(body[66], 2); // POST
            if status == 201 {
                assert_eq!(
                    &body[72..96],
                    &[
                        0x4b, 0xf9, 0x2f, 0x35, 0x77, 0xb3, 0x4d, 0xa6, 0xa3, 0xce, 0x92, 0x9d,
                        0x0e, 0x0e, 0x47, 0x36, 0x00, 0xf0, 0x67, 0xaa, 0x0b, 0xa9, 0x02, 0xb7,
                    ]
                );
                assert_ne!(&body[..16], &body[72..88]);
            }
            outcomes.push((
                status,
                name >> 31,
                word(48),
                word(56),
                body[67],
                body[68],
                body[69],
            ));
        }
        outcomes.sort_unstable();
        assert_eq!(
            outcomes,
            [
                (0, 1, 0, 0, 0, 0, 1),
                (201, 0, 10, 3, 1, 9, 0),
                (415, 1, 1, 0, 1, 9, 0)
            ],
            "{engine}"
        );
    }
}

/// TEL-L11 extends recording's durable-byte differential. The exporter drains
/// the first completed span while the host is still waiting to checkpoint.
#[test]
#[ignore = "explicit native integration target"]
fn telemetry_export_preserves_journal_and_checkpoint_bytes() {
    use hirsel_rt_kernel::telemetry::{Config, Mapping, Record};
    use std::{
        io::{BufRead, BufReader, Write},
        os::fd::AsFd,
        process::Stdio,
    };

    crate::openat2_required::require();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let driver = root
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let work = tempfile::tempdir().unwrap();
    let app = work.path().join("app");
    std::fs::create_dir(&app).unwrap();
    for member in ["store", "claim_rule"] {
        let copy = work.path().join(member);
        std::fs::create_dir(&copy).unwrap();
        for entry in std::fs::read_dir(root.join("core/programs").join(member)).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                std::fs::copy(entry.path(), copy.join(entry.file_name())).unwrap();
            }
        }
    }
    std::fs::write(
        work.path().join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["app", "store", "claim_rule"])"#,
    )
    .unwrap();
    std::fs::write(
        app.join("main.hirsel"),
        include_str!("../../../core/front/fixtures/recording/telemetry-persistence.hirsel"),
    )
    .unwrap();
    std::fs::write(app.join("hirsel.hcfg"), r#"pkg_v1.Package(
        name: "local/telemetry_persistence", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [("main.hirsel", "main")], dependencies: [
            ("std", Toolchain(package: "std", major: 1, authority: [])),
            ("store", Path(package: "store", major: 1, path: "../store", authority: [Dir, Clock, Random, Tasks, Telemetry])),
        ],
    )"#).unwrap();
    let disk = work.path().join("disk");
    std::fs::create_dir(&disk).unwrap();
    let image = work.path().join("program");
    let built = Command::new(&driver)
        .current_dir(work.path())
        .arg("build")
        .arg(&app)
        .args(["--source-core", "--source-std", "--libraries"])
        .arg(root.join("core"))
        .arg("--store")
        .arg(work.path().join("cache"))
        .arg("--runtime")
        .arg(env_record_runtime())
        .args([
            "--backend",
            "cranelift",
            "--set",
            "build.recording=true",
            "--set",
            "build.root_limit=536870912",
            "--grant",
            "Telemetry",
            "--grant",
            "Tasks",
            "--grant",
            "Stdin",
            "--grant",
            "Stdout",
            "--dir",
        ])
        .arg(&disk)
        .arg("-o")
        .arg(&image)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");

    let files = || -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(&disk)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter_map(|entry| {
                let name = entry.file_name().into_string().unwrap();
                (name == "MANIFEST.a"
                    || name == "MANIFEST.b"
                    || name.starts_with("j-")
                    || name.starts_with("p-"))
                .then(|| (name, std::fs::read(entry.path()).unwrap()))
            })
            .collect()
    };
    let config = Config {
        units: 8,
        tied: 1,
        ring_bytes: 4096,
        open_spans: 8,
        counters: 10,
        histograms: 10,
    };
    let shared = Mapping::create(config).unwrap();
    let reader = Mapping::open(shared.as_fd(), Some(config)).unwrap();
    let run = |tape: Option<&Path>, exporting: bool| {
        let mut command = Command::new(&image);
        command
            .env_remove("HIRSEL_RECORD")
            .env_remove(hirsel_core_ids::launch::TELEMETRY_SINK_ENV)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(tape) = tape {
            command.env("HIRSEL_RECORD", tape);
        }
        let _source = exporting
            .then(|| crate::tape_cli::telemetry::attach(&mut command, shared.as_fd()).unwrap());
        let mut guest = command.spawn().unwrap();
        let mut stdout = BufReader::new(guest.stdout.take().unwrap());
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        assert_eq!(line, "committed\n");
        let before = files();
        assert!(before.iter().any(|(name, bytes)| {
            name.starts_with("j-")
                && bytes
                    .windows(b"telemetry-persistence-law".len())
                    .any(|w| w == b"telemetry-persistence-law")
        }));
        if exporting {
            let mut closed = Vec::new();
            let region = reader.region();
            assert!(region.writer_attached());
            for i in 0..region.sinks() {
                region.sink(i).unwrap().drain(|record| {
                    if let Record::Span {
                        name,
                        id,
                        start: Some(start),
                        end,
                        body,
                    } = record
                    {
                        // Native record fields are laid out by alignment. The first call
                        // commits version 2 on attempt 1 after the schema commit.
                        let version = u64::from_le_bytes(body[..8].try_into().unwrap());
                        let attempt = u32::from_le_bytes(body[8..12].try_into().unwrap());
                        closed.push((name, id, end >= start, version, attempt, body[12]));
                    }
                });
            }
            assert_eq!(
                closed.len(),
                1,
                "the first Store attempt must reach the exporter"
            );
            let (name, id, timed, version, attempt, result) = closed[0];
            assert_eq!((name, timed, version, attempt, result), (1, true, 2, 1, 0));
            assert_ne!(id, 0);
        }
        guest.stdin.take().unwrap().write_all(b"c").unwrap();
        line.clear();
        stdout.read_line(&mut line).unwrap();
        assert_eq!(line, "checkpointed\n");
        assert!(guest.wait().unwrap().success());
        let after = files();
        assert_ne!(before["MANIFEST.a"], after["MANIFEST.a"]);
        assert!(
            after
                .iter()
                .any(|(name, bytes)| name.starts_with("p-") && !bytes.is_empty())
        );
        std::fs::remove_dir_all(&disk).unwrap();
        std::fs::create_dir(&disk).unwrap();
        (before, after)
    };
    let plain = run(None, false);
    let tape = work.path().join("without-sink.tape");
    let recorded = run(Some(&tape), false);
    let exporting_tape = work.path().join("exporting.tape");
    let exporting = run(Some(&exporting_tape), true);
    assert!(tape.is_file() && exporting_tape.is_file());
    assert_eq!(plain, recorded);
    assert_eq!(recorded, exporting);
}
