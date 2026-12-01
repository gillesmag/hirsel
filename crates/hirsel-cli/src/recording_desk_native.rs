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
        .put_assembly(&assembly, &std::fs::read(&built.executable).unwrap(), None)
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
        assembly.recipe,
        hirsel_core_ids::ContentHash([0; 32]),
        assembly.link_closure,
        &bytes,
        true,
    );
    Records::open(&objects)
        .unwrap()
        .put_assembly(&other, &bytes, None)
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
        "TapeUnreadable"
    );
}
