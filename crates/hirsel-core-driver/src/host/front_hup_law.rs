//! Reload the unmodified `deploy/front` service with `kill -HUP <MainPID>` only.
//!
//! Every attempt opens `state/reload.json` once. The law makes that path a FIFO,
//! so the test's blocking writer open returns exactly when one attempt is in
//! progress and holds it there until the manifest is written. Policies, epochs,
//! status codes and refusal lines all come from the inputs written here.
use super::{connect_unix, hup_pending, identity, listeners, proc};
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{ffi::OsStrExt, fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

const ENTRY: &str = "hirsel.ai/front@1/main/main";
const SOURCE: &str = "Host: front.example\r\nCF-Connecting-IP: 192.0.2.1\r\n";
const WAIT: Duration = Duration::from_secs(30);

fn settings(
    port: u16,
    upstream: u16,
    path: &str,
    cap: u64,
    endpoint: &str,
    slow_max: u64,
) -> String {
    format!(
        r#"front_v1.Config(
    host: "front.example",
    intakes: [
        ("origin", Intake(listener: Unix(grant: "tunnel", path: "origin.sock", backlog: 8),
            source: RestrictedConnector(field: "cf-connecting-ip", pending_heads: 2),
            authority: ExactHost("front.example"), table: "public",
            limits: Limits(sockets: 8, per_source: 8, body_max: 64, body_ms: 1500,
                handler_ms: 2000, handler_bytes: 262144))),
        ("ready", Intake(listener: TcpPair(port: {port}, backlog: 8), source: TransportPeer,
            authority: AnyAuthority, table: "private",
            limits: Limits(sockets: 4, per_source: 4, body_max: 64, body_ms: 1500,
                handler_ms: 2000, handler_bytes: 262144))),
    ],
    queries: [], admission: Admission(clients_max: 8,
        clients: [("fast", Bucket(interval_ns: 1000000, burst: 64))],
        classes: [("slow", Class(client: "fast", active: Some({slow_max})))]),
    transforms: [], cache: CachePolicy(private_request_fields: [], private_upstream_fields: [],
        overrides: []),
    files: [
        ("payload", SmallFile(dir: "front-config", path: "{path}", cap: 64, media: "text/plain")),
        ("ready", SmallFile(dir: "front-config", path: "ready.txt", cap: 64, media: "text/plain")),
    ],
    upstreams: [
        ("old", Upstream(port: {upstream}, authority: "old.example")),
        ("next", Upstream(port: {upstream}, authority: "next.example")),
    ],
    assets: [("static", AssetMount(dir: "registry-assets", mount: "/static"))],
    forwarding: Forwarding(strip: []),
    route_defaults: RouteDefaults(methods: [Get, Head], request_body_max: 0,
        deadline_ms: 2000, cache: NoStore),
    routes: [
        ("ready", Route(table: "private", paths: [Exact("/ready")], action: File("ready"))),
        ("payload", Route(table: "public", paths: [Exact("/payload")], action: File("payload"))),
        ("static", Route(table: "public", paths: [Pattern("/static/{{path...}}")],
            action: Assets("static"), cache: Some(AssetValidators))),
        ("relay", Route(table: "public", paths: [Exact("/relay")], methods: Some([Post]),
            action: Proxy(upstream: "{endpoint}", failure: Gateway), cookie: Some(Strip),
            request_body_max: Some({cap}), response_body_max: Some(64))),
        ("slow", Route(table: "public", paths: [Exact("/slow")], admission: Some("slow"),
            action: Proxy(upstream: "{endpoint}", failure: Gateway), response_body_max: Some(64))),
        ("reference", Route(table: "public", paths: [Exact("/reference")],
            action: Proxy(upstream: "next", failure: Gateway), response_body_max: Some(64))),
    ],
)
"#
    )
}

fn hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn replace(path: &Path, data: &[u8]) {
    let pending = path.with_extension("pending");
    fs::write(&pending, data).unwrap();
    fs::rename(pending, path).unwrap();
}

fn manifest(expected: u64, digest: &str) -> String {
    format!(r#"{{"expected": "{expected}", "digest": "{digest}", "rollback": false}}"#)
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for row in fs::read_dir(from).unwrap() {
        let row = row.unwrap();
        let target = to.join(row.file_name());
        if row.file_type().unwrap().is_dir() {
            copy_tree(&row.path(), &target);
        } else {
            fs::copy(row.path(), target).unwrap();
        }
    }
}

/// One HTTP/1.1 connection that reads Content-Length framed responses.
struct Http<S> {
    stream: S,
    incoming: BufReader<S>,
}

impl Http<UnixStream> {
    fn unix(path: &Path) -> std::io::Result<Self> {
        let stream = connect_unix(path)?;
        stream.set_read_timeout(Some(WAIT)).unwrap();
        Ok(Self {
            incoming: BufReader::new(stream.try_clone().unwrap()),
            stream,
        })
    }
}

impl Http<TcpStream> {
    fn tcp(address: &str) -> Self {
        let stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        Self {
            incoming: BufReader::new(stream.try_clone().unwrap()),
            stream,
        }
    }
}

impl<S: Read + Write> Http<S> {
    fn send(&mut self, head: String) {
        self.stream.write_all(head.as_bytes()).unwrap();
    }

    fn response_head(&mut self) -> (u16, usize) {
        let mut line = String::new();
        self.incoming.read_line(&mut line).unwrap();
        let status = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        let mut length = 0;
        loop {
            line.clear();
            self.incoming.read_line(&mut line).unwrap();
            let Some((name, value)) = line.trim_end().split_once(':') else {
                break;
            };
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
        }
        (status, length)
    }

    fn response(&mut self) -> (u16, Vec<u8>) {
        let (status, length) = self.response_head();
        let mut body = vec![0; if status >= 200 { length } else { 0 }];
        self.incoming.read_exact(&mut body).unwrap();
        (status, body)
    }

    fn read_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut buf = vec![0; len];
        self.incoming.read_exact(&mut buf).unwrap();
        buf
    }

    fn get(&mut self, path: &str, source: &str) -> (u16, Vec<u8>) {
        self.send(format!("GET {path} HTTP/1.1\r\n{source}\r\n"));
        self.response()
    }

    fn upload(&mut self, length: usize) -> (u16, Vec<u8>) {
        self.send(format!(
            "POST /relay HTTP/1.1\r\n{SOURCE}Content-Length: {length}\r\nExpect: 100-continue\r\n\r\n"
        ));
        self.response()
    }
}

/// Answers each relayed POST with `<Host>:<body>` and records the transfer.
/// Answers `GET /slow` with `<Host>:tail`, pausing after `<Host>:` until gated open.
fn upstream() -> (
    u16,
    Arc<Mutex<Vec<String>>>,
    mpsc::Receiver<mpsc::Sender<()>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let transfers = Arc::new(Mutex::new(Vec::new()));
    let (gate_tx, gate_rx) = mpsc::channel();
    let seen = transfers.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let seen = seen.clone();
            let gate_tx = gate_tx.clone();
            std::thread::spawn(move || {
                let stream = stream.unwrap();
                let mut incoming = BufReader::new(stream.try_clone().unwrap());
                let mut out = stream;
                loop {
                    let (mut host, mut length, mut line) = (String::new(), 0, String::new());
                    if incoming.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let slow = line.starts_with("GET /slow ");
                    loop {
                        line.clear();
                        if incoming.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let Some((name, value)) = line.trim_end().split_once(':') else {
                            break;
                        };
                        match name.to_ascii_lowercase().as_str() {
                            "host" => host = value.trim().to_owned(),
                            "content-length" => length = value.trim().parse().unwrap(),
                            _ => {}
                        }
                    }
                    let mut body = vec![0; length];
                    if incoming.read_exact(&mut body).is_err() {
                        return;
                    }
                    if slow {
                        let prefix = format!("{host}:");
                        let tail = "tail";
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{prefix}",
                            prefix.len() + tail.len()
                        );
                        let (open, wait) = mpsc::channel();
                        if gate_tx.send(open).is_err()
                            || out.write_all(reply.as_bytes()).is_err()
                            || out.flush().is_err()
                        {
                            return;
                        }
                        let _ = wait.recv_timeout(WAIT);
                        if out.write_all(tail.as_bytes()).is_err() || out.flush().is_err() {
                            return;
                        }
                        continue;
                    }
                    let payload = format!("{host}:{}", String::from_utf8(body).unwrap());
                    seen.lock().unwrap().push(payload.clone());
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{payload}",
                        payload.len()
                    );
                    if out.write_all(reply.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, transfers, gate_rx)
}

struct Front {
    child: Child,
    errors: mpsc::Receiver<String>,
    state: PathBuf,
}

impl Drop for Front {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            self.child.kill().unwrap();
            self.child.wait().unwrap();
        }
    }
}

impl Front {
    fn signal(&self, signal: i32) {
        // SAFETY: this test owns and has not reaped the child.
        assert_eq!(unsafe { libc::kill(self.child.id() as i32, signal) }, 0);
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The next refusal the coordinator reports for a HUP-driven attempt.
    fn refusal(&self) -> String {
        self.errors.recv_timeout(WAIT).expect("no refusal reported")
    }

    /// Send one HUP and return the writer of the FIFO that attempt is reading.
    fn hold(&self) -> File {
        let path = self.state.join("reload.json");
        let _ = fs::remove_file(&path);
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-terminated path in a directory this test owns.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        self.signal(libc::SIGHUP);
        let (opened, open) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = opened.send(OpenOptions::new().write(true).open(path));
        });
        open.recv_timeout(WAIT)
            .expect("no attempt opened reload.json")
            .unwrap()
    }

    /// One HUP-driven attempt that reads `body`. Returns once it has the manifest.
    fn attempt(&self, body: &str) {
        self.hold().write_all(body.as_bytes()).unwrap();
    }

    fn committed(&self) -> Vec<u8> {
        fs::read(self.state.join("committed.front")).unwrap()
    }
}

#[test]
fn hup_reloads_the_compiled_front_and_coalesces_wakes() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let [package, config, state, tunnel, control, assets] =
        ["front", "config", "state", "tunnel", "control", "assets"].map(|name| work.join(name));
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/front"),
        &package,
    );
    for directory in [&config, &state, &tunnel, &control, &assets] {
        fs::create_dir(directory).unwrap();
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (upstream_port, transfers, gates) = upstream();
    let old = settings(port, upstream_port, "one.txt", 1, "old", 2);
    let new = settings(port, upstream_port, "two.txt", 2, "next", 1);
    fs::write(config.join("baseline.hcfg"), &old).unwrap();
    for (name, body) in [
        ("one.txt", "old\n"),
        ("two.txt", "new\n"),
        ("ready.txt", "ready\n"),
    ] {
        fs::write(config.join(name), body).unwrap();
    }
    fs::write(assets.join("asset.txt"), "static asset\n").unwrap();
    let bundle = |data: &[u8]| {
        let digest = hex(data);
        fs::write(state.join(format!("bundle-{digest}.hcfg")), data).unwrap();
        digest
    };
    let (old_digest, new_digest) = (bundle(old.as_bytes()), bundle(new.as_bytes()));
    let invalid = bundle(b"not an HCFG document");
    let moved = bundle(new.replace("\"origin.sock\"", "\"moved.sock\"").as_bytes());
    // The name claims a digest the bytes do not have.
    let mismatched = "0".repeat(64);
    fs::write(state.join(format!("bundle-{mismatched}.hcfg")), &new).unwrap();

    let net = format!(
        "UnixRoot tunnel {};UnixListen tunnel origin.sock;\
         UnixRoot control {};UnixListen control reload.sock;\
         Listen ::/0 {port}-{port};Listen 0.0.0.0/0 {port}-{port};\
         Connect 127.0.0.1/32 {upstream_port}-{upstream_port}",
        tunnel.display(),
        control.display()
    );
    let hirsel = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .join("hirsel")
        .canonicalize()
        .unwrap();
    let image = work.join("hirsel-front");
    let mut build = Command::new(hirsel);
    build
        .current_dir(work)
        .arg("build")
        .arg(&package)
        // `assets@1` comes from the package's committed vendor store, offline.
        .args(["--frozen", "--package-store"])
        .arg(package.join("vendor"))
        .args(["--entry", ENTRY, "--output"])
        .arg(&image)
        .args(["--set", "build.root_limit=134217728"]);
    for grant in [
        "Clock".into(),
        "Tasks".into(),
        "Process".into(),
        "Stdin".into(),
        "Stdout".into(),
        "Stderr".into(),
        format!("ReadOnlyDir={}", config.display()),
        format!("ReadOnlyDir={}", assets.display()),
        format!("Net={net}"),
    ] {
        build.args(["--grant", &grant]);
    }
    build.arg("--dir").arg(&state);
    let built = build.output().unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );

    // The direct systemd entry: argv `--serve`, nothing on stdin, no wrapper.
    let mut child = Command::new(&image)
        .arg("--serve")
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (report, errors) = mpsc::channel();
    let all = std::thread::spawn(move || {
        let mut lines = Vec::new();
        for line in BufReader::new(stderr).lines() {
            let line = line.unwrap();
            if line.starts_with("error ") {
                let _ = report.send(line.clone());
            }
            lines.push(line);
        }
        lines
    });
    let mut front = Front {
        child,
        errors,
        state: state.clone(),
    };
    let origin = tunnel.join("origin.sock");
    let control_socket = control.join("reload.sock");
    let started = Instant::now();
    let mut keep = loop {
        assert!(front.child.try_wait().unwrap().is_none(), "Front exited");
        assert!(started.elapsed() < WAIT, "Front did not become ready");
        if let Ok(mut http) = Http::unix(&origin) {
            assert_eq!(http.get("/payload", SOURCE), (200, b"old\n".to_vec()));
            break http;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let readiness = || {
        for address in [format!("127.0.0.1:{port}"), format!("[::1]:{port}")] {
            let mut http = Http::tcp(&address);
            assert_eq!(
                http.get("/ready", "Host: ready\r\n"),
                (200, b"ready\n".to_vec())
            );
        }
    };
    readiness();
    let pid = front.pid();
    let bound = listeners(pid);
    assert_eq!(bound.len(), 4, "{bound:?}");
    let sockets = || [identity(&origin), identity(&control_socket)];
    let inodes = sockets();
    let executable = identity(&proc(pid, "exe"));
    let bootstrap = front.committed();

    let open_slow = |expected_host: &str| {
        let mut conn = Http::unix(&origin).unwrap();
        conn.send(format!("GET /slow HTTP/1.1\r\n{SOURCE}\r\n"));
        let (status, length) = conn.response_head();
        assert_eq!(status, 200);
        let prefix = format!("{expected_host}:");
        assert_eq!(length, prefix.len() + 4);
        assert_eq!(conn.read_bytes(prefix.len()), prefix.as_bytes());
        let gate = gates.recv_timeout(WAIT).unwrap();
        (conn, gate)
    };

    // Admitted on epoch 1, before the HUP: its body arrives after publication, while
    // two slow-sink responses hold both slots of class `slow` (active: 2 -> 1 on reload).
    let mut held = Http::unix(&origin).unwrap();
    assert_eq!(held.upload(1).0, 100);
    let (mut slow1, gate1) = open_slow("old.example");
    let (mut slow2, gate2) = open_slow("old.example");
    front.attempt(&manifest(1, &new_digest));
    // A refusal is reported only after the publishing attempt has finished.
    front.attempt("{}");
    assert_eq!(front.refusal(), "error invalid reload manifest");
    assert_eq!(keep.get("/payload", SOURCE), (200, b"new\n".to_vec()));
    let published = front.committed();
    assert_ne!(published, bootstrap);
    // Epoch 2 shrank `slow` to 1 while 2 epoch-1 credits are mid-wire -> refused.
    assert_eq!(keep.get("/slow", SOURCE).0, 503);
    // Settling 1 of 2 old credits leaves 1 in flight == new cap 1 -> still refused.
    gate1.send(()).unwrap();
    assert_eq!(slow1.read_bytes(4), b"tail");
    drop(slow1);
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(keep.get("/slow", SOURCE).0, 503);
    // Settling the 2nd old credit moves 1 slot into epoch 2's cap-1 channel.
    gate2.send(()).unwrap();
    assert_eq!(slow2.read_bytes(4), b"tail");
    drop(slow2);
    let since = Instant::now();
    let (mut slow3, gate3) = loop {
        let mut conn = Http::unix(&origin).unwrap();
        conn.send(format!("GET /slow HTTP/1.1\r\n{SOURCE}\r\n"));
        let (status, length) = conn.response_head();
        if status == 200 {
            let prefix = "next.example:";
            assert_eq!(length, prefix.len() + 4);
            assert_eq!(conn.read_bytes(prefix.len()), prefix.as_bytes());
            break (conn, gates.recv_timeout(WAIT).unwrap());
        }
        assert_eq!(status, 503);
        assert!(since.elapsed() < WAIT, "epoch 2 slow credit never returned");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(keep.get("/slow", SOURCE).0, 503);
    gate3.send(()).unwrap();
    assert_eq!(slow3.read_bytes(4), b"tail");
    drop(slow3);
    held.stream.write_all(b"x").unwrap();
    assert_eq!(held.response(), (200, b"old.example:x".to_vec()));
    let mut admitted = Http::unix(&origin).unwrap();
    assert_eq!(admitted.upload(2).0, 100);
    admitted.stream.write_all(b"xy").unwrap();
    assert_eq!(admitted.response(), (200, b"next.example:xy".to_vec()));
    assert_eq!(
        *transfers.lock().unwrap(),
        ["old.example:x", "next.example:xy"]
    );
    readiness();

    // Each refusal consumes its wake and leaves the record and policy as they were.
    // The server can still hold epoch 1 for a moment after the client has read the last
    // response byte, so the first attempt to reach reclaim may report it as draining;
    // retry those (each is one more reported error) until epoch 1 has been reclaimed.
    let mut draining = 0;
    for (body, refusal) in [
        (manifest(1, &old_digest), "error stale epoch, current is 2"),
        (manifest(2, &mismatched), "error bundle digest mismatch"),
        (manifest(2, &invalid), "error "),
        (manifest(2, &moved), "error listener"),
    ] {
        let since = Instant::now();
        let line = loop {
            front.attempt(&body);
            let line = front.refusal();
            if line != "error epoch 1 still draining" {
                break line;
            }
            draining += 1;
            assert!(since.elapsed() < WAIT, "epoch 1 never finished draining");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(line.starts_with(refusal), "{line}");
        assert!(!line.contains("draining"), "{line}");
        assert_eq!(front.committed(), published);
        assert_eq!(keep.get("/payload", SOURCE), (200, b"new\n".to_vec()));
    }
    front.attempt(&manifest(2, &old_digest));
    front.attempt("{}");
    assert_eq!(front.refusal(), "error invalid reload manifest");
    assert_eq!(keep.get("/payload", SOURCE), (200, b"old\n".to_vec()));
    assert_ne!(front.committed(), published);
    // Rolling back to cap 2 recovers both slots without losing any across the shrink.
    let (mut rb1, rbg1) = open_slow("old.example");
    let (mut rb2, rbg2) = open_slow("old.example");
    assert_eq!(keep.get("/slow", SOURCE).0, 503);
    rbg1.send(()).unwrap();
    assert_eq!(rb1.read_bytes(4), b"tail");
    rbg2.send(()).unwrap();
    assert_eq!(rb2.read_bytes(4), b"tail");
    drop((rb1, rb2));

    // Five HUPs during one attempt leave one pending signal and one further attempt.
    let mut writer = front.hold();
    for _ in 0..5 {
        front.signal(libc::SIGHUP);
    }
    assert!(hup_pending(pid));
    replace(
        &state.join("reload.json"),
        manifest(2, &new_digest).as_bytes(),
    );
    writer.write_all(b"{}").unwrap();
    drop(writer);
    assert_eq!(front.refusal(), "error invalid reload manifest");
    assert_eq!(front.refusal(), "error stale epoch, current is 3");
    // A third attempt would read the stale manifest again before this oversized one.
    front.attempt(&" ".repeat(2048));
    assert_eq!(front.refusal(), "error could not read bounded reload input");
    assert!(!hup_pending(pid));
    assert_eq!(keep.get("/payload", SOURCE), (200, b"old\n".to_vec()));

    assert_eq!(front.pid(), pid);
    assert_eq!(listeners(pid), bound);
    assert_eq!(sockets(), inodes);
    assert_eq!(identity(&proc(pid, "exe")), executable);
    readiness();
    drop((keep, held, admitted));

    front.signal(libc::SIGTERM);
    let status = front.child.wait().unwrap();
    let lines = all.join().unwrap();
    assert!(status.success(), "{status:?} {lines:?}");
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("error ")).count(),
        9 + draining,
        "{lines:?}"
    );
}
