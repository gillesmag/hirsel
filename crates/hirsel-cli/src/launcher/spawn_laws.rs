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
    // The launcher control socket needs a short absolute name on the executor.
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
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap());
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
