//! Red-first laws for `9426` (unprivileged multi-node local Fleet dev):
//! - Project-relative state root (`HIRSEL_STATE` override, never `$HOME`).
//! - `objects-cache=0` invariant enforcement on loopback & same-filesystem.
//! - Rivet-style `runtime.json` `start_or_reuse` (reuse live owner, bounded wait on draining
//!   owner, stale/recycled-PID/reboot recovery, corrupt-stamp refusal).
//! - Safe `fleet dev reset` refusing blind deletion while a live owner holds handles.
//! - 2-node layout (`STATE/nodes/<N>/places/<P>/<incarnation>/`) and distinct two-table
//!   role credentials (`control`, `worker`, `restore`), plus live daemon `start_or_reuse`,
//!   A6 `snapshot`/`rewind`, stop, restart, and daemon-mediated `reset`.
use super::daemon::write_reply;
use super::*;
use crate::host::{current_boot_id, process_start_ticks};
use crate::launcher::runtime_stamp::{
    RuntimeStamp, STAMP_FILE, StartOrReuse, live_owner, start_or_reuse,
};
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

#[test]
fn project_relative_state_root_never_uses_home_and_honors_hirsel_state() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("my-app");
    let nested = project.join("src/nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(project.join("hirsel.hcfg"), "pkg_v1.Package()\n").unwrap();

    // Default resolves project-relative `<project>/.hirsel/fleet-dev`, never `$HOME`.
    let resolved = resolve_state_root(None, &nested, None).unwrap();
    assert_eq!(resolved, project.join(PROJECT_STATE_REL));
    if let Ok(home) = std::env::var("HOME") {
        let home_default = Path::new(&home).join(".hirsel");
        assert!(
            !resolved.starts_with(&home_default),
            "default state root must never live under $HOME/.hirsel: {}",
            resolved.display()
        );
    }

    // `HIRSEL_STATE` overrides project-relative default.
    let env_dir = dir.path().join("custom-env-state");
    let from_env = resolve_state_root(None, &nested, Some(env_dir.to_str().unwrap())).unwrap();
    assert_eq!(from_env, env_dir);

    // Explicit `--state` overrides `HIRSEL_STATE`.
    let flag_dir = dir.path().join("explicit-flag-state");
    let from_flag = resolve_state_root(
        Some(flag_dir.to_str().unwrap()),
        &nested,
        Some(env_dir.to_str().unwrap()),
    )
    .unwrap();
    assert_eq!(from_flag, flag_dir);
}

#[test]
fn objects_cache_zero_invariant_refuses_loopback_and_same_filesystem() {
    let dir = tempfile::tempdir().unwrap();
    let bucket_root = dir.path().join("bucket");
    let cache_dir = dir.path().join("nodes/1/cache");
    fs::create_dir_all(&bucket_root).unwrap();
    fs::create_dir_all(&cache_dir).unwrap();

    // Valid default profile (`objects_cache_bytes = 0`, `warmup_budget_bytes = 0`) passes.
    let ok = LocalFleetProfile::default();
    assert_eq!(ok.objects_cache_bytes, 0);
    assert_eq!(ok.warmup_budget_bytes, 0);
    validate_profile(
        &ok,
        "http://127.0.0.1:19000",
        Some(&cache_dir),
        Some(&bucket_root),
    )
    .unwrap();

    // Non-zero `objects_cache_bytes` against loopback endpoints MUST be refused.
    for ep in [
        "http://127.0.0.1:9000",
        "http://localhost:9000",
        "http://[::1]:9000",
    ] {
        let mut bad = LocalFleetProfile::default();
        bad.objects_cache_bytes = 64 * 1024 * 1024;
        let err = validate_profile(&bad, ep, Some(&cache_dir), Some(&bucket_root))
            .expect_err("loopback endpoint with nonzero objects_cache_bytes must fail");
        assert!(
            err.to_string().contains("objects-cache=0"),
            "unexpected error for {ep}: {err}"
        );
    }

    // Non-zero `warmup_budget_bytes` against loopback MUST be refused.
    let mut bad_warm = LocalFleetProfile::default();
    bad_warm.warmup_budget_bytes = 4096;
    assert!(
        validate_profile(
            &bad_warm,
            "http://127.0.0.1:9000",
            Some(&cache_dir),
            Some(&bucket_root)
        )
        .is_err()
    );

    // Same-filesystem `objects_cache` with `local_bucket` root MUST be refused even for a non-loopback URL.
    let mut bad_fs = LocalFleetProfile::default();
    bad_fs.objects_cache_bytes = 1024 * 1024;
    let err = validate_profile(
        &bad_fs,
        "https://s3.example.invalid",
        Some(&cache_dir),
        Some(&bucket_root),
    )
    .expect_err("same-filesystem objects_cache must be refused");
    assert!(
        err.to_string().contains("same filesystem"),
        "unexpected same-fs error: {err}"
    );

    // `recover_days = 0` waiver is forbidden (G-84).
    let mut bad_days = LocalFleetProfile::default();
    bad_days.recover_days = 0;
    assert!(
        validate_profile(
            &bad_days,
            "http://127.0.0.1:9000",
            Some(&cache_dir),
            Some(&bucket_root)
        )
        .is_err()
    );
}

#[test]
fn runtime_stamp_start_or_reuse_draining_wait_and_stale_recovery() {
    let Some(boot_id) = current_boot_id().unwrap() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    fs::create_dir_all(&state).unwrap();
    let canonical = state.canonicalize().unwrap();
    let stamp_path = canonical.join(STAMP_FILE);
    let endpoint = canonical.join(CONTROL_SOCKET);

    // 1. Live responding owner -> StartOrReuse::Reused.
    let mut sleeper = crate::child_env::command("/bin/sleep", crate::child_env::Kind::Helper)
        .arg("30")
        .spawn()
        .unwrap();
    let sleeper_pid = sleeper.id();
    let sleeper_ticks = process_start_ticks(sleeper_pid).unwrap().unwrap();
    let live_stamp = RuntimeStamp {
        pid: sleeper_pid,
        boot_id: boot_id.clone(),
        start_time_ticks: sleeper_ticks,
        endpoint: endpoint.display().to_string(),
        canonical_root: canonical.display().to_string(),
    };
    fs::write(&stamp_path, serde_json::to_vec(&live_stamp).unwrap()).unwrap();

    match start_or_reuse(&state, &endpoint, Duration::from_millis(200), |_| true).unwrap() {
        StartOrReuse::Reused(found) => assert_eq!(found, live_stamp),
        StartOrReuse::Started(_) => panic!("expected Reused for live responding owner"),
    }

    // 2. Live owner NOT responding (stuck draining) -> times out with AddrInUse.
    let t0 = Instant::now();
    let err = start_or_reuse(&state, &endpoint, Duration::from_millis(120), |_| false)
        .err()
        .expect("stuck draining live owner must fail after drain_wait");
    assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
    assert!(
        t0.elapsed() >= Duration::from_millis(100),
        "must wait boundedly for draining owner"
    );

    // 3. Safe reset refuses blind cleanup while live owner is unreachable.
    let reset_err = reset_state(&state, Duration::from_millis(100))
        .expect_err("reset must refuse blind rm -rf while live owner holds runtime.json");
    assert!(
        reset_err.to_string().contains("unreachable"),
        "unexpected reset error: {reset_err}"
    );
    assert!(stamp_path.is_file(), "refused reset must not delete stamp");

    // 4. Draining owner that exits within drain_wait -> start_or_reuse waits, then replaces stamp.
    let mut drainer = crate::child_env::command("/bin/sleep", crate::child_env::Kind::Helper)
        .arg("0.15")
        .spawn()
        .unwrap();
    let drainer_pid = drainer.id();
    let drainer_ticks = process_start_ticks(drainer_pid).unwrap().unwrap();
    let draining_stamp = RuntimeStamp {
        pid: drainer_pid,
        boot_id: boot_id.clone(),
        start_time_ticks: drainer_ticks,
        endpoint: endpoint.display().to_string(),
        canonical_root: canonical.display().to_string(),
    };
    fs::write(&stamp_path, serde_json::to_vec(&draining_stamp).unwrap()).unwrap();
    // Reap drainer asynchronously via background thread so it doesn't stay zombie? Wait:
    // inspect_process treats zombie `'Z'` as Exited(Some('Z')) so wait_for_owner_exit detects it immediately!
    match start_or_reuse(&state, &endpoint, Duration::from_secs(2), |_| false).unwrap() {
        StartOrReuse::Started(guard) => {
            let owned = live_owner(&state).unwrap().expect("new owner stamp");
            assert_eq!(owned.pid, std::process::id());
            drop(guard);
        }
        StartOrReuse::Reused(_) => panic!("expected Started after drainer exited"),
    }
    let _ = drainer.wait();

    // 5. Recycled PID (matching pid + boot_id, different start_time_ticks) -> treated as stale & replaced.
    let recycled_stamp = RuntimeStamp {
        pid: sleeper_pid,
        boot_id: boot_id.clone(),
        start_time_ticks: sleeper_ticks.wrapping_add(99).max(1),
        endpoint: endpoint.display().to_string(),
        canonical_root: canonical.display().to_string(),
    };
    fs::write(&stamp_path, serde_json::to_vec(&recycled_stamp).unwrap()).unwrap();
    assert_eq!(live_owner(&state).unwrap(), None);
    match start_or_reuse(&state, &endpoint, Duration::from_millis(100), |_| true).unwrap() {
        StartOrReuse::Started(guard) => drop(guard),
        StartOrReuse::Reused(_) => panic!("recycled PID stamp must not be reused"),
    }

    // 6. Prior boot_id -> treated as stale & replaced.
    let old_boot = RuntimeStamp {
        pid: sleeper_pid,
        boot_id: "00000000-0000-0000-0000-000000000000".to_owned(),
        start_time_ticks: sleeper_ticks,
        endpoint: endpoint.display().to_string(),
        canonical_root: canonical.display().to_string(),
    };
    fs::write(&stamp_path, serde_json::to_vec(&old_boot).unwrap()).unwrap();
    assert_eq!(live_owner(&state).unwrap(), None);
    match start_or_reuse(&state, &endpoint, Duration::from_millis(100), |_| true).unwrap() {
        StartOrReuse::Started(guard) => drop(guard),
        StartOrReuse::Reused(_) => panic!("prior boot stamp must not be reused"),
    }

    // 7. Corrupt / unknown-field stamp -> refused cleanly.
    fs::write(&stamp_path, b"{\"pid\":1,\"unknown\":true}").unwrap();
    assert!(start_or_reuse(&state, &endpoint, Duration::from_millis(50), |_| true).is_err());
    assert!(reset_state(&state, Duration::from_millis(50)).is_err());

    let _ = sleeper.kill();
    let _ = sleeper.wait();
}

#[test]
fn two_node_layout_distinct_role_credentials_and_place_incarnation_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("fleet-dev");
    fs::create_dir_all(&state).unwrap();

    let profile = LocalFleetProfile::default();
    let creds = load_or_create_credentials(&state, &profile.bucket_name).unwrap();
    creds.validate().unwrap();
    // Restart reloads the exact same credentials from `STATE/credentials.json`.
    let creds2 = load_or_create_credentials(&state, &profile.bucket_name).unwrap();
    assert!(creds == creds2, "the persisted credentials changed");

    // Distinct role credentials: control != worker != restore, and permissions match FLT-6 L1 / §12.3.
    assert_ne!(creds.control.access_key_id, creds.worker.access_key_id);
    assert_ne!(creds.worker.access_key_id, creds.restore.access_key_id);
    let mut shared = creds.clone();
    shared.restore.secret_access_key = shared.worker.secret_access_key.clone();
    assert!(
        shared
            .validate()
            .unwrap_err()
            .to_string()
            .contains("distinct credentials")
    );
    assert_ne!(creds.control.access_key_id, creds.restore.access_key_id);
    assert!(creds.control.grants.iter().any(|g| g.inspect));
    assert!(
        !creds
            .worker
            .grants
            .iter()
            .any(|g| g.inspect || g.delete_version)
    );
    assert!(!creds.restore.grants.iter().any(|g| g.write || g.delete));

    let nodes = prepare_node_layout(&state, &profile, &creds, "http://127.0.0.1:19123").unwrap();
    assert_eq!(nodes.len(), 2);

    // Each node has `STATE/nodes/<N>/places/<P>/<incarnation>/`, `objects_cache_bytes = 0`,
    // and worker role credentials.
    for (idx, node) in nodes.iter().enumerate() {
        let expected_id = (idx + 1) as u64;
        assert_eq!(node.node_id, expected_id);
        assert_eq!(node.objects_cache_bytes, 0);
        assert_eq!(node.warmup_budget_bytes, 0);
        assert_eq!(node.role, "worker");
        assert_eq!(node.access_key_id, creds.worker.access_key_id);
        assert_eq!(node.place_host_max, DEFAULT_PLACE_HOST_MAX);
        assert_eq!(node.stop_grace_ms, DEFAULT_STOP_GRACE_MS);
        assert_eq!(node.lost_threshold_ms, DEFAULT_LOST_THRESHOLD_MS);

        let node_dir = state.join("nodes").join(expected_id.to_string());
        let pdirs = PlaceDirs::open(&node_dir).unwrap();
        let (_fd, deferred) = pdirs.create(42, expected_id, |_, _| false).unwrap();
        assert!(deferred.is_empty());
        assert!(
            node_dir
                .join("places")
                .join("42")
                .join(expected_id.to_string())
                .is_dir()
        );
    }

    // With no live owner, `reset_state` safely cleans the managed state tree.
    assert_eq!(live_owner(&state).unwrap(), None);
    reset_state(&state, Duration::from_millis(100)).unwrap();
    assert!(!state.join("bucket").exists());
    assert!(!state.join("nodes").exists());
    assert!(!state.join("control").exists());
    assert!(!state.join("credentials.json").exists());
}

#[test]
fn installed_local_bucket_reopens_named_snapshot() {
    let state = tempfile::tempdir().unwrap();
    let root = state.path().join("bucket");
    let Some(install) = std::env::var_os("HIRSEL_PLACE_TEST_INSTALL") else {
        panic!("the local_bucket law requires the test toolchain installation");
    };
    let bin = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(install)
        .join("libexec/hirsel/local_bucket");
    let profile = LocalFleetProfile::default();
    let mut invalid = profile.clone();
    invalid.objects_cache_bytes = 1;
    match LocalBucketProcess::start(state.path(), &invalid, &bin) {
        Err(error) => assert!(error.to_string().contains("objects-cache=0"), "{error}"),
        Ok((bucket, _)) => {
            bucket.shutdown().unwrap();
            panic!("local_bucket started with an object cache");
        }
    }
    assert!(!root.exists());
    assert!(!state.path().join("credentials.json").exists());

    let (mut bucket, credentials) =
        LocalBucketProcess::start(state.path(), &profile, &bin).unwrap();
    let endpoint = bucket.endpoint.clone();
    let port = bucket.port;
    assert_eq!(endpoint, format!("http://127.0.0.1:{port}"));
    assert_eq!(bucket.command("SNAPSHOT before-restart").unwrap(), "OK");
    bucket.shutdown().unwrap();

    // Catalog enrollment pins the complete endpoint. Refuse an explicit change
    // rather than opening the same bucket under a different identity.
    let wrong = LocalFleetProfile {
        port: if port == 65535 { 65534 } else { port + 1 },
        ..profile.clone()
    };
    match LocalBucketProcess::start(state.path(), &wrong, &bin) {
        Err(error) => assert!(error.to_string().contains("persisted port"), "{error}"),
        Ok((bucket, _)) => {
            bucket.shutdown().unwrap();
            panic!("local_bucket accepted an endpoint change");
        }
    }

    let (mut bucket, reopened) = LocalBucketProcess::start(state.path(), &profile, &bin).unwrap();
    assert!(
        credentials == reopened,
        "the loopback role credentials changed"
    );
    assert_eq!(bucket.endpoint, endpoint);
    let missing = bucket.command("REWIND never-created");
    let restored = bucket.command("REWIND before-restart");
    bucket.shutdown().unwrap();
    assert!(missing.is_err());
    assert_eq!(restored.unwrap(), "OK");
}

#[test]
fn daemon_socket_handles_reset_and_live_reuse_protocol() {
    let Some(boot_id) = current_boot_id().unwrap() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("dev-state");
    fs::create_dir_all(state.join("bucket")).unwrap();
    fs::create_dir_all(state.join("nodes/1/places/7/1")).unwrap();
    let canonical = state.canonicalize().unwrap();
    let sock_path = canonical.join(CONTROL_SOCKET);

    // Spawn a tiny mock daemon listener thread answering Ping -> Pong and Reset -> Ok,
    // while recording a live stamp for a child sleeper that exits when Reset arrives.
    let mut owner_proc = crate::child_env::command("/bin/sleep", crate::child_env::Kind::Helper)
        .arg("30")
        .spawn()
        .unwrap();
    let owner_pid = owner_proc.id();
    let owner_ticks = process_start_ticks(owner_pid).unwrap().unwrap();
    let stamp = RuntimeStamp {
        pid: owner_pid,
        boot_id,
        start_time_ticks: owner_ticks,
        endpoint: sock_path.display().to_string(),
        canonical_root: canonical.display().to_string(),
    };
    fs::write(
        canonical.join(STAMP_FILE),
        serde_json::to_vec(&stamp).unwrap(),
    )
    .unwrap();

    let listener = UnixListener::bind(&sock_path).unwrap();
    let server = std::thread::spawn(move || {
        for incoming in listener.incoming().flatten() {
            let mut stream = incoming;
            let mut line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut line);
            let rpc: DaemonRpc = serde_json::from_str(line.trim()).unwrap();
            match rpc {
                DaemonRpc::Ping => {
                    write_reply(&mut stream, &DaemonReply::Pong).unwrap();
                }
                DaemonRpc::Reset => {
                    write_reply(
                        &mut stream,
                        &DaemonReply::Ok {
                            message: "resetting".to_owned(),
                        },
                    )
                    .unwrap();
                    let _ = owner_proc.kill();
                    let _ = owner_proc.wait();
                    break;
                }
                _ => {}
            }
        }
    });

    assert!(probe_daemon(sock_path.to_str().unwrap()));
    reset_state(&state, Duration::from_secs(2)).unwrap();
    assert!(!state.join("bucket").exists());
    assert!(!state.join("nodes").exists());
    assert_eq!(live_owner(&state).unwrap(), None);
    let _ = server.join();
}

#[test]
fn installed_local_bucket_distinguishes_capacity_profiles() {
    use std::net::{Ipv4Addr, TcpStream};
    use std::process::Stdio;

    let bin = std::env::var_os(LOCAL_BUCKET_BIN_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let install = std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap();
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(install)
                .join("libexec/hirsel/local_bucket")
        });
    let bin = bin.canonicalize().unwrap();
    let request = |port| {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .write_all(b"GET /fleet-dev/item HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut stream = BufReader::new(stream);
        let mut status = String::new();
        stream.read_line(&mut status).unwrap();
        let status: u16 = status.split_whitespace().nth(1).unwrap().parse().unwrap();
        (stream, status)
    };
    let default = LocalFleetProfile::default();
    let constrained = LocalFleetProfile {
        store_share_bytes: Some(48 << 20),
        handler_bytes: Some(2 << 20),
        max_connections: Some(1),
        ..default.clone()
    };
    for (profile, full) in [(&default, false), (&constrained, true)] {
        let state = tempfile::tempdir().unwrap();
        let (bucket, _) = LocalBucketProcess::start(state.path(), profile, &bin).unwrap();
        let (first, ordinary) = request(bucket.port);
        assert_ne!(ordinary, 503);
        let (second, status) = request(bucket.port);
        assert_eq!(status, if full { 503 } else { ordinary });
        drop((first, second));
        bucket.shutdown().unwrap();
    }

    let state = tempfile::tempdir().unwrap();
    let overflowing = LocalFleetProfile {
        handler_bytes: Some(u64::MAX),
        ..constrained
    };
    match LocalBucketProcess::start(state.path(), &overflowing, &bin) {
        Ok((bucket, _)) => {
            bucket.shutdown().unwrap();
            panic!("local_bucket accepted an overflowing handler grant");
        }
        Err(error) => assert!(error.to_string().contains("handler_bytes"), "{error}"),
    }
    assert!(!state.path().join("bucket/port.json").exists());
    assert!(!state.path().join("bucket/index").exists());

    let mut malformed = crate::child_env::command(&bin, crate::child_env::Kind::Helper)
        .current_dir(state.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    malformed
        .stdin
        .take()
        .unwrap()
        .write_all(b"max_connections 0\nSTART\n")
        .unwrap();
    let output = malformed.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(64));
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    assert!(stdout.starts_with("ERROR max_connections"), "{stdout}");
}
