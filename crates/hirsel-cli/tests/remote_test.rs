use hirsel_driver_fixtures::PackageCommand;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::{fs, path::Path, sync::Arc, thread, time::Duration};

hirsel_guard::install!();

#[path = "remote_test/drain.rs"]
mod drain;

const AUTHORIZATION: &str = "Bearer remote-test-law";
const CA: &[u8] = include_bytes!("../../hirsel-core-rt/testdata/tls/sts-ca.pem");
const LEAF: &[u8] = include_bytes!("../../hirsel-core-rt/testdata/tls/sts.pem");
const KEY: &[u8] = include_bytes!("../../hirsel-core-rt/testdata/tls/sts.key.pem");

const ROUTE: &str = "/v1/test-attempts";
const TOKEN: &str = "HIRSEL_TEST_REMOTE_TOKEN";
const WORKER: &str = "--remote-test-worker";
const DEPOT: &str = "HIRSEL_TEST_DEPOT";

struct Driver;

impl PackageCommand for Driver {
    fn workspace() -> PathBuf {
        hirsel_native_fixtures::workspace().to_owned()
    }

    fn command(args: &[String], cwd: &Path) -> Command {
        let mut command = Command::new(tool("HIRSEL_DEV_TEST_DRIVER"));
        command.args(args).current_dir(cwd);
        command
    }

    fn capture(mut command: Command) -> (Option<i32>, String, String) {
        let output = command.output().unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }
}

type PackageLaw = hirsel_driver_fixtures::PackageLaw<Driver>;

fn tool(name: &str) -> PathBuf {
    Driver::workspace()
        .join(std::env::var_os(name).unwrap())
        .canonicalize()
        .unwrap()
}

#[test]
fn unavailable_runner_exits_75_without_local_execution() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("main.hirsel"),
        "@test fn passes() { assert(true) }\n",
    )
    .unwrap();
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}", closed.local_addr().unwrap());
    drop(closed);
    let args = ["test", ".", "--remote", &url].map(str::to_owned);
    let ran = Driver::command(&args, root.path())
        .env(TOKEN, "test-token")
        .output()
        .unwrap();
    assert_eq!(ran.status.code(), Some(75), "{ran:?}");
    assert!(!String::from_utf8_lossy(&ran.stdout).contains("pass executed"));
}

struct Server(TcpListener, Arc<rustls::ServerConfig>);

impl Server {
    fn new() -> Self {
        let config =
            rustls::ServerConfig::builder_with_provider(hirsel_tls::OwnedKex::Hybrid.provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![CertificateDer::from_pem_slice(LEAF).unwrap()],
                    PrivateKeyDer::from_pem_slice(KEY).unwrap(),
                )
                .unwrap();
        Self(TcpListener::bind("127.0.0.1:0").unwrap(), Arc::new(config))
    }

    fn url(&self) -> String {
        format!("https://localhost:{}", self.0.local_addr().unwrap().port())
    }

    fn receive(&self) -> (String, String, Vec<u8>, impl Write + use<>) {
        let (socket, _) = self.0.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let tls = rustls::ServerConnection::new(self.1.clone()).unwrap();
        let mut connection = BufReader::new(rustls::StreamOwned::new(tls, socket));
        let mut line = String::new();
        connection.read_line(&mut line).unwrap();
        let mut request = line.split_whitespace();
        let method = request.next().unwrap().to_owned();
        let path = request.next().unwrap().to_owned();
        let mut length = 0;
        let mut authorized = false;
        loop {
            line.clear();
            assert_ne!(connection.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().unwrap();
            }
            if name.eq_ignore_ascii_case("authorization") {
                authorized = value.trim() == AUTHORIZATION;
            }
        }
        assert!(authorized);
        assert!(length <= (34 << 20) + 4);
        let mut body = vec![0; length];
        connection.read_exact(&mut body).unwrap();
        (method, path, body, connection.into_inner())
    }
}

fn reply(mut connection: impl Write, status: u16, body: &[u8]) {
    write!(
        connection,
        "HTTP/1.1 {status} Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    connection.write_all(body).unwrap();
    connection.flush().unwrap();
}

fn client(law: &PackageLaw, url: &str, options: &[&str]) -> (Option<i32>, String, String) {
    let args = ["test", "work/app", "--remote", url, "--json"]
        .into_iter()
        .chain(options.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    Driver::capture({
        let mut cmd = Driver::command(&args, law.dir.path());
        cmd.env(TOKEN, "remote-test-law")
            .env("SSL_CERT_FILE", law.path("ca.pem"))
            .env("XDG_CACHE_HOME", law.path("client-cache"));
        cmd
    })
}

#[test]
fn full_runner_exits_75_after_authenticated_https() {
    let law = PackageLaw::new();
    law.write("ca.pem", CA);
    law.app("work/app", "");
    let server = Server::new();
    let url = server.url();
    let thread = thread::spawn(move || {
        let (method, path, _, stream) = server.receive();
        assert_eq!(method, "PUT");
        assert!(path.starts_with(ROUTE));
        reply(stream, 429, b"");
        let (method, cancelled, _, stream) = server.receive();
        assert_eq!((method.as_str(), cancelled), ("DELETE", path));
        reply(stream, 204, b"");
    });
    let (status, out, err) = client(&law, &url, &[]);
    assert_eq!(status, Some(75), "{out}\n{err}");
    thread.join().unwrap();
}

#[test]
fn runner_profile_invalid_custody_header_cancels_without_polling() {
    let law = PackageLaw::new();
    law.write("ca.pem", CA);
    law.app("work/app", "");
    let server = Server::new();
    let url = server.url();
    let thread = thread::spawn(move || {
        let (method, path, _, mut stream) = server.receive();
        assert_eq!(method, "PUT");
        stream.write_all(
            b"HTTP/1.1 202 Accepted\r\nHirsel-Custody-Remaining-Ms: 18446744073709551616\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ).unwrap();
        stream.flush().unwrap();
        drop(stream);
        let (method, cancelled, _, stream) = server.receive();
        assert_eq!((method.as_str(), cancelled), ("DELETE", path));
        reply(stream, 204, b"");
    });
    let (status, out, err) = client(&law, &url, &[]);
    assert_eq!(status, Some(2), "{out}\n{err}");
    assert!(
        out.contains("invalid Hirsel-Custody-Remaining-Ms response header"),
        "{out}\n{err}"
    );
    thread.join().unwrap();
}

fn install_worker(law: &PackageLaw) -> PathBuf {
    let binary = tool("HIRSEL_DEV_TEST_DRIVER");
    let kit = tool("HIRSEL_LINK_KIT");
    let runtime = tool("HIRSEL_CORE_RT_ARCHIVE");
    let record = tool("HIRSEL_CORE_RT_RECORD_ARCHIVE");
    let prefix = law.path("installation");
    let install = Command::new(binary)
        .arg("core-product")
        .arg("--install")
        .arg(&prefix)
        .arg("--link-kit")
        .arg(kit)
        .arg("--runtime")
        .arg(runtime)
        .arg("--recording-runtime")
        .arg(record)
        .env("XDG_CACHE_HOME", law.path("worker-cache"))
        .output()
        .unwrap();
    assert!(install.status.success(), "{install:?}");
    prefix.join("hirsel")
}

/// One single-row worker attempt on `body`, as the runner's attempt unit runs
/// it, reading the signed verdict mirror at `depot` when given. Its page.
fn attempt(worker: &Path, root: &Path, body: &[u8], depot: Option<&Path>) -> Value {
    let spool = tempfile::tempdir_in(root).unwrap();
    let input = spool.path().join("input");
    fs::write(&input, body).unwrap();
    let mut command = Command::new(worker);
    command
        .arg(WORKER)
        .arg(spool.path())
        .stdin(Stdio::from(fs::File::open(input).unwrap()))
        .env("XDG_CACHE_HOME", root.join("worker-cache"))
        .env_remove(DEPOT)
        .env_remove("LD_LIBRARY_PATH");
    if let Some(depot) = depot {
        command.env(DEPOT, depot);
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let read = |file| {
        serde_json::from_slice::<Value>(&fs::read(spool.path().join(file)).unwrap()).unwrap()
    };
    let terminal = read("terminal.json");
    assert_eq!(
        terminal["status"],
        0,
        "{terminal}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(terminal["rows"], 1, "{terminal}");
    serde_json::json!({"rows": [read("rows/0.json")], "terminal": terminal})
}

/// Every file under `dir` with its bytes.
fn contents(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.clone(), fs::read(path).unwrap());
            }
        }
    }
    files
}

/// G-97 V6: a signing runner's attempts read its signed verdict mirror, so the
/// second attempt on an unchanged test is served from the Depot instead of
/// starting cold. The attempt holds no Depot credential: the trust file names
/// the supervisor's key and token, which it never opens, and neither a miss
/// that executes nor a hit writes to the Depot.
#[test]
fn opt_goal_separates_signed_depot_passes_across_remote_attempts() {
    use hirsel_core_net::key_wrap;
    let law = PackageLaw::new();
    law.write("ca.pem", CA);
    law.app(
        "work/app",
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
            tests: Some(Tests(sources: [("tests.hirsel", "main")],
                root_limit: Some(67108864), grants: [], runs: [])),"#,
    );
    law.write(
        "work/app/tests.hirsel",
        "@test fn passes() -> Result[(), ()] { Ok(()) }\n",
    );
    let worker = install_worker(&law);
    let locked = Command::new(&worker)
        .args(["lock", "work/app"])
        .current_dir(law.dir.path())
        .env("XDG_CACHE_HOME", law.path("worker-cache"))
        .output()
        .unwrap();
    assert!(locked.status.success(), "{locked:?}");

    let key = key_wrap::ed25519_generate();
    law.write("signing_key", &key);
    let tester = hirsel_core_ids::hex::encode(&key_wrap::ed25519_public(&key).unwrap());
    let config = |url: &str, signing_key: &str, auth: &str| {
        format!(
            r#"user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, trusted: [], trusted_checkers: [], trusted_testers: [Tester(key: {tester:?}, tier: Sentinel)], verdict_epochs: [], signing_key: Some({signing_key:?}), {auth} settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))"#
        )
    };
    // The supervisor's verdict.hcfg, verbatim: its Depot, key and token are
    // credentials the attempt cannot reach.
    let mirror = law.path("runner");
    fs::create_dir_all(mirror.join("depot")).unwrap();
    law.write(
        "runner/trust.hcfg",
        config(
            "https://depot.invalid",
            "/run/credentials/hirsel-runner.service/signing_key",
            r#"write_auth: Some(Bearer(File("depot-token"))),"#,
        ),
    );
    let source = |page: &Value| {
        page["rows"][0]["result"]["source"]
            .as_str()
            .unwrap()
            .to_owned()
    };

    fn test_options(goal: &str) -> [&str; 7] {
        [
            "--locked",
            "--backend",
            "cranelift",
            "--opt-goal",
            goal,
            "-j",
            "1",
        ]
    }

    // The client's snapshot. The first attempt on it misses and executes.
    let run_remote = |goal: &str| {
        let server = Server::new();
        let endpoint = server.url();
        let root = law.dir.path().to_owned();
        let (worker_path, depot) = (worker.clone(), mirror.clone());
        let runner = thread::spawn(move || {
            let (method, path, body, stream) = server.receive();
            assert_eq!(method, "PUT");
            reply(stream, 201, b"");
            let page = attempt(&worker_path, &root, &body, Some(&depot));
            let (method, cursor, _, stream) = server.receive();
            assert_eq!(
                (method.as_str(), cursor),
                ("GET", format!("{path}/results?after=0"))
            );
            reply(stream, 200, &serde_json::to_vec(&page).unwrap());
            let (method, cancelled, _, stream) = server.receive();
            assert_eq!((method.as_str(), cancelled), ("DELETE", path));
            reply(stream, 204, b"");
            body
        });
        let (status, out, err) = client(&law, &endpoint, &test_options(goal));
        assert_eq!(status, Some(0), "{out}\n{err}");
        let report = serde_json::from_str::<Value>(&out).unwrap()["result"].take();
        (runner.join().unwrap(), report["tests"][0]["source"].clone())
    };
    let (body, first) = run_remote("speed");
    assert_eq!(first, "executed");
    assert!(
        contents(&mirror.join("depot")).is_empty(),
        "an attempt without a Depot credential wrote to the Depot"
    );

    // The tester publishes its signed pass, as the supervisor does after a
    // completed attempt.
    law.write(
        "signer-config/hirsel/config.hcfg",
        config(
            &format!("file://{}", mirror.join("depot").display()),
            law.path("signing_key").to_str().unwrap(),
            "",
        ),
    );
    let signed = Command::new(&worker)
        .args(["test", "work/app", "--json"])
        .args(test_options("speed"))
        .current_dir(law.dir.path())
        .env("XDG_CACHE_HOME", law.path("signer-cache"))
        .env("XDG_CONFIG_HOME", law.path("signer-config"))
        .env("XDG_STATE_HOME", law.path("signer-state"))
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .unwrap();
    assert!(signed.status.success(), "{signed:?}");
    let published = contents(&mirror.join("depot"));
    assert!(!published.is_empty(), "the tester published no pass");

    // The second attempt on the unchanged snapshot is served from the Depot
    // and leaves it as it was.
    let root = law.dir.path();
    assert_eq!(run_remote("size").1, "executed");
    let warm = attempt(&worker, root, &body, Some(&mirror));
    assert_eq!(source(&warm), "cached", "{warm}");
    assert_eq!(warm["rows"][0]["result"]["passed"], true, "{warm}");
    assert!(
        contents(&mirror.join("depot")) == published,
        "a cached attempt wrote to the Depot"
    );
    // The hit is the Depot's: without the mirror the same attempt starts cold.
    let cold = attempt(&worker, root, &body, None);
    assert_eq!(source(&cold), "executed", "{cold}");

    // Ordinary compiler dispatch inside a Buck leaf opens the same signed
    // mirror with an empty HOME. Give each read a new local store.
    let leaf = |name: &str, extra: &[&str]| {
        let home = law.path(name);
        let output = Command::new(&worker)
            .args(["test", "work/app", "--json"])
            .args(test_options("speed"))
            .args(extra)
            .current_dir(root)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_STATE_HOME", home.join("state"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env_remove("HIRSEL_CACHE_DIR")
            .env("HIRSEL_DEPOT_CONFIG", mirror.join("trust.hcfg"))
            .env_remove("LD_LIBRARY_PATH")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"]["tests"][0]["source"]
            .clone()
    };
    assert_eq!(leaf("leaf-warm", &[]), "cached");
    assert_eq!(leaf("leaf-other-seed", &["--seed", "19"]), "executed");
    assert_eq!(contents(&mirror.join("depot")), published);
    for file in published.keys() {
        fs::write(file, b"unsigned replacement").unwrap();
    }
    assert_eq!(leaf("leaf-tampered", &[]), "executed");
}

#[test]
fn remote_test_one_body_wire_budget() {
    let law = PackageLaw::new();
    law.write("ca.pem", CA);
    law.app(
        "work/app",
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
            tests: Some(Tests(sources: [("tests.hirsel", "main")],
                root_limit: Some(67108864), grants: [], runs: [])),"#,
    );
    law.write(
        "work/app/tests.hirsel",
        "@test fn passes() -> Result[(), ()] { Ok(()) }\n",
    );
    let worker = install_worker(&law);
    let locked = Command::new(&worker)
        .args(["lock", "work/app"])
        .current_dir(law.dir.path())
        .env("XDG_CACHE_HOME", law.path("worker-cache"))
        .output()
        .unwrap();
    assert!(locked.status.success(), "{locked:?}");
    let inputs = ["hirsel.hcfg", "hirsel.lock", "main.hirsel", "tests.hirsel"].map(|name| {
        (
            format!("workspace/{name}"),
            fs::read(law.path(&format!("work/app/{name}"))).unwrap(),
        )
    });
    let server = Server::new();
    let endpoint = server.url();
    let root = law.dir.path().to_owned();
    let runner = thread::spawn(move || {
        let mut cold_page: Option<Value> = None;
        for pending in [false, true] {
            let start = std::time::Instant::now();
            let (method, path, body, stream) = server.receive();
            assert_eq!(method, "PUT");
            assert!(path.starts_with(&format!("{ROUTE}/")));
            let header_end = 4 + u32::from_be_bytes(body[..4].try_into().unwrap()) as usize;
            let header: Value = serde_json::from_slice(&body[4..header_end]).unwrap();
            let entries = header["files"].as_array().unwrap();
            assert_eq!(entries.len(), inputs.len());
            assert_eq!(
                body.len(),
                header_end + inputs.iter().map(|(_, file)| file.len()).sum::<usize>(),
            );
            let mut payload = &body[header_end..];
            for (entry, (name, file)) in entries.iter().zip(&inputs) {
                assert_eq!(entry["path"], *name);
                assert_eq!(entry["bytes"], file.len());
                let (actual, rest) = payload.split_at(file.len());
                assert_eq!(actual, file);
                payload = rest;
            }
            reply(stream, 201, b"");
            let page = if let Some(mut page) = cold_page.take() {
                // Script the warm verdict at the peer. The cold verdict below
                // comes from the real worker and is the per-body denominator.
                page["rows"][0]["result"]["source"] = Value::from("cached");
                page
            } else {
                attempt(&worker, &root, &body, None)
            };
            for status in if pending { &[204, 200][..] } else { &[200][..] } {
                let (method, cursor, request, stream) = server.receive();
                assert_eq!(
                    (method.as_str(), cursor),
                    ("GET", format!("{path}/results?after=0"))
                );
                assert!(request.is_empty());
                let body = if *status == 200 {
                    serde_json::to_vec(&page).unwrap()
                } else {
                    Vec::new()
                };
                reply(stream, *status, &body);
            }
            let (method, cancelled, request, stream) = server.receive();
            assert_eq!((method.as_str(), cancelled), ("DELETE", path));
            assert!(request.is_empty());
            reply(stream, 204, b"");
            let arm = if pending {
                "warm verdict"
            } else {
                "cold executed body"
            };
            eprintln!(
                "{arm}: PUT {} bytes, {} result GETs, 0 tape GETs, 1 DELETE, {:?}",
                body.len(),
                1 + usize::from(pending),
                start.elapsed()
            );
            if !pending {
                cold_page = Some(page);
            }
        }
    });
    for source in ["executed", "cached"] {
        let (status, out, err) = client(
            &law,
            &endpoint,
            &["--locked", "--backend", "cranelift", "-j", "1"],
        );
        assert_eq!(status, Some(0), "{out}\n{err}");
        let report = serde_json::from_str::<Value>(&out).unwrap()["result"].take();
        let rows = report["tests"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{report}");
        assert_eq!(rows[0]["definition"], "local/app@1/main/passes");
        assert_eq!(rows[0]["passed"], true, "{report}");
        assert_eq!(rows[0]["source"], source, "{report}");
    }
    runner.join().unwrap();
}

#[test]
fn target_runs_the_dirty_snapshot_and_returns_its_original_tape() {
    let law = PackageLaw::new();
    law.write("ca.pem", CA);
    let driver = install_worker(&law);

    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"answer\"])\n",
    );
    law.library(
        "work/answer",
        "local/answer",
        "1.0.0",
        "pub fn value() -> u64 { 42u64 }\n",
        "",
    );
    law.manifest("work/app", "local/scope", "1.0.0", r#"
        sources: [("main.hirsel", "main")],
        dependencies: [
            ("answer", Path(package: "local/answer", major: 1, path: "../answer", authority: [])),
            ("std", Toolchain(package: "std", major: 1, authority: [])),
        ],
        tests: Some(Tests(sources: [("ignored.hirsel", "main")], root_limit: Some(67108864),
            grants: [], runs: [
                ("local/scope@1/main/a_fixture", TestRun(grant_change: Some(ReplaceDirs([Dir("."), ReadOnlyDir("data")])))),
            ],
            refusals: Some(["refusals/private.hirsel"]))),
    "#);
    law.write("work/app/.gitignore", "ignored.hirsel\n");
    law.write(
        "work/app/main.hirsel",
        "fn private_answer() -> u64 { 1u64 }\n",
    );
    law.write("work/app/refusals/private.hirsel",
        "// expect: refuse PROG-2 at 3:24\n// Tests use the ordinary refusal-case check.\npub fn read() -> u64 { scope.main.private_answer() }\n");
    law.write(
        "work/app/ignored.hirsel",
        r#"
@test
fn a_fixture(scratch: Dir, fixture: Dir) -> Result[(), ()] waits {
    match host.open(scratch, "only-here", Read) {
        Ok(take existing) => {
            result.unwrap(host.close(take existing))
            fail("snapshot contents leaked into scratch")
        },
        Error(_) => (),
    }
    let mut file = result.unwrap(host.open(fixture, "only-here", Read))
    let mut seen: Bytes = list.with_capacity(1)
    assert(result.unwrap(host.read(mut file, mut seen)) == 1u64)
    assert(seen[0] == b'y')
    result.unwrap(host.close(take file))
    match host.open(fixture, "new-file", CreateNew) {
        Ok(take created) => {
            result.unwrap(host.close(take created))
            fail("fixture was writable")
        },
        Error(_) => (),
    }
    assert(answer.value() == 42u64)
    Ok(())
}
@test
fn b_original() -> Result[(), ()] { fail("original target failure") }
@test
fn c_later() -> Result[(), ()] { fail("fail-fast did not stop") }
"#,
    );
    law.write("fixture-input/only-here", b"y");
    law.write("work/app/only-here", b"x");
    let locked = Command::new(&driver)
        .args(["lock", "work/app"])
        .current_dir(law.dir.path())
        .env("XDG_CACHE_HOME", law.path("worker-cache"))
        .output()
        .unwrap();
    assert!(locked.status.success(), "{locked:?}");

    let server = Server::new();
    let endpoint = server.url();
    let root = law.dir.path().to_owned();
    let worker_driver = driver.clone();
    let runner = thread::spawn(move || {
        for attempt in 0..6 {
            let (method, path, bytes, stream) = server.receive();
            assert_eq!(method, "PUT");
            assert!(path.starts_with("/v1/test-attempts/"));
            assert!(
                !bytes
                    .windows(root.as_os_str().len())
                    .any(|window| window == root.as_os_str().as_encoded_bytes())
            );
            let spool = tempfile::tempdir_in(&root).unwrap();
            if attempt == 0 {
                // Capture has ended. The target must still see the dirty bytes and fixture it received.
                fs::write(
                    root.join("work/answer/answer.hirsel"),
                    "pub fn value() -> u64 { 99u64 }\n",
                )
                .unwrap();
                fs::write(root.join("fixture-input/only-here"), b"n").unwrap();
            }
            let mut child = Command::new(&worker_driver)
                .arg(WORKER)
                .arg(spool.path())
                .stdin(Stdio::piped())
                .env("XDG_CACHE_HOME", root.join("worker-cache"))
                .env_remove("LD_LIBRARY_PATH")
                .spawn()
                .unwrap();
            if attempt != 0 {
                // The worker makes its private attempt directory before reading
                // stdin. Seed that directory from the host side, never the request.
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                let sandbox = loop {
                    if let Some(sandbox) = fs::read_dir(spool.path()).unwrap().next() {
                        break sandbox.unwrap().path().canonicalize().unwrap();
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "worker made no sandbox"
                    );
                    thread::sleep(Duration::from_millis(10));
                };
                let history =
                    hirsel_test_runner::test_run::TestCache::open(&sandbox.join("cache")).unwrap();
                history
                    .record_result_rows(
                        &sandbox.join("workspace/app"),
                        &[serde_json::json!({
                            "definition": "local/scope@1/main/b_original",
                            "seed": 99,
                            "passed": false,
                        })],
                    )
                    .unwrap();
                hirsel_store::commit_all().unwrap();
            }
            child.stdin.take().unwrap().write_all(&bytes).unwrap();
            reply(stream, 201, b"");
            let (method, cursor, _, stream) = loop {
                let request = server.receive();
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success(), "{status}");
                    break request;
                }
                reply(request.3, 204, b"");
            };
            assert_eq!(
                (method.as_str(), cursor.as_str()),
                ("GET", format!("{path}/results?after=0").as_str())
            );
            let terminal: Value =
                serde_json::from_slice(&fs::read(spool.path().join("terminal.json")).unwrap())
                    .unwrap();
            let mut rows = (0..terminal["rows"].as_u64().unwrap())
                .map(|sequence| {
                    let path = spool.path().join("rows").join(format!("{sequence}.json"));
                    serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap()
                })
                .collect::<Vec<_>>();
            if attempt == 5 {
                let descriptor =
                    &mut rows.iter_mut().find(|row| row["tape"].is_object()).unwrap()["tape"];
                let old = descriptor["digest"].as_str().unwrap();
                let artifact = spool.path().join("artifacts");
                let mut truncated = fs::read(artifact.join(format!("{old}.tape"))).unwrap();
                truncated.pop().unwrap();
                let digest = hirsel_core_ids::ContentHash::of_bytes(&truncated).to_string();
                fs::write(artifact.join(format!("{digest}.tape")), &truncated).unwrap();
                *descriptor = serde_json::json!({"digest": digest, "bytes": truncated.len()});
            }
            let tape = rows.iter().find_map(|row| row["tape"]["digest"].as_str());
            let split = rows.len().saturating_sub(1);
            reply(
                stream,
                200,
                &serde_json::to_vec(&serde_json::json!({
                    "rows": &rows[..split], "terminal": null,
                }))
                .unwrap(),
            );
            let (method, cursor, _, stream) = server.receive();
            assert_eq!(method, "GET");
            assert_eq!(cursor, format!("{path}/results?after={split}"));
            reply(
                stream,
                200,
                &serde_json::to_vec(&serde_json::json!({
                    "rows": &rows[split..], "terminal": terminal,
                }))
                .unwrap(),
            );
            if let Some(tape) = tape.filter(|_| attempt != 4) {
                let (method, artifact, _, stream) = server.receive();
                assert_eq!(
                    (method.as_str(), artifact.as_str()),
                    ("GET", format!("{path}/artifacts/{tape}").as_str())
                );
                let mut bytes =
                    fs::read(spool.path().join("artifacts").join(format!("{tape}.tape"))).unwrap();
                if attempt == 1 {
                    reply(stream, 503, b"");
                } else {
                    if attempt == 3 {
                        bytes[0] ^= 1; // Same length, wrong digest.
                    }
                    // On attempt 5 the descriptor was rewritten below, with a
                    // matching digest for the recording with its last byte cut.
                    reply(stream, 200, &bytes);
                }
            }
            let (method, cancelled, _, stream) = server.receive();
            assert_eq!((method.as_str(), cancelled), ("DELETE", path));
            reply(stream, 204, b"");
        }
    });
    let binding = format!("data={}", law.path("fixture-input").display());
    let client_cache = law.path("client-passes");
    let client_cache = client_cache.to_str().unwrap();
    let (status, out, err) = client(
        &law,
        &endpoint,
        &[
            "--locked",
            "--fixture",
            &binding,
            "--test-cache",
            client_cache,
            "--seed",
            "17",
            "--debug",
            "--backend",
            "cranelift",
            "-j",
            "1",
            "--fail-fast",
        ],
    );
    assert_eq!(status, Some(1), "{out}\n{err}");
    let report = serde_json::from_str::<Value>(&out).unwrap()["result"].take();
    let rows = report["tests"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{report}");
    assert_eq!(rows[0]["definition"], "refusals/private.hirsel", "{report}");
    assert_eq!(rows[0]["passed"], true, "{report}");
    assert_eq!(
        rows[1]["definition"], "local/scope@1/main/a_fixture",
        "{report}"
    );
    assert_eq!(rows[1]["passed"], true, "{report}");
    assert_eq!(rows[1]["source"], "executed", "{report}");
    assert_eq!(
        rows[2]["failure"]["detail"], "original target failure",
        "{report}"
    );
    assert_eq!(rows[2]["seed"], 17, "{report}");
    assert_eq!(rows[3]["not_run"], true, "{report}");
    let tape = Path::new(rows[2]["tape"].as_str().unwrap());
    let file = fs::File::open(tape).unwrap();
    let (index, header) =
        hirsel_tape_format::Index::open(|offset, bytes| file.read_at(bytes, offset)).unwrap();
    assert!(index.is_complete());
    assert!(
        tape.starts_with(Path::new(client_cache).join("test-reports")),
        "{tape:?}"
    );
    assert_eq!(tape.file_name().unwrap(), "2.tape");
    assert!(rows[2].get("replay").is_none(), "{report}");
    assert!(
        rows[2]["tape_release"]
            .as_str()
            .unwrap()
            .contains("cache gc --test-reports"),
        "{report}"
    );
    assert_eq!(
        String::from_utf8(header.identity).unwrap(),
        "local/scope@1/main/b_original"
    );
    assert!(!law.path("fixture-input/new-file").exists());

    // Restore only the declared inputs before selecting the failure recorded by the client.
    law.write(
        "work/answer/answer.hirsel",
        "pub fn value() -> u64 { 42u64 }\n",
    );
    law.write("fixture-input/only-here", b"y");
    let replay = Command::new(&driver)
        .args([
            "test",
            "work/app",
            "--locked",
            "--backend",
            "cranelift",
            "--exact",
            "local/scope@1/main/b_original",
            "--seed",
            "17",
            "--replay",
            "--tape",
        ])
        .arg(tape)
        .current_dir(law.dir.path())
        .env("XDG_CACHE_HOME", law.path("worker-cache"))
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .unwrap();
    assert!(replay.status.success(), "{replay:?}");
    let (status, out, err) = client(
        &law,
        &endpoint,
        &[
            "--locked",
            "--fixture",
            &binding,
            "--test-cache",
            client_cache,
            "--failed",
            "--filter",
            "/main/b_o",
            "--exact",
            "local/scope@1/main/b_original",
            "--debug",
            "--backend",
            "llvm",
            "--laws",
        ],
    );
    assert_eq!(status, Some(1), "{out}\n{err}");
    let report = serde_json::from_str::<Value>(&out).unwrap()["result"].take();
    let rows = report["tests"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{report}");
    assert_eq!(
        rows[1]["definition"], "local/scope@1/main/b_original",
        "{report}"
    );
    assert_eq!(rows[1]["seed"], 17, "{report}");
    assert_eq!(
        rows[1]["failure"]["detail"], "original target failure",
        "{report}"
    );
    assert_eq!(rows[1]["tape_unavailable"], "HTTP 503", "{report}");
    assert!(rows[1]["tape"].is_null(), "{report}");

    let empty = law.path("empty-client-passes");
    let (status, out, err) = client(
        &law,
        &endpoint,
        &[
            "--locked",
            "--fixture",
            &binding,
            "--failed",
            "--test-cache",
            empty.to_str().unwrap(),
            "--exact",
            "local/scope@1/main/b_original",
        ],
    );
    assert_eq!(status, Some(2), "{out}\n{err}");
    let report = serde_json::from_str::<Value>(&out).unwrap()["result"].take();
    assert_eq!(report["tests"], serde_json::json!([]));
    assert_eq!(
        report["diagnostic"],
        "the target selected no test instances"
    );
    let original = fs::read(tape).unwrap();
    let report_root = Path::new(client_cache).join("test-reports");
    for (cap, reason, text) in [
        ("134217728", "tape_unavailable", "digest verification"),
        ("1", "tape_unrecorded", "report byte limit"),
        (
            "134217728",
            "tape_unrecorded",
            "tape has incomplete streams",
        ),
    ] {
        let (status, out, err) = client(
            &law,
            &endpoint,
            &[
                "--locked",
                "--fixture",
                &binding,
                "--test-cache",
                client_cache,
                "--exact",
                "local/scope@1/main/b_original",
                "--seed",
                "17",
                "--debug",
                "--debug-report-bytes",
                cap,
                "--backend",
                "cranelift",
                "-j",
                "1",
            ],
        );
        assert_eq!(status, Some(1), "{out}\n{err}");
        let report = serde_json::from_str::<Value>(&out).unwrap();
        let row = &report["result"]["tests"][1];
        assert_eq!(row["failure"]["detail"], "original target failure", "{row}");
        assert!(
            row["tape"].is_null() && row.get("replay").is_none(),
            "{row}"
        );
        assert!(row[reason].as_str().unwrap().contains(text), "{row}");
        assert_eq!(fs::read(tape).unwrap(), original);
        let published = fs::read_dir(&report_root)
            .unwrap()
            .flat_map(|report| fs::read_dir(report.unwrap().path()).unwrap())
            .map(|path| path.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(published, [tape], "{published:?}");
    }
    runner.join().unwrap();
}
