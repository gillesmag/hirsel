use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn launch_slots_refuse_duplicate_targets() {
    let null = File::open("/dev/null").unwrap();
    for target in 0..=9 {
        let first = above_launch_slots(null.as_raw_fd()).unwrap();
        let second = above_launch_slots(null.as_raw_fd()).unwrap();
        let error = match start(
            &Command::new("/bin/true"),
            Path::new("/"),
            vec![(first, target), (second, target)],
            None,
            false,
        ) {
            Err(error) => error,
            Ok(child) => {
                wait_pid(child.pid()).unwrap();
                panic!("spawn accepted duplicate target {target}");
            }
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
    let first = above_launch_slots(null.as_raw_fd()).unwrap();
    let zero = File::open("/dev/zero").unwrap();
    let second = above_launch_slots(zero.as_raw_fd()).unwrap();
    let left = first.as_raw_fd();
    let right = second.as_raw_fd();
    assert!(left >= 10 && right >= 10);
    let mut check = Command::new("/usr/bin/env");
    check.args(["python3", "-c",
        "import os, sys; assert all(os.path.samestat(os.fstat(int(fd)), os.stat(path)) for fd, path in zip(sys.argv[1:], ['/dev/null', '/dev/zero']))",
        &right.to_string(), &left.to_string()]);
    let slots = vec![(first, right), (second, left)];
    let child = start(&check, Path::new("/"), slots, None, false).unwrap();
    assert!(wait_pid(child.pid()).unwrap().success());
}

#[test]
fn edge_http_ingress_inherits_listener_and_telemetry() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let state = dir.path().join("state");
    let program = dir.path().join("platform-host");
    std::fs::write(
        &program,
        r#"#!/usr/bin/env python3
import os, socket, struct, sys
if sys.argv[1] == "ctl":
    operator = socket.socket(fileno=3)
    operator.settimeout(8)
    try:
        conn, _ = operator.accept()
        with conn:
            print(conn.recv(64, socket.MSG_WAITALL).decode(), flush=True)
    finally:
        sys.exit(64)
assert sys.argv[1] == "ingress"
parent = os.getppid()
assert os.environ["HIRSEL_INGRESS"] == f"{parent}:3:4:5:6:7"
rights = socket.socket(fileno=3)
challenge = rights.recv(64)
assert len(challenge) == 22 and struct.unpack("<I", challenge[2:6])[0] == os.getpid()
rights.send(b"\x01\x03" + challenge[2:])
http = socket.socket(fileno=6)
https = socket.socket(fileno=5)
quic = socket.socket(fileno=7)
assert http.getsockname() != https.getsockname() == quic.getsockname()
assert https.getsockopt(socket.SOL_SOCKET, socket.SO_ACCEPTCONN) == 1
assert quic.getsockopt(socket.SOL_SOCKET, socket.SO_TYPE) == socket.SOCK_DGRAM
with socket.create_connection(http.getsockname()) as client:
    client.sendall(b"http")
    peer, _ = http.accept()
    assert peer.recv(4, socket.MSG_WAITALL) == b"http"
assert os.environ["HIRSEL_TELEMETRY_SINK"] == f"{parent}:9"
assert struct.unpack("<6Q", os.pread(9, 48, 0)) == (3, 2, 4096, 8, 4, 4)
with socket.socket(socket.AF_UNIX) as ctl:
    ctl.connect("operator.sock")
    ctl.sendall(b"edge HTTP and sink received")
"#,
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let settings = dir.path().join("host.hcfg");
    std::fs::write(&settings, r#"host_v1.Host(max_places: Some(4),
            telemetry: Some(TelemetrySettings(endpoint: Some("http://127.0.0.1:1"),
            unit_sinks: Some(3), tied_sinks: Some(2), ring_bytes: Some(4096), open_spans: Some(8), cells: Some(4))))"#).unwrap();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let driver = manifest
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .join("hirsel");
    let out = Command::new("python3")
        .arg(manifest.join("src/launcher/fixtures/socket_activation.py"))
        .args(["127.0.0.1", "0", "0"])
        .arg(driver)
        .args(["dev", "launcher"])
        .arg("--state")
        .arg(&state)
        .arg("--control")
        .arg(state.join("launcher.sock"))
        .arg("--operator-listen")
        .arg(state.join("operator.sock"))
        .arg("--settings")
        .arg(settings)
        .arg("--platform-host")
        .arg(program)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(64),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|line| line == "edge HTTP and sink received"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn socket_activation_works_without_operator_listen_and_refuses_unlistened() {
    let dir = crate::operator_cli::test_root::operator_test_root();
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let driver = manifest
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .join("hirsel");
    let program = dir.path().join("platform-host");
    std::fs::write(
        &program,
        r#"#!/usr/bin/env python3
import os, socket, sys
if sys.argv[1] == "ctl":
    assert sys.argv[5] == "operator.sock", sys.argv
    operator = socket.socket(fileno=3)
    operator.settimeout(8)
    try:
        conn, _ = operator.accept()
        with conn:
            print(conn.recv(64, socket.MSG_WAITALL).decode(), flush=True)
    finally:
        sys.exit(64)
assert sys.argv[1] == "ingress"
with socket.socket(socket.AF_UNIX) as ctl:
    ctl.connect("operator.sock")
    ctl.sendall(b"edge activation without flag")
"#,
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();

    let edge_state = dir.path().join("edge-state");
    let edge_out = Command::new("python3")
        .arg(manifest.join("src/launcher/fixtures/socket_activation.py"))
        .args(["127.0.0.1", "0", "0"])
        .arg(&driver)
        .args(["dev", "launcher"])
        .arg("--state")
        .arg(&edge_state)
        .arg("--control")
        .arg(edge_state.join("launcher.sock"))
        .arg("--platform-host")
        .arg(&program)
        .args(["--set", "host.operator_listen=127.0.0.1:0"])
        .output()
        .unwrap();
    assert_eq!(
        edge_out.status.code(),
        Some(64),
        "{}",
        String::from_utf8_lossy(&edge_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&edge_out.stdout)
            .lines()
            .any(|line| line == "edge activation without flag"),
        "{}",
        String::from_utf8_lossy(&edge_out.stderr)
    );

    let op_state = dir.path().join("op-state");
    std::fs::create_dir_all(&op_state).unwrap();
    std::fs::set_permissions(&op_state, std::fs::Permissions::from_mode(0o700)).unwrap();
    let op_prog = dir.path().join("op-host");
    std::fs::write(
        &op_prog,
        r#"#!/usr/bin/env python3
import socket, sys
if sys.argv[1] == "ctl":
    assert sys.argv[5] == "operator.sock", sys.argv
    operator = socket.socket(fileno=3)
    operator.settimeout(8)
    with socket.socket(socket.AF_UNIX) as client:
        client.connect("activated-operator.sock")
        client.sendall(b"inherited operator fd")
    conn, _ = operator.accept()
    with conn:
        print(conn.recv(64, socket.MSG_WAITALL).decode(), flush=True)
    sys.exit(64)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&op_prog, std::fs::Permissions::from_mode(0o700)).unwrap();
    let op_out = Command::new("python3")
        .args([
            "-c",
            r#"
import fcntl, os, socket, sys
sock_path, cmd = sys.argv[1], sys.argv[2:]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(sock_path)
s.listen()
dup = fcntl.fcntl(s, fcntl.F_DUPFD_CLOEXEC, 10)
s.close()
os.dup2(dup, 3, inheritable=True)
os.close(dup)
os.environ.update(LISTEN_PID=str(os.getpid()), LISTEN_FDS="1", LISTEN_FDNAMES="operator")
os.execv(cmd[0], cmd)
"#,
        ])
        .arg(op_state.join("activated-operator.sock"))
        .arg(&driver)
        .args(["dev", "launcher"])
        .arg("--state")
        .arg(&op_state)
        .arg("--control")
        .arg(op_state.join("launcher.sock"))
        .arg("--platform-host")
        .arg(&op_prog)
        .output()
        .unwrap();
    assert_eq!(
        op_out.status.code(),
        Some(64),
        "{}",
        String::from_utf8_lossy(&op_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&op_out.stdout)
            .lines()
            .any(|line| line == "inherited operator fd"),
        "{}",
        String::from_utf8_lossy(&op_out.stderr)
    );

    let plain_state = dir.path().join("plain-state");
    for (extra, needle) in [
        (
            vec!["--platform-host", op_prog.to_str().unwrap()],
            "--platform-host requires --operator-listen",
        ),
        (
            vec!["--set", "host.fleet.listen=127.0.0.1:19999"],
            "host.fleet.listen requires --operator-listen",
        ),
        (
            vec!["--set", "host.bucket.cred=sealed:test"],
            "host.bucket requires --operator-listen",
        ),
        (
            vec!["--set", "host.operator_listen=127.0.0.1:0"],
            "host.operator_listen requires --operator-listen",
        ),
    ] {
        let out = Command::new(&driver)
            .env_remove("LISTEN_FDS")
            .env_remove("LISTEN_PID")
            .env_remove("LISTEN_FDNAMES")
            .args(["dev", "launcher"])
            .arg("--state")
            .arg(&plain_state)
            .arg("--control")
            .arg(plain_state.join("launcher.sock"))
            .args(&extra)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{extra:?} unexpectedly succeeded");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(needle), "{extra:?}: {stderr}");
    }

    let bad_out = Command::new("python3")
        .args([
            "-c",
            r#"
import fcntl, os, socket, sys
cmd = sys.argv[1:]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
dup = fcntl.fcntl(s, fcntl.F_DUPFD_CLOEXEC, 10)
s.close()
os.dup2(dup, 3, inheritable=True)
os.close(dup)
os.environ.update(LISTEN_PID=str(os.getpid()), LISTEN_FDS="1", LISTEN_FDNAMES="operator")
os.execv(cmd[0], cmd)
"#,
        ])
        .arg(&driver)
        .args(["dev", "launcher"])
        .arg("--state")
        .arg(&plain_state)
        .arg("--control")
        .arg(plain_state.join("launcher.sock"))
        .output()
        .unwrap();
    assert!(!bad_out.status.success());
    assert!(
        String::from_utf8_lossy(&bad_out.stderr).contains("systemd socket activation"),
        "{}",
        String::from_utf8_lossy(&bad_out.stderr)
    );
}

#[test]
fn child_network_settings_propagates_approved_net_allowances() {
    use hirsel_config_schema::{Config, Limits, host_v1};

    let tmp = tempfile::tempdir().unwrap();
    let inherited_path = tmp.path().join("inherited.hcfg");
    std::fs::write(
        &inherited_path,
        "host_v1.Network(net: Some(NetSettings(udp_batch: Some(32))), tls: Some(TlsSettings(alpn_count: Some(8))))",
    )
    .unwrap();
    let allowances = crate::operator::NetAllowances {
        tcp_kernel_bytes: 64 * 1024 * 1024,
        udp_kernel_bytes: 16 * 1024 * 1024,
        busy_poll_us: 50,
        hw_timestamps: true,
    };
    let out_path = super::write_child_network_settings(
        tmp.path(),
        Some(inherited_path.as_os_str()),
        &allowances,
    )
    .unwrap();
    let raw = std::fs::read(&out_path).unwrap();
    let parsed = host_v1::Network::read(&raw, Limits::default()).unwrap();
    assert_eq!(
        parsed.tcp.as_ref().unwrap().kernel_bytes,
        Some(64 * 1024 * 1024)
    );
    assert_eq!(
        parsed.udp.as_ref().unwrap().kernel_bytes,
        Some(16 * 1024 * 1024)
    );
    let net = parsed.net.as_ref().unwrap();
    assert_eq!(net.busy_poll_us, Some(50));
    assert_eq!(net.hw_timestamps, Some(true));
    assert_eq!(net.udp_batch, Some(32));
    assert_eq!(parsed.tls.as_ref().unwrap().alpn_count, Some(8));
}
