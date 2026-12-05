use super::{
    PACKAGE_W, PACKAGE_X, PACKAGE_Y, PACKAGE_Y_SOURCE, PackageLaw, package_bundle, package_entry,
    peak_kib, peak_rss,
};
use crate::package_add::{Checkpoint, run_at};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::process::{Command, Output};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// `text` with every whitespace run and every trailing comma before a closing bracket removed:
/// equal for two layouts of one data value, since the formatter adds that comma only when it
/// breaks the group over lines.
fn compact(text: &str) -> String {
    let joined: String = text.split_whitespace().collect();
    let mut out = String::with_capacity(joined.len());
    let mut chars = joined.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ',' && matches!(chars.peek(), Some(')' | ']' | '}')) {
            continue;
        }
        out.push(c);
    }
    out
}

/// What `hirsel fmt --data` writes for `text`: the oracle for every manifest `add` and `update`
/// write.
fn fmt_data(text: &str) -> String {
    use hirsel_core_syntax::{ParseMode, Symbols, format_verified, parse_bytes};
    let mut symbols = Symbols::default();
    let parsed = parse_bytes(text.as_bytes(), ParseMode::Data, &mut symbols);
    format_verified(&parsed, ParseMode::Data, &mut symbols)
        .unwrap()
        .unwrap_or_else(|| panic!("{text} is not data"))
}

fn add(law: &PackageLaw, dir: &str, args: &[&str]) -> Command {
    invocation_command(law, dir, "add", args)
}

fn invocation_command(law: &PackageLaw, dir: &str, command: &str, args: &[&str]) -> Command {
    let mut arguments = vec![command.to_owned()];
    arguments.extend(args.iter().map(|arg| (*arg).to_owned()));
    arguments.extend([
        "--package-store".into(),
        law.path("packages").display().to_string(),
    ]);
    let mut command =
        hirsel_native_fixtures::process::tape_request_command(&arguments, &law.path(dir));
    command.env("XDG_CACHE_HOME", law.path("cache"));
    command
}

fn result(output: Output) -> (Option<i32>, String, String) {
    let each = |bytes: &[u8]| {
        let string = String::from_utf8_lossy(bytes);
        string
            .split_once(hirsel_native_fixtures::process::CHILD_MARK)
            .unwrap_or_else(|| panic!("request child did not start: {output:?}"))
            .1
            .to_owned()
    };
    (
        output.status.code(),
        each(&output.stdout),
        each(&output.stderr),
    )
}

fn invoke(law: &PackageLaw, dir: &str, args: &[&str]) -> (Option<i32>, String, String) {
    result(add(law, dir, args).output().unwrap())
}

fn direct(law: &PackageLaw, source: &str) -> hirsel_cli_args::Request<hirsel_cli_args::AddOption> {
    let args = [
        "add",
        source,
        "--package-store",
        law.path("packages").to_str().unwrap(),
    ]
    .map(str::to_owned);
    let hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Add(invocation)) =
        hirsel_cli_args::parse(args.into_iter()).unwrap()
    else {
        panic!("expected an add invocation")
    };
    invocation
}

fn copy(law: &PackageLaw, from: &str, to: &str) {
    law.write(to, fs::read(law.path(from)).unwrap());
}

fn wrap(law: &PackageLaw, out: &str) {
    fs::create_dir_all(law.path(out).parent().unwrap()).unwrap();
    law.library("wrap", "fixture.test/wrap", "1.0.0", "pub fn one() -> u64 { 1u64 }\n",
        &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"jx.hpkg\"), authority: []))],"));
    copy(law, "vendor/jx.hpkg", "wrap/jx.hpkg");
    assert_eq!(
        law.fixture("wrap", out),
        format!("fixture.test/wrap@1 1.0.0 {PACKAGE_W}\nfixture.test/json@1 1.0.0 {PACKAGE_X}\n")
    );
}

fn refusal_keeps_workspace_and_checks_full_closure() {
    let law = PackageLaw::new();
    law.fixture_json();
    wrap(&law, "work/app/wrap.hpkg");
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"a\"])\n",
    );
    copy(&law, "vendor/jy.hpkg", "work/a/jy.hpkg");
    law.library("work/a", "local/a", "1.0.0", "pub fn one() -> u64 { 1u64 }\n",
        &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_Y}\", locator: Archive(\"jy.hpkg\"), authority: []))],"));
    law.app(
        "work/app",
        "dependencies: [(\"a\", Path(package: \"local/a\", major: 1, path: \"../a\", authority: []))],",
    );
    PackageLaw::pass(law.run(&["lock", "work/app"]));
    let manifests = [
        "work/hirsel.hcfg",
        "work/app/hirsel.hcfg",
        "work/a/hirsel.hcfg",
        "work/hirsel.lock",
    ]
    .map(|path| (law.path(path), fs::read(law.path(path)).unwrap()));
    let compare = || {
        for (path, bytes) in &manifests {
            assert_eq!(&fs::read(path).unwrap(), bytes, "{}", path.display());
        }
    };

    let x = law.encoded(PACKAGE_X);
    let w = law.encoded(PACKAGE_W);
    let y = law.encoded(PACKAGE_Y);
    let corrupt = &x[..x.len() - 1];
    let mut wrong_kind = package_bundle(&[&w, &x]);
    wrong_kind[43] = 2;
    for (bundle, message) in [
        (package_bundle(&[&w, corrupt]), "truncated"),
        (package_bundle(&[&w]), "lacks"),
        (package_bundle(&[&w, &x, &y]), "nothing in it binds"),
        (wrong_kind, "Unsupported(closure kind 2)"),
        (
            b"HIRSCLOS\x02".to_vec(),
            "Unsupported(closure bundle version)",
        ),
    ] {
        law.write("work/app/bad.hpkg", bundle);
        let (status, _, stderr) = invoke(&law, "work/app", &["bad.hpkg"]);
        assert_eq!(status, Some(2), "{stderr}");
        assert!(stderr.contains(message), "{stderr}");
        compare();
        assert_eq!(fs::read_dir(law.path("packages")).unwrap().count(), 1);
    }

    let (status, _, stderr) = invoke(&law, "work/app", &["wrap.hpkg"]);
    assert_eq!(status, Some(2), "{stderr}");
    for text in ["bound to more than one root", PACKAGE_X, PACKAGE_Y] {
        assert!(stderr.contains(text), "{stderr}");
    }
    compare();

    let law = PackageLaw::new();
    law.fixture_json();
    wrap(&law, "app/wrap.hpkg");
    law.app("app", "");
    // Entries are admitted in root order. Blocking the later one leaves the earlier one
    // admitted, and section 7 requires it whole.
    let (whole, blocked) = if PACKAGE_W < PACKAGE_X {
        (PACKAGE_W, PACKAGE_X)
    } else {
        (PACKAGE_X, PACKAGE_W)
    };
    fs::create_dir_all(law.path(&package_entry("packages", blocked))).unwrap();
    let manifest = fs::read(law.path("app/hirsel.hcfg")).unwrap();
    let (status, _, stderr) = invoke(&law, "app", &["wrap.hpkg"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(stderr.contains("cache: partial"), "{stderr}");
    assert_eq!(
        fs::read(law.path(&package_entry("packages", whole))).unwrap(),
        law.encoded(whole)
    );
    assert_eq!(fs::read(law.path("app/hirsel.hcfg")).unwrap(), manifest);
    assert!(!law.path("app/hirsel.lock").exists());
}

fn archive_capture_and_offline_build() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"apps/ui\"])\n",
    );
    law.app(
        "work/apps/ui",
        "// Dependencies\ndependencies: [\n    // Standard library\n    (\"std\", Toolchain(package: \"std\", major: 1, authority: [])), // keep\n],",
    );
    copy(&law, "vendor/jx.hpkg", "work/vendor/pkg.hpkg");
    copy(&law, "vendor/jy.hpkg", "work/vendor/replacement.hpkg");
    let cwd = law.path("work/apps/ui");
    let manifest = cwd.join("hirsel.hcfg");
    let before = fs::read_to_string(&manifest).unwrap();
    let validate_unchanged = || {
        assert_eq!(fs::read_to_string(&manifest).unwrap(), before);
        assert!(!law.path("work/hirsel.lock").exists());
    };
    for flag in ["--locked", "--frozen"] {
        PackageLaw::refuse(
            invoke(&law, "work/apps/ui", &["../../vendor/pkg.hpkg", flag]),
            &format!("hirsel.hcfg needs to be updated but {flag} was passed"),
        );
        validate_unchanged();
    }
    let json = PackageLaw::pass(invoke(
        &law,
        "work/apps/ui",
        &["../../vendor/pkg.hpkg", "--plan", "--json"],
    ));
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["result"]["change"], "added");
    assert_eq!(json["result"]["evidence"]["root"], PACKAGE_X);
    assert_eq!(json["contract"], "plan");
    assert_eq!(json["result"]["committed"], serde_json::json!([]));
    validate_unchanged();
    fs::remove_file(law.path(&package_entry("packages", PACKAGE_X))).unwrap();

    let status = run_at(
        hirsel_compiler_id::IDENTITY,
        direct(&law, "../../vendor/pkg.hpkg"),
        &cwd,
        |point| {
            if point == Checkpoint::ArchiveCaptured {
                fs::rename(
                    law.path("work/vendor/replacement.hpkg"),
                    law.path("work/vendor/pkg.hpkg"),
                )
                .unwrap();
            }
        },
    )
    .unwrap();
    assert_eq!(status, 0);
    assert_eq!(
        fs::read(law.path(&package_entry("packages", PACKAGE_X))).unwrap(),
        law.encoded(PACKAGE_X)
    );
    assert!(!law.path(&package_entry("packages", PACKAGE_Y)).exists());
    // FORMAT: the edit, hand-placed by the editing rule, in `hirsel fmt --data`'s layout with
    // every comment kept. bug: `add` writes its row on one line or drops a comment.
    let expected = fmt_data(&before.replace("// Standard library", &format!(
        "(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"../../vendor/pkg.hpkg\"), authority: [])),\n    // Standard library"
    )));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), expected);
    PackageLaw::pass(law.run(&["build", "work/apps/ui", "--frozen"]));
    copy(&law, "vendor/jx.hpkg", "work/vendor/pkg.hpkg");
    PackageLaw::pass(law.with_store(&["fetch", "work/apps/ui", "--locked"], "cold-store"));
    PackageLaw::pass(law.with_store(&["build", "work/apps/ui", "--frozen"], "cold-store"));
    assert_eq!(
        fs::read(law.path(&package_entry("cold-store", PACKAGE_X))).unwrap(),
        law.encoded(PACKAGE_X)
    );

    let error = run_at(
        hirsel_compiler_id::IDENTITY,
        direct(&law, "../../vendor/pkg.hpkg"),
        &cwd,
        |point| {
            if point == Checkpoint::ArchiveCaptured {
                fs::write(&manifest, format!("{before}\n// edit while add runs\n")).unwrap();
            }
        },
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("changed while hirsel add ran"),
        "{error}"
    );
    assert_eq!(
        fs::read_to_string(&manifest).unwrap(),
        format!("{before}\n// edit while add runs\n")
    );
}

fn headers(stream: &mut impl BufRead) -> String {
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();
    let request = line.clone();
    while line != "\r\n" && !line.is_empty() {
        line.clear();
        stream.read_line(&mut line).unwrap();
    }
    request
}

enum Response {
    Archive(Vec<u8>),
    Oversize,
}

fn https(
    law: &PackageLaw,
    responses: Vec<Response>,
    commands: impl FnOnce(&str, &dyn Fn(&[&str]) -> Command),
) {
    use rustls::{
        ServerConfig, ServerConnection, StreamOwned,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    };
    const CA: &[u8] = include_bytes!("../../../hirsel-core-rt/testdata/tls/ca.pem");
    const LEAF: &[u8] = include_bytes!("../../../hirsel-core-rt/testdata/tls/alpha.pem");
    const KEY: &[u8] = include_bytes!("../../../hirsel-core-rt/testdata/tls/alpha.key.pem");
    law.write("ca.pem", CA);
    let config = Arc::new(
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(LEAF).unwrap()],
                PrivateKeyDer::from_pem_slice(KEY).unwrap(),
            )
            .unwrap(),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let total = responses.len();
    let (done, finished) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let mut count = 0;
        let mut responses = responses.into_iter();
        loop {
            let socket = match listener.accept() {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if finished.recv_timeout(Duration::from_millis(5))
                        != Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                    continue;
                }
                Err(error) => panic!("{error}"),
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(15)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(15)))
                .unwrap();
            let mut socket = BufReader::new(socket);
            assert_eq!(headers(&mut socket), "CONNECT alpha.test:443 HTTP/1.1\r\n");
            let socket = socket.get_mut();
            socket
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .unwrap();
            let mut tls = BufReader::new(StreamOwned::new(
                ServerConnection::new(config.clone()).unwrap(),
                socket,
            ));
            assert_eq!(headers(&mut tls), "GET /package.hpkg HTTP/1.1\r\n");
            count += 1;
            let tls = tls.get_mut();
            match responses
                .next()
                .unwrap_or_else(|| panic!("unexpected GET {count}"))
            {
                Response::Archive(bytes) => {
                    write!(
                        tls,
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                        bytes.len()
                    )
                    .unwrap();
                    tls.write_all(&bytes).unwrap();
                }
                Response::Oversize => {
                    tls.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
                    let chunks = hirsel_pkg::package_content::ARCHIVE_LIMIT / 65536 + 1;
                    let mut bytes = [0; 65536];
                    bytes[..10].copy_from_slice(b"HIRSCLOS\x01\x06");
                    bytes[42..44].copy_from_slice(&[1, 6]);
                    // One frame of 512 MiB plus its bundle framing exceeds the body cap.
                    bytes[76..81].copy_from_slice(&[0x80, 0x80, 0x80, 0x80, 2]);
                    for _ in 0..chunks {
                        if tls
                            .write_all(b"10000\r\n")
                            .and_then(|_| tls.write_all(&bytes))
                            .and_then(|_| tls.write_all(b"\r\n"))
                            .is_err()
                        {
                            break;
                        }
                    }
                    let _ = tls.write_all(b"0\r\n\r\n");
                }
            }
            let _ = tls.flush();
        }
        count
    });
    let url = "https://alpha.test/package.hpkg";
    commands(url, &|args| {
        let mut command = invocation_command(law, "app", args[0], &args[1..]);
        command
            .env("ALL_PROXY", &proxy)
            .env("NO_PROXY", "")
            .env_remove("no_proxy")
            .env("SSL_CERT_FILE", law.path("ca.pem"))
            .env_remove("SSL_CERT_DIR");
        command
    });
    done.send(()).unwrap();
    assert_eq!(server.join().unwrap(), total);
}

fn url_capture_pins_and_caps() {
    let law = PackageLaw::new();
    law.fixture_json();
    wrap(&law, "wrap.hpkg");
    law.app("app", "");
    let manifest = fs::read(law.path("app/hirsel.hcfg")).unwrap();
    let from = |path| Response::Archive(fs::read(law.path(path)).unwrap());
    https(
        &law,
        vec![
            from("vendor/jy.hpkg"),
            from("vendor/jx.hpkg"),
            from("wrap.hpkg"),
            from("vendor/jy.hpkg"),
            from("vendor/jy.hpkg"),
            Response::Oversize,
        ],
        |url, command| {
            let call = |args: &[&str]| {
                let mut add = vec!["add", url, "--json"];
                add.extend_from_slice(args);
                result(command(&add).output().unwrap())
            };
            let update = || result(command(&["update", "json", "--json"]).output().unwrap());
            let (status, output, stderr) = call(&["--root", PACKAGE_X]);
            assert_eq!(status, Some(2), "{stderr}");
            assert!(
                output.contains("fetched root differs from --root"),
                "{output}"
            );
            assert_eq!(fs::read(law.path("app/hirsel.hcfg")).unwrap(), manifest);
            law.empty_store();

            let output = PackageLaw::pass(call(&["--root", PACKAGE_X]));
            let json: serde_json::Value = serde_json::from_str(&output).unwrap();
            assert_eq!(json["result"]["evidence"]["source"], format!("url:{url}"));
            assert_eq!(
                json["result"]["evidence"]["closure"][0],
                serde_json::json!({"id":"fixture.test/json@1","root":PACKAGE_X,"new":true})
            );
            let before = fs::read(law.path("app/hirsel.hcfg")).unwrap();
            let lock = fs::read(law.path("app/hirsel.lock")).unwrap();
            for _ in 0..2 {
                let (status, output, stderr) = call(&[]);
                assert_eq!(status, Some(2), "{stderr}");
                assert!(output.contains("already bound to another root"), "{output}");
                assert_eq!(fs::read(law.path("app/hirsel.hcfg")).unwrap(), before);
                assert_eq!(fs::read(law.path("app/hirsel.lock")).unwrap(), lock);
                assert_eq!(fs::read_dir(law.path("packages")).unwrap().count(), 1);
            }
            PackageLaw::pass(update());
            let after = fs::read(law.path("app/hirsel.hcfg")).unwrap();
            assert!(String::from_utf8_lossy(&after).contains(PACKAGE_Y));
            let entries = fs::read_dir(law.path("packages")).unwrap().count();
            let (status, output, stderr) = update();
            assert_eq!(status, Some(2), "{stderr}");
            assert!(output.contains("over the limit"), "{output}");
            assert_eq!(fs::read(law.path("app/hirsel.hcfg")).unwrap(), after);
            assert_eq!(fs::read_dir(law.path("packages")).unwrap().count(), entries);
        },
    );
}

const CRASH_SELECT: &str = "HIRSEL_S6_ADD_CRASH_ARCHIVE";
const RSS_SELECT: &str = "HIRSEL_S6_ADD_RSS_ARCHIVE";

#[test]
fn s6_add_interrupted_child() {
    let Ok(source) = std::env::var(CRASH_SELECT) else {
        return;
    };
    let cwd = std::env::current_dir().unwrap();
    let args = ["add", &source, "--package-store", "../packages"].map(str::to_owned);
    let hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Add(invocation)) =
        hirsel_cli_args::parse(args.into_iter()).unwrap()
    else {
        panic!("expected an add invocation")
    };
    run_at(hirsel_compiler_id::IDENTITY, invocation, &cwd, |point| {
        if point == Checkpoint::ManifestCommitted {
            std::process::exit(44);
        }
    })
    .unwrap();
    panic!("the test child did not reach the manifest publication point");
}

#[test]
fn s6_add_memory_child() {
    let Ok(source) = std::env::var(RSS_SELECT) else {
        return;
    };
    let cwd = std::env::current_dir().unwrap();
    let args = ["add", &source, "--package-store", "../packages", "--plan"].map(str::to_owned);
    let hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Add(invocation)) =
        hirsel_cli_args::parse(args.into_iter()).unwrap()
    else {
        panic!("expected an add invocation")
    };
    assert_eq!(
        run_at(hirsel_compiler_id::IDENTITY, invocation, &cwd, |_| {}).unwrap(),
        0
    );
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the supplied rusage when it succeeds.
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
        0
    );
    let peak_kib = peak_kib(&unsafe { usage.assume_init() });
    eprintln!("peak RSS {peak_kib} KiB");
    assert!(peak_kib < 2 * 1024 * 1024, "peak RSS {peak_kib} KiB");
}

fn number(mut number: usize, output: &mut Vec<u8>) {
    while number >= 128 {
        output.push(((number % 128) | 128) as u8);
        number /= 128;
    }
    output.push(number as u8);
}

fn wire_text(field: &str, output: &mut Vec<u8>) {
    number(field.len(), output);
    output.extend_from_slice(field.as_bytes());
}

fn archive_memory_limits() {
    use sha2::{Digest, Sha256};

    /// `C` v4 (packages.md section 1) up to the one file's bytes: minimum 0.4.4, version 1.0.0, each child
    /// bound exactly (tag 1) under its short name, one file `source.hirsel` of module `source`.
    fn prefix(name: &str, bindings: &[(String, [u8; 32], Vec<u8>)], len: usize) -> Vec<u8> {
        let mut bytes = vec![5, 0, 4, 4];
        wire_text(&format!("fixture.test/{name}"), &mut bytes);
        bytes.extend_from_slice(&[1, 0, 0]);
        wire_text("", &mut bytes);
        wire_text("charge-v1", &mut bytes);
        number(bindings.len(), &mut bytes);
        for (child, root, _) in bindings {
            wire_text(child, &mut bytes);
            wire_text(&format!("fixture.test/{child}"), &mut bytes);
            bytes.extend_from_slice(&[1, 1]);
            bytes.extend_from_slice(root);
        }
        bytes.push(1);
        wire_text("source.hirsel", &mut bytes);
        bytes.push(1);
        wire_text("source", &mut bytes);
        number(len, &mut bytes);
        bytes
    }

    for (packages, len) in [(8, (64 << 20) - 1024), (4096, 3)] {
        let law = PackageLaw::new();
        law.app("app", "");
        let payload = vec![b' '; len];
        let hash_part = |part: &[u8]| {
            let mut hash = Sha256::new();
            let domain = b"hirsel.library-root.v1";
            hash.update((domain.len() as u64).to_le_bytes());
            hash.update(domain);
            hash.update(((part.len() + len + 1) as u64).to_le_bytes());
            hash.update(part);
            hash.update(&payload);
            hash.update([0]);
            <[u8; 32]>::from(hash.finalize())
        };
        let mut children = Vec::new();
        for index in 1..packages {
            let name = format!("child{index:04}");
            let part = prefix(&name, &[], len);
            children.push((name, hash_part(&part), part));
        }
        let head = prefix("library", &children, len);
        let root = hash_part(&head);
        children.push(("library".into(), root, head));
        children.sort_by_key(|(_, root, _)| *root);
        let mut archive = fs::File::create(law.path("app/memory.hpkg")).unwrap();
        let mut header = b"HIRSCLOS\x01\x06".to_vec();
        header.extend_from_slice(&root);
        number(packages, &mut header);
        archive.write_all(&header).unwrap();
        let mut encoder = zstd_safe::CCtx::create();
        encoder
            .set_parameter(zstd_safe::CParameter::WindowLog(23))
            .unwrap();
        let mut content = Vec::new();
        let mut frame = Vec::new();
        for (_, key, part) in &children {
            content.clear();
            content.extend_from_slice(part);
            content.extend_from_slice(&payload);
            content.push(0);
            frame.clear();
            frame.reserve(zstd_safe::compress_bound(content.len()));
            encoder.compress2(&mut frame, &content).unwrap();
            header.clear();
            header.push(6);
            header.extend_from_slice(key);
            number(frame.len(), &mut header);
            archive.write_all(&header).unwrap();
            archive.write_all(&frame).unwrap();
        }
        drop(content);
        drop(frame);
        drop(encoder);
        drop(archive);
        drop(payload);
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native::tests::package_add_laws::s6_add_memory_child",
                "--nocapture",
            ])
            .env(RSS_SELECT, "memory.hpkg")
            .current_dir(law.path("app"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        eprintln!(
            "{packages} entries: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        assert_eq!(
            fs::read_dir(law.path("packages"))
                .unwrap()
                .map(|shard| fs::read_dir(shard.unwrap().path()).unwrap().count())
                .sum::<usize>(),
            packages
        );
        assert!(!law.path("app/hirsel.lock").exists());
    }
}

fn crash_repair_and_concurrent_adds() {
    let law = PackageLaw::new();
    law.fixture_json();
    wrap(&law, "app/wrap.hpkg");
    copy(&law, "vendor/jx.hpkg", "app/jx.hpkg");
    law.app("app", "");
    PackageLaw::pass(law.run(&["lock", "app"]));
    let before = fs::read(law.path("app/hirsel.lock")).unwrap();
    let crash = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "native::tests::package_add_laws::s6_add_interrupted_child",
        ])
        .env(CRASH_SELECT, "jx.hpkg")
        .current_dir(law.path("app"))
        .output()
        .unwrap();
    assert_eq!(crash.status.code(), Some(44), "{crash:?}");
    assert_eq!(fs::read(law.path("app/hirsel.lock")).unwrap(), before);
    assert!(
        fs::read_to_string(law.path("app/hirsel.hcfg"))
            .unwrap()
            .contains(PACKAGE_X)
    );
    let stale = law.run(&["lock", "app", "--locked"]);
    assert_eq!(stale.0, Some(2), "{stale:?}");
    assert!(stale.2.contains("stale under --locked"));
    let repair = PackageLaw::pass(invoke(&law, "app", &["jx.hpkg", "--json"]));
    let repair: serde_json::Value = serde_json::from_str(&repair).unwrap();
    assert_eq!(repair["result"]["change"], "unchanged");
    assert_eq!(
        repair["result"]["committed"],
        serde_json::json!(["hirsel.lock"])
    );
    PackageLaw::pass(law.run(&["lock", "app", "--locked"]));

    law.app("app", "");
    let mut first = add(&law, "app", &["jx.hpkg"]);
    let mut second = add(&law, "app", &["wrap.hpkg"]);
    for command in [&mut first, &mut second] {
        command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
    }
    let first = first.spawn().unwrap();
    let second = second.spawn().unwrap();
    for child in [first, second] {
        PackageLaw::pass(result(child.wait_with_output().unwrap()));
    }
    let manifest = fs::read_to_string(law.path("app/hirsel.hcfg")).unwrap();
    assert!(
        manifest.contains(PACKAGE_X) && manifest.contains(PACKAGE_W),
        "{manifest}"
    );
    PackageLaw::pass(law.run(&["lock", "app", "--locked"]));
}

fn store_source_and_post_commit_failure() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.app("app", "");
    let (status, _, error) = invoke(&law, "app", &[PACKAGE_X]);
    assert_eq!(status, Some(2), "{error}");
    assert!(
        error.contains("root is not in the package store"),
        "{error}"
    );
    law.write(
        &package_entry("packages", PACKAGE_X),
        law.encoded(PACKAGE_X),
    );
    PackageLaw::refuse(
        invoke(&law, "app", &[PACKAGE_X, "--root", PACKAGE_X]),
        "--root applies to a fetched source: an https:// URL, a .hpkg archive, or a git+https://, git+file://, PATH@COMMIT or github: source; a sha256: source already names its root",
    );
    assert_eq!(
        run_at(
            hirsel_compiler_id::IDENTITY,
            direct(&law, PACKAGE_X),
            &law.path("app"),
            |point| {
                if point == Checkpoint::ManifestCommitted {
                    fs::create_dir(law.path("app/hirsel.lock")).unwrap();
                }
            }
        )
        .unwrap(),
        1
    );
    let manifest = fs::read_to_string(law.path("app/hirsel.hcfg")).unwrap();
    assert!(
        holds(
            &manifest,
            &format!(
                "(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Store, authority: []))"
            )
        ),
        "{manifest}"
    );
    fs::remove_dir(law.path("app/hirsel.lock")).unwrap();
    let repair = PackageLaw::pass(invoke(&law, "app", &[PACKAGE_X, "--json"]));
    let repair: serde_json::Value = serde_json::from_str(&repair).unwrap();
    assert_eq!(repair["result"]["evidence"]["source"], "store");
    assert_eq!(repair["result"]["change"], "unchanged");
    PackageLaw::pass(law.run(&["lock", "app", "--locked"]));
}

/// L29 (S9): a toolchain name and a member directory, fetched from nowhere, each write the
/// binding the next `--frozen` build accepts. The app uses both, so the build cannot pass on
/// a missing or wrong binding; the path is spelled from the declaring manifest, not the cwd.
fn forms_that_fetch_nothing() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"apps/ui\", \"libs/a\"])\n",
    );
    law.library(
        "work/libs/a",
        "local/a",
        "1.0.0",
        "pub fn one() -> u64 { 1u64 }\n",
        "",
    );
    law.write(
        "work/vendor/hirsel.hcfg",
        "pkg_v1.Package(name: \"fixture.test/v\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [], dependencies: [])\n",
    );
    law.app("work/apps/ui", "dependencies: [],");
    law.write(
        "work/apps/ui/main.hirsel",
        "pub fn main() -> Result[(), Exit] {\n    let _ = std.argon2.recommended()\n    let _ = a.one()\n    Ok(())\n}\n",
    );
    fs::create_dir(law.path("work/apps/ui/sub")).unwrap();
    let manifest = law.path("work/apps/ui/hirsel.hcfg");
    let before = fs::read_to_string(&manifest).unwrap();
    let same = || assert_eq!(fs::read_to_string(&manifest).unwrap(), before);

    let compiler = hirsel_native_fixtures::process::harness();
    let searched = hirsel_core_driver::installation::registration_paths(&compiler)
        .map(|path| path.parent().unwrap().display().to_string())
        .collect::<Vec<_>>()
        .join(" or ");
    let installer = hirsel_distribution::STANDALONE_INSTALLER;
    PackageLaw::refuse(
        invoke(&law, "work/apps/ui", &["std@2"]),
        &format!(
            "no toolchain supplier for std@2 in {searched}. Install the Hirsel toolchain with `{installer}`."
        ),
    );
    PackageLaw::refuse(
        invoke(&law, "work/apps/ui", &["std@1", "--root", PACKAGE_X]),
        "--root applies to a fetched source: an https:// URL, a .hpkg archive, or a git+https://, git+file://, PATH@COMMIT or github: source; a toolchain package or member fetches nothing",
    );
    PackageLaw::refuse(
        invoke(&law, "work/apps/ui", &["../../vendor"]),
        &format!(
            "../../vendor is not a member of this workspace\n{}",
            hirsel_cli_args::ADD_SOURCES.trim_end()
        ),
    );
    same();

    PackageLaw::pass(invoke(&law, "work/apps/ui", &["std@1"]));
    PackageLaw::pass(invoke(&law, "work/apps/ui/sub", &["../../../libs/a"]));
    let expected = fmt_data(&before.replace(
        "dependencies: [],",
        "dependencies: [(\"a\", Path(package: \"local/a\", major: 1, path: \"../../libs/a\", authority: [])), (\"std\", Toolchain(package: \"std\", major: 1, authority: []))],",
    ));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), expected);
    let again: serde_json::Value = serde_json::from_str(&PackageLaw::pass(invoke(
        &law,
        "work/apps/ui",
        &["../../libs/a", "--json"],
    )))
    .unwrap();
    assert_eq!(again["result"]["change"], "unchanged");
    assert_eq!(again["result"]["evidence"]["source"], "member:libs/a");
    assert_eq!(again["result"]["evidence"]["root"], serde_json::Value::Null);
    PackageLaw::pass(law.run(&["build", "work/apps/ui", "--frozen"]));
}

/// The view of `app/hirsel.lock` a power cut leaves right after `hirsel lock`
/// returns. An entry update is durable only once its directory is synced,
/// and a file's bytes only once the file is synced.
/// `testdata/durable_view.c` logs each sync; the durable entry
/// is the inode the directory named at its last sync.
#[test]
fn s6_lock_survives_a_power_cut_after_it_returns() {
    let law = PackageLaw::new();
    law.app("app", "");
    law.write("durable_view.c", include_str!("../testdata/durable_view.c"));
    let super::Link::Driver(cc) = super::native_options(
        hirsel_compiler_id::IDENTITY,
        super::Backend::Cranelift,
        law.dir.path(),
    )
    .link
    else {
        unreachable!()
    };
    let (library, preload, extra) = match hirsel_core_driver::host::HOST_TARGET.object_format() {
        hirsel_core_layout::ObjectFormat::Elf => ("durable_view.so", "LD_PRELOAD", &["-ldl"][..]),
        hirsel_core_layout::ObjectFormat::MachO => {
            ("durable_view.dylib", "DYLD_INSERT_LIBRARIES", &[][..])
        }
    };
    let built = Command::new(cc)
        .args(["-shared", "-fPIC", "-o"])
        .arg(law.path(library))
        .arg(law.path("durable_view.c"))
        .args(extra)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let log = law.path("durable.log");
    let mut lock = law.command(&["lock", "app"], "packages");
    lock.env(preload, law.path(library))
        .env("DURABLE_LOG", &log)
        .env("DURABLE_DIR", law.path("app"))
        .env("DURABLE_NAME", "hirsel.lock");
    PackageLaw::pass(PackageLaw::output(lock));
    let written =
        std::os::unix::fs::MetadataExt::ino(&fs::metadata(law.path("app/hirsel.lock")).unwrap());
    let records = fs::read_to_string(&log).unwrap_or_default();
    let mut entry = 0;
    let mut synced = vec![];
    for record in records.lines() {
        let (kind, inode) = record.split_once(' ').unwrap();
        let inode: u64 = inode.parse().unwrap();
        match kind {
            "dir" => entry = inode,
            _ => synced.push(inode),
        }
    }
    assert_eq!(
        entry, written,
        "the lock's rename is not durable: {records}"
    );
    assert!(
        synced.contains(&written),
        "the lock's bytes are not durable: {records}"
    );
}

#[test]
fn s9_add_forms_that_fetch_nothing() {
    forms_that_fetch_nothing();
}

#[test]
fn s6_add_protocol() {
    refusal_keeps_workspace_and_checks_full_closure();
    archive_capture_and_offline_build();
    url_capture_pins_and_caps();
    crash_repair_and_concurrent_adds();
    store_source_and_post_commit_failure();
    archive_memory_limits();
}

const WFLOOR_ROOT: &str = "sha256:b606e09ebe457d6e71d6ba2ea1e724aac78efc5b6deb6c085105a69cb248437f";

/// The hand-encoded floor head from L1b in VERIFICATION.md.
fn wfloor() -> Vec<u8> {
    "05 00 04 04 11 666978747572652e746573742f77726170 01 00 00 00 09 6368617267652d7631
    01 04 6a736f6e 11 666978747572652e746573742f6a736f6e 01
    02 605e02d107f5db0e3eca2716032b9e8ce9e29f0ffb0043f3c889c1621af0f803 00 00
    01 0b 777261702e68697273656c 01 04 77726170
    1d 70756220666e206f6e652829202d3e20753634207b2031753634207d0a 00"
        .split_whitespace()
        .flat_map(|group| {
            (0..group.len())
                .step_by(2)
                .map(move |at| u8::from_str_radix(&group[at..at + 2], 16).unwrap())
        })
        .collect()
}

/// L1b's roots. The reference head binds `wrap` to `jx` by a floor at 1.0.0.
/// `jz` puts `jy`'s files under version 1.0.0 to give one version two roots.
#[test]
fn package_l1b_floor_roots() {
    use hirsel_pkg::package_content::{Binding, Content, Root};

    let wfloor = wfloor();
    assert_eq!(wfloor.len(), 146);
    assert_eq!(Root::of(&wfloor).to_string(), WFLOOR_ROOT);
    let content = Content::decode_as(&bytes::Bytes::from(wfloor), false).unwrap();
    let (id, binding) = &content.bindings["json"];
    assert_eq!(id.to_string(), "fixture.test/json@1");
    assert_eq!(
        *binding,
        Binding::Floor {
            tested: Root::parse(PACKAGE_X).unwrap(),
            minor: 0,
            patch: 0
        }
    );

    let law = PackageLaw::new();
    law.library("jz", "fixture.test/json", "1.0.0", PACKAGE_Y_SOURCE, "");
    assert_eq!(
        law.fixture("jz", "jz.hpkg"),
        "fixture.test/json@1 1.0.0 sha256:46bce6ad46ced195b0ab1ba36e08f76e5554791266a790894865c169e031b1d6\n"
    );
}

mod plans {
    include!("laws_plans.rs");
}
