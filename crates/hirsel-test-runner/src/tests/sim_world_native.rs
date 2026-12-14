#[test]
fn sim_world_law1_race_minimizes_and_replays() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"
            sources: [("main.hirsel", "main")],
            dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
            tests: Some(Tests(sources: [], root_limit: Some(4194304), grants: [Tasks], runs: [])),
        "#,
    );
    law.write(
        "app/main.hirsel",
        r#"
type Msg: cross {
    id: u64,
    out: Client[u64]
}

fn sender(take m: Msg) -> u64 waits {
    let Msg(id: id, out: out) = take m
    result.unwrap(conn.send(out, id))
    id
}

@test
fn cross_unit_race(tasks: Tasks) -> Result[(), ()] waits {
    let (tx, rx): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(4, bytes 0))
    let m1 = Msg(id: 1u64, out: conn.client(tx))
    let m2 = Msg(id: 2u64, out: conn.client(tx))
    let u1 = result.unwrap(task.spawn_unit(tasks, bytes 4096, take m1, sender))
    let u2 = result.unwrap(task.spawn_unit(tasks, bytes 4096, take m2, sender))
    let first = result.unwrap(conn.receive(rx))
    let _second = result.unwrap(conn.receive(rx))
    let _ = result.unwrap(task.join(take u1))
    let _ = result.unwrap(task.join(take u2))
    if first == 1u64 { Ok(()) } else { Error(()) }
}
"#,
    );

    let (status, stdout, stderr) = driver.run_sim(
        &law,
        &[
            "test",
            "app",
            "--sim",
            "--seeds",
            "16",
            "--sim-strategy",
            "uniform",
            "--json",
        ],
    );
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let envelope: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let rows = envelope["result"]["tests"].as_array().unwrap();
    assert_eq!(rows.len(), 16);
    let failed = rows
        .iter()
        .find(|row| row["passed"] == false)
        .expect("at least one uniform seed must expose the cross-Unit ordering bug");
    let failing_seed = failed["seed"].as_u64().unwrap();
    let sim = &failed["sim"];
    assert_eq!(sim["minimized"], true, "expected minimization: {failed}");
    assert!(
        sim["minimized_preemptions"].as_u64().unwrap() <= 4,
        "expected <= 4 preemptions after minimization: {failed}"
    );
    let token = sim["token"].as_str().expect("sim replay token");
    assert!(token.starts_with("hsim1:"), "{token}");
    let repro = failed["repro"].as_str().expect("repro command");
    assert!(
        repro.contains(&format!("--sim-replay {token}")),
        "repro should contain replay token: {repro}"
    );

    let seed_arg = failing_seed.to_string();
    let (text_status, text_stdout, text_stderr) = driver.run_sim(
        &law,
        &[
            "test",
            "app",
            "--sim",
            "--seed",
            &seed_arg,
            "--sim-strategy",
            "uniform",
        ],
    );
    assert_eq!(text_status, Some(1), "{text_stdout}\n{text_stderr}");
    let expected_skew = sim["skew_mode"].as_str().unwrap();
    let expected_header = format!(
        "FAILED local/app@1/main/cross_unit_race [sim seed 0x{failing_seed:016x} profile=uniform skew={expected_skew}]"
    );
    assert!(
        text_stdout.contains(&expected_header),
        "missing §1.6 compact header `{expected_header}` in:\n{text_stdout}"
    );
    assert!(
        text_stdout.contains("--sim-replay hsim1:"),
        "missing --sim-replay repro line in:\n{text_stdout}"
    );

    let mut replay_digests = Vec::new();
    for _ in 0..2 {
        let (r_status, r_stdout, r_stderr) =
            driver.run_sim(&law, &["test", "app", "--sim-replay", token, "--json"]);
        assert_eq!(r_status, Some(1), "{r_stdout}\n{r_stderr}");
        let r_env: serde_json::Value = serde_json::from_str(&r_stdout).unwrap();
        let r_row = &r_env["result"]["tests"][0];
        assert_eq!(r_row["passed"], false, "{r_row}");
        assert_eq!(r_row["status"], 1, "{r_row}");
        let digest = r_row["sim"]["trace_digest"]
            .as_str()
            .expect("trace_digest on replay")
            .to_owned();
        assert!(!digest.is_empty(), "{r_row}");
        replay_digests.push(digest);
    }
    assert_eq!(
        replay_digests[0], replay_digests[1],
        "identical --sim-replay token must reproduce identical trace digest"
    );

    let parts: Vec<&str> = token.split(':').collect();
    assert_eq!(parts.len(), 5, "unexpected token format: {token}");
    let drifted = format!(
        "{}:0000000000000000:{}:{}:{}",
        parts[0], parts[2], parts[3], parts[4]
    );
    let (drift_status, drift_stdout, drift_stderr) =
        driver.run_sim(&law, &["test", "app", "--sim-replay", &drifted, "--json"]);
    assert_ne!(
        drift_status,
        Some(0),
        "drifted token must fail without --allow-build-drift: {drift_stdout}\n{drift_stderr}"
    );
    assert!(
        drift_stdout.contains("--allow-build-drift")
            || drift_stderr.contains("--allow-build-drift"),
        "drifted token refusal should mention --allow-build-drift:\n{drift_stdout}\n{drift_stderr}"
    );

    let (allow_status, allow_stdout, allow_stderr) = driver.run_sim(
        &law,
        &[
            "test",
            "app",
            "--sim-replay",
            &drifted,
            "--allow-build-drift",
            "--json",
        ],
    );
    assert_eq!(allow_status, Some(1), "{allow_stdout}\n{allow_stderr}");
    let allow_env: serde_json::Value = serde_json::from_str(&allow_stdout).unwrap();
    let allow_row = &allow_env["result"]["tests"][0];
    assert_eq!(allow_row["passed"], false, "{allow_row}");
    assert_eq!(
        allow_row["sim"]["trace_digest"].as_str(),
        Some(replay_digests[0].as_str()),
        "replay with --allow-build-drift should reproduce the same trace"
    );

    let sweep_digests = |jobs: &str| {
        let (st, out, err) = driver.run_sim(
            &law,
            &[
                "test",
                "app",
                "--sim",
                "--seeds",
                "8",
                "--sim-strategy",
                "uniform",
                "--no-sim-minimize",
                "--rerun",
                "-j",
                jobs,
                "--json",
            ],
        );
        assert_eq!(st, Some(1), "{out}\n{err}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        v["result"]["tests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["seed"].as_u64(),
                    r["passed"].as_bool(),
                    r["sim"]["trace_digest"].as_str().map(str::to_owned),
                )
            })
            .collect::<Vec<_>>()
    };
    let seq = sweep_digests("1");
    let par = sweep_digests("4");
    assert_eq!(seq, par, "-j 4 vs -j 1 must match per-seed trace digests");
    assert!(
        seq.iter().any(|(_, _, d)| d.is_some()),
        "expected failing seed trace_digest in -j comparison"
    );
}

#[test]
fn sim_world_law6_whole_world_deadlock_stops_fast() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"
            sources: [("main.hirsel", "main")],
            dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
            tests: Some(Tests(sources: [], root_limit: Some(4194304), grants: [Tasks], runs: [])),
        "#,
    );
    law.write(
        "app/main.hirsel",
        r#"
fn waiter(take tx: Client[u64]) -> u64 waits {
    let (peer_tx, peer_rx): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(1, bytes 0))
    let v = result.unwrap(conn.receive(peer_rx))
    result.unwrap(conn.send(peer_tx, v))
    result.unwrap(conn.send(tx, v))
    v
}

@test
fn mutual_deadlock(tasks: Tasks) -> Result[(), ()] waits {
    let (tx, rx): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(1, bytes 0))
    let child = result.unwrap(task.spawn_unit(tasks, bytes 4096, take tx, waiter))
    let _ = result.unwrap(conn.receive(rx))
    let _ = result.unwrap(task.join(take child))
    Ok(())
}
"#,
    );

    let (status, stdout, stderr) = driver.run_sim(
        &law,
        &[
            "test",
            "app",
            "--sim",
            "--seed",
            "0",
            "--no-sim-minimize",
            "--test-timeout",
            "10",
            "--json",
        ],
    );
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let envelope: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let row = &envelope["result"]["tests"][0];
    assert_eq!(row["passed"], false, "{row}");
    assert_eq!(
        row["timed_out"], false,
        "deadlock must not hit watchdog: {row}"
    );
    assert_eq!(row["status"], 102, "expected SimDeadlock exit 102: {row}");
    let failure_json = serde_json::to_string(&row["failure"]).unwrap();
    assert!(
        failure_json.contains("SimDeadlock"),
        "expected SimDeadlock in failure payload: {row}"
    );
    let wall_ms = row["wall_ms"].as_f64().unwrap();
    assert!(
        wall_ms < 2000.0,
        "whole-world deadlock should terminate immediately without waiting for timeout, took {wall_ms}ms: {row}"
    );
}

#[test]
fn sim_world_law7_boundaries_providers_parallel_and_cache() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    let cache_dir = law.path("sim-cache");

    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"
            sources: [("main.hirsel", "main")],
            dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
        "#,
    );
    law.write(
        "app/main.hirsel",
        r#"
fn worker(take n: u64) -> u64 {
    n + 1u64
}

@test
fn auto_world_providers(tasks: Tasks, c: Clock, d: Dir, _n: Net) -> Result[(), ()] waits {
    let t0 = host.mono_ns(c)
    result.unwrap(host.mkdir(d, "sub"))
    let child = result.unwrap(task.spawn_unit(tasks, bytes 4096, 41u64, worker))
    let got = result.unwrap(task.join(take child))
    assert(got == 42u64)
    assert(host.mono_ns(c) >= t0)
    Ok(())
}
"#,
    );

    let (status, stdout, stderr) = driver.run_sim(
        &law,
        &[
            "test",
            "app",
            "--set",
            "tests.root_limit=4194304",
            "--grant",
            "Tasks",
            "--sim",
            "--seed",
            "0",
            "--sim-skew",
            "off",
            "--test-cache",
            cache_dir.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    let env_off: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(env_off["result"]["tests"][0]["source"], "executed");
    assert_eq!(env_off["result"]["tests"][0]["passed"], true);

    let (status_b, stdout_b, stderr_b) = driver.run_sim(
        &law,
        &[
            "test",
            "app",
            "--set",
            "tests.root_limit=4194304",
            "--grant",
            "Tasks",
            "--sim",
            "--seed",
            "0",
            "--sim-skew",
            "bounded",
            "--test-cache",
            cache_dir.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(status_b, Some(0), "{stdout_b}\n{stderr_b}");
    let env_bounded: serde_json::Value = serde_json::from_str(&stdout_b).unwrap();
    assert_eq!(
        env_bounded["result"]["tests"][0]["source"], "executed",
        "different --sim-skew must miss cache"
    );

    let (status_w, stdout_w, stderr_w) = driver.run_sim(
        &law,
        &[
            "test",
            "app",
            "--set",
            "tests.root_limit=4194304",
            "--grant",
            "Tasks",
            "--sim",
            "--seed",
            "0",
            "--sim-skew",
            "bounded",
            "--test-cache",
            cache_dir.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(status_w, Some(0), "{stdout_w}\n{stderr_w}");
    let env_warm: serde_json::Value = serde_json::from_str(&stdout_w).unwrap();
    assert_eq!(env_warm["result"]["tests"][0]["source"], "cached");

    let run_seeds = |jobs: &str| {
        let (st, out, err) = driver.run_sim(
            &law,
            &[
                "test",
                "app",
                "--set",
                "tests.root_limit=4194304",
                "--grant",
                "Tasks",
                "--sim",
                "--seeds",
                "4",
                "--rerun",
                "-j",
                jobs,
                "--json",
            ],
        );
        assert_eq!(st, Some(0), "{out}\n{err}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        v["result"]["tests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["seed"].as_u64(),
                    r["passed"].as_bool(),
                    r["status"].as_i64(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(run_seeds("1"), run_seeds("4"));

    law.manifest(
        "host_grant_app",
        "local/host_grant_app",
        "1.0.0",
        r#"
            sources: [("main.hirsel", "main")],
            dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
            tests: Some(Tests(sources: [], root_limit: Some(4194304), grants: [Clock], runs: [])),
        "#,
    );
    law.write(
        "host_grant_app/main.hirsel",
        r#"
@test
fn uses_host_clock(c: Clock) -> Result[(), ()] {
    let _ = host.mono_ns(c)
    Ok(())
}
"#,
    );

    let (hg_status, hg_out, hg_err) = driver.run_sim(
        &law,
        &["test", "host_grant_app", "--sim", "--seed", "0", "--json"],
    );
    assert_eq!(hg_status, Some(1), "{hg_out}\n{hg_err}");
    assert!(
        hg_out.contains("SimHostGrant"),
        "expected SimHostGrant refusal: {hg_out}\n{hg_err}"
    );

    for run_idx in 0..2 {
        let (ok_status, ok_out, ok_err) = driver.run_sim(
            &law,
            &[
                "test",
                "host_grant_app",
                "--sim",
                "--seed",
                "0",
                "--allow-host-grants",
                "--test-cache",
                cache_dir.to_str().unwrap(),
                "--json",
            ],
        );
        assert_eq!(ok_status, Some(0), "run {run_idx}: {ok_out}\n{ok_err}");
        let env: serde_json::Value = serde_json::from_str(&ok_out).unwrap();
        let row = &env["result"]["tests"][0];
        assert_eq!(row["passed"], true, "{row}");
        assert_eq!(row["verdict"], "host-nondeterministic", "{row}");
        assert_eq!(
            row["source"], "executed",
            "host-nondeterministic run must never cache (run {run_idx}): {row}"
        );
    }

    for file in ["box.wasm", "wasi.hirsel"] {
        law.write(
            &format!("foreign_app/{file}"),
            std::fs::read(law.libraries.join("programs/wasm_laws").join(file)).unwrap(),
        );
    }
    law.write("foreign_app/laws.hirsel", "pub opaque type Box {}\n");
    law.write(
        "foreign_app/native.hirsel",
        "pub fn straight(f: Foreign[laws.Box]) -> i32\n",
    );
    law.write(
        "foreign_app/tests.hirsel",
        r#"
@test
fn contained_wasm(f: Foreign[laws.Box]) -> Result[(), ()] {
    if native.straight(f) == 2000i32 { Ok(()) } else { Error(()) }
}
"#,
    );
    law.manifest(
        "foreign_app",
        "local/foreign_app",
        "1.0.0",
        r#"
            sources: [("laws.hirsel", "laws"), ("native.hirsel", "native"), ("wasi.hirsel", "wasi")],
            dependencies: [],
            foreign: Some([("native", Contained(symbols: "hwl_", file: "box.wasm",
                sha256: "26756c9074e87111481baa47b25529b4c67a741c4644c4651cb8e31680349900",
                imports: Some([("wasi_snapshot_preview1", "wasi")])))]),
            tests: Some(Tests(sources: [("tests.hirsel", "tests")], root_limit: Some(67108864),
                grants: [Foreign("local/foreign_app@1/laws/Box")], runs: [])),
        "#,
    );
    let (wasm_st, wasm_out, wasm_err) = driver.run_sim(
        &law,
        &["test", "foreign_app", "--sim", "--seed", "0", "--json"],
    );
    assert_eq!(
        wasm_st,
        Some(0),
        "contained Wasm must be admitted under --sim: {wasm_out}\n{wasm_err}"
    );

    let native_target = hirsel_core_driver::host::HOST_TARGET.triple();
    let (archive_file, archive_sha) = match hirsel_core_driver::host::HOST_TARGET.object_format() {
        hirsel_core_layout::ObjectFormat::MachO => (
            "libffi_laws-aarch64-apple-darwin.a",
            "fdea66ce7e912319569c743959134a975b3f9aa88496a015b6d39fadb850d1d5",
        ),
        hirsel_core_layout::ObjectFormat::Elf => (
            "libffi_laws.a",
            "ec5823989814d3ab5a0554b291f00720d91e3bcd9a4c952b01a02d9208cea7db",
        ),
    };
    let ffi_dir = law.libraries.join("programs/ffi_laws");
    law.write(
        &format!("native_foreign_app/{archive_file}"),
        std::fs::read(ffi_dir.join(archive_file)).unwrap(),
    );
    law.write(
        "native_foreign_app/laws.hirsel",
        std::fs::read(ffi_dir.join("laws.hirsel")).unwrap(),
    );
    law.write(
        "native_foreign_app/native.hirsel",
        std::fs::read(ffi_dir.join("native.hirsel")).unwrap(),
    );
    law.write(
        "native_foreign_app/tests.hirsel",
        r#"
@test
fn native_call(f: Foreign[laws.Laws]) -> Result[(), ()] {
    let _ = native.touch(f)
    Ok(())
}
"#,
    );
    law.manifest(
        "native_foreign_app",
        "local/native_foreign_app",
        "1.0.0",
        &format!(
            r#"
                sources: [("laws.hirsel", "laws"), ("native.hirsel", "native")],
                dependencies: [],
                foreign: Some([("native", Native(symbols: "hfl_", archives: [
                    ArchiveFile(target: {native_target:?}, file: {archive_file:?}, sha256: {archive_sha:?}),
                ]))]),
                tests: Some(Tests(sources: [("tests.hirsel", "tests")], root_limit: Some(67108864),
                    grants: [Foreign("local/native_foreign_app@1/laws/Laws")], runs: [])),
            "#
        ),
    );
    let (nf_st, nf_out, nf_err) = driver.run_sim(
        &law,
        &[
            "test",
            "native_foreign_app",
            "--sim",
            "--seed",
            "0",
            "--allow-host-grants",
            "--grant",
            "Foreign=local/native_foreign_app@1/laws/Laws",
            "--json",
        ],
    );
    assert_eq!(
        nf_st,
        Some(1),
        "native foreign must be refused under --sim: {nf_out}\n{nf_err}"
    );
    assert!(
        nf_out.contains("SimForeign"),
        "expected SimForeign refusal: {nf_out}\n{nf_err}"
    );
}

#[test]
fn sim_world_s5_stdlib_control_plane_across_units() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "s5_app",
        "local/s5_app",
        "1.0.0",
        r#"
            sources: [("main.hirsel", "main")],
            dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
        "#,
    );
    law.write(
        "s5_app/main.hirsel",
        r#"
type TcpJob: cross {
    sock: Socket,
    clock: Clock,
    done: Client[u64]
}

fn tcp_peer_unit(take job: TcpJob) -> u64 waits {
    let TcpJob(sock: take sock, clock, done) = take job
    let (take r_half, take w_half) = net.split(take sock)
    let mut r = take r_half
    let _ = take w_half
    let mut buf: Bytes = list.with_capacity(16)
    let now = host.mono_ns(clock)
    // First recv must time out while the link is stalled.
    let stalled_out = match host.recv_bounded(mut r, mut buf, 4, At(clock, now + 5_000_000)) {
        Error(TimedOut) => true,
        _ => false,
    }
    assert(stalled_out)
    // Signal root to restore the link, then receive the 4 bytes cleanly.
    result.unwrap(conn.send(done, 1u64))
    let got = result.unwrap(host.recv_bounded(mut r, mut buf, 4, At(clock, now + 50_000_000)))
    assert(got == 4u64)
    assert(buf == b"ping")
    let _ = take r
    got
}

type UdpJob: cross {
    sock: UdpSocket,
    clock: Clock,
    done: Client[u64]
}

fn udp_peer_unit(take job: UdpJob) -> u64 waits {
    let UdpJob(sock: take sock, clock, done) = take job
    let mut s = take sock
    let mut data: Bytes = list.with_capacity(64)
    let mut packets: List[UdpPacket] = list.with_capacity(4)
    let now = host.mono_ns(clock)
    // First datagram was cut: recv times out at +2ms.
    let cut_timed_out = match host.udp_recv(mut s, mut data, mut packets, At(clock, now + 2_000_000)) {
        Error(TimedOut) => true,
        _ => false,
    }
    assert(cut_timed_out)
    result.unwrap(conn.send(done, 1u64))
    let got = result.unwrap(host.udp_recv(mut s, mut data, mut packets, At(clock, now + 20_000_000)))
    assert(got == 1u64)
    assert(data == b"ok")
    let _ = take s
    got
}

@test
fn net_and_udp_control_across_units(tasks: Tasks, c: Clock, n: Net) -> Result[(), ()] waits {
    let ip = net.LOCALHOST_V4
    // Configure WorldSimNet latency & allowances through std.sim.net.
    result.unwrap(std.sim.net.configure(
        n,
        std.sim.net.Config(queue_bytes: 65536, fragment_bytes: 65536, latency_ns: 1_000_000),
    ))
    result.unwrap(std.sim.net.set_allowances(
        n,
        std.sim.net.Allowances(
            tcp_kernel_bytes: 65536,
            udp_kernel_bytes: 65536,
            busy_poll_us: 50u32,
            hw_timestamps: true,
            os_profile: std.sim.net.LinuxProfile,
        ),
    ))

    // Cross-Unit TCP socket handoff (Law 2: zero UnitSocket) + Stall cut + restore.
    let (take listener, addr) = result.unwrap(host.listen(n, net.localhost(0), 4))
    let mut l = take listener
    let (take client_r, take client_w) = net.split(result.unwrap(host.connect(n, addr, Never)))
    let _ = take client_r
    let mut client = take client_w
    let (take server_sock, _) = result.unwrap(host.accept(mut l, Never))

    result.unwrap(std.sim.net.cut(n, ip, ip, std.sim.net.Stall))
    let (tx, rx): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(2, bytes 0))
    let child = result.unwrap(task.spawn_unit(
        tasks,
        bytes 65536,
        TcpJob(sock: take server_sock, clock: c, done: conn.client(tx)),
        tcp_peer_unit,
    ))
    let _ = result.unwrap(conn.receive(rx))
    result.unwrap(std.sim.net.restore(n, ip, ip))
    assert(result.unwrap(host.send_pair(mut client, b"ping", b"", At(c, host.mono_ns(c) + 50_000_000))) == 4u64)
    assert(result.unwrap(task.join(take child)) == 4u64)

    // Connection-level abort resets both ends.
    let c2 = result.unwrap(host.connect(n, addr, Never))
    let (take s2_sock, c2_addr) = result.unwrap(host.accept(mut l, Never))
    let (take s2_r, take s2_w) = net.split(take s2_sock)
    let mut s2 = take s2_r
    let _ = take s2_w
    result.unwrap(std.sim.net.abort(n, c2_addr, addr))
    let mut tmp: Bytes = list.with_capacity(8)
    let is_reset = match host.recv_bounded(mut s2, mut tmp, 4, At(c, host.mono_ns(c) + 60_000_000)) {
        Error(Reset) => true,
        _ => false,
    }
    assert(is_reset)
    let _ = take s2
    let _ = take c2
    let _ = take client
    let _ = take l

    // Cross-Unit UDP handoff + std.sim.udp.link(Cut) + std.sim.udp.restore.
    let opts = UdpOptions(slots: 16, slot_bytes: 1536, recv_bytes: 0, send_bytes: 0, busy_poll_us: 0, stamps: None)
    let (take recv_udp, udp_addr) = result.unwrap(host.udp_bind(n, net.localhost(0), opts))
    let (take send_udp_h, _) = result.unwrap(host.udp_bind(n, net.localhost(0), opts))
    let mut send_udp = take send_udp_h
    result.unwrap(std.sim.udp.link(n, ip, ip, std.sim.udp.Cut))
    let (utx, urx): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(2, bytes 0))
    let uchild = result.unwrap(task.spawn_unit(
        tasks,
        bytes 65536,
        UdpJob(sock: take recv_udp, clock: c, done: conn.client(utx)),
        udp_peer_unit,
    ))
    let mut pkt_data: Bytes = list.with_capacity(4)
    list.append(mut pkt_data, b"no")
    let mut txs: List[UdpTx] = list.with_capacity(1)
    list.push(mut txs, UdpTx(to: udp_addr, at: 0, len: 2, ecn: 0, dscp: 0))
    assert(result.unwrap(host.udp_send(mut send_udp, pkt_data, txs, Never)) == 1u64)
    let _ = result.unwrap(conn.receive(urx))
    result.unwrap(std.sim.udp.restore(n, ip, ip))
    let mut ok_data: Bytes = list.with_capacity(4)
    list.append(mut ok_data, b"ok")
    assert(result.unwrap(host.udp_send(mut send_udp, ok_data, txs, Never)) == 1u64)
    assert(result.unwrap(task.join(take uchild)) == 1u64)
    let _ = take send_udp
    Ok(())
}

fn fs_writer_unit(take d: Dir) -> u64 waits {
    let mut f = result.unwrap(host.open(d, "unsynced.txt", CreateNew))
    result.unwrap(host.write(mut f, b"ephemeral"))
    result.unwrap(host.close(take f))
    1u64
}

@test
fn fs_control_across_units(tasks: Tasks, d: Dir) -> Result[(), ()] waits {
    let mut f = result.unwrap(host.open(d, "synced.txt", CreateNew))
    result.unwrap(host.write(mut f, b"durable"))
    result.unwrap(host.sync(mut f))
    result.unwrap(host.close(take f))
    result.unwrap(host.sync_dir(d))

    let child = result.unwrap(task.spawn_unit(tasks, bytes 65536, d, fs_writer_unit))
    assert(result.unwrap(task.join(take child)) == 1u64)

    // Hard power cut keeps synced.txt and drops unsynced.txt.
    result.unwrap(std.sim.fs.power_cut_dir(d))
    let mut rf = result.unwrap(host.open(d, "synced.txt", Read))
    let mut got: Bytes = list.with_capacity(16)
    let _ = result.unwrap(host.read(mut rf, mut got))
    result.unwrap(host.close(take rf))
    assert(got == b"durable")
    let missing = match host.open(d, "unsynced.txt", Read) {
        Error(NotFound) => true,
        _ => false,
    }
    assert(missing)

    // Inject durable bit rot and read back structured receipts via receipts_dir.
    assert(result.unwrap(std.sim.fs.rot_dir(d)))
    let mut receipts: List[std.sim.world.Receipt] = list.new()
    result.unwrap(std.sim.fs.receipts_dir(d, mut receipts))
    assert(list.len(receipts) >= 1u64)
    let mut saw_rot = false
    for r in receipts {
        if let Some(std.sim.world.Rot) = r.fault {
            saw_rot = true
        }
    }
    assert(saw_rot)

    // Also verify torn_writes_dir and name_changes_dir query cleanly after crash_dir.
    let mut tmp = result.unwrap(host.open(d, "temp.txt", CreateNew))
    result.unwrap(host.close(take tmp))
    result.unwrap(std.sim.fs.crash_dir(d))
    let mut torn: List[std.sim.world.Receipt] = list.new()
    result.unwrap(std.sim.fs.torn_writes_dir(d, mut torn))
    let _changes = result.unwrap(std.sim.fs.name_changes_dir(d))
    Ok(())
}

type ClockJob: cross {
    clock: Clock,
    rx: Client[u64]
}

fn clock_peer_unit(take job: ClockJob) -> u64 waits {
    let ClockJob(clock, rx) = take job
    host.sleep_until(clock, 10_000_000)
    let t = host.mono_ns(clock)
    result.unwrap(conn.send(rx, t))
    t
}

@test
fn clock_and_skew_control_across_units(tasks: Tasks, c: Clock, n: Net) -> Result[(), ()] waits {
    result.unwrap(std.sim.world.set_skew(n, std.sim.world.SkewOff))
    result.unwrap(std.sim.world.set_clock_step(n, 0, 1_000_000, 5_000_000))
    result.unwrap(std.sim.world.set_clock_drift(n, 0, 500))
    let (tx, rx): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(2, bytes 0))
    let child = result.unwrap(task.spawn_unit(
        tasks,
        bytes 65536,
        ClockJob(clock: c, rx: conn.client(tx)),
        clock_peer_unit,
    ))
    let peer_t = result.unwrap(conn.receive(rx))
    let root_t = host.mono_ns(c)
    assert(peer_t >= 10_000_000)
    assert(root_t >= peer_t)
    let _ = result.unwrap(task.join(take child))

    // Enable bounded skew and verify causal monotonicity still holds across Units.
    result.unwrap(std.sim.world.set_skew(n, std.sim.world.SkewBounded))
    let t1 = host.mono_ns(c)
    let (tx2, rx2): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(2, bytes 0))
    let child2 = result.unwrap(task.spawn_unit(
        tasks,
        bytes 65536,
        ClockJob(clock: c, rx: conn.client(tx2)),
        clock_peer_unit,
    ))
    let t2 = result.unwrap(conn.receive(rx2))
    assert(t2 >= t1)
    let _ = result.unwrap(task.join(take child2))
    Ok(())
}

type DriveArg: send {
    clocks: std.sim.world.Clocks,
    tasks: Tasks
}

fn drive_legacy(take d: DriveArg) waits {
    let DriveArg(clocks: take cs, tasks) = take d
    std.sim.world.drive(take cs, tasks)
}

@test
fn legacy_single_unit_clocks_stay_intact(tasks: Tasks) -> Result[(), ()] waits {
    let (take made, c0) = std.sim.world.new(7, 100, 0)
    let mut w = take made
    let mut cs = std.sim.world.clocks(mut w)
    let (idx, c1) = std.sim.world.drifting(mut cs, 100, 0, 500000)
    std.sim.world.step_at(mut cs, idx, 1000, 200)
    let driver = task.spawn(tasks, bytes 65536, DriveArg(clocks: take cs, tasks), drive_legacy)
    host.sleep_until(c0, 1100)
    assert(host.mono_ns(c0) == 1100)
    assert(host.mono_ns(c1) == 1800)
    result.unwrap(task.join(take driver))
    Ok(())
}
"#,
    );

    let (status, stdout, stderr) = driver.run_sim(
        &law,
        &[
            "test",
            "s5_app",
            "--set",
            "tests.root_limit=16777216",
            "--grant",
            "Tasks",
            "--sim",
            "--seed",
            "0",
            "--sim-skew",
            "off",
            "--json",
        ],
    );
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    let envelope: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let rows = envelope["result"]["tests"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "expected all 4 S5 tests to run: {stdout}");
    for row in rows {
        assert_eq!(row["passed"], true, "S5 test failed: {row}");
    }
}
#[test]
fn cores_conservation_under_sim() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [],"#,
    );
    law.write(
        "app/main.hirsel",
        concat!(
            include_str!("../../../../core/front/fixtures/recording/cores.hirsel"),
            r#"
@test
fn cores_budget(tasks: Tasks, c: Cores) -> Result[(), ()] waits {
    check_cores(tasks, c)
    Ok(())
}
"#
        ),
    );
    for backend in ["cranelift", "llvm"] {
        let (status, stdout, stderr) = driver.run_sim(
            &law,
            &[
                "test",
                "app",
                "--backend",
                backend,
                "--sim",
                "--seed",
                "7",
                "--set",
                "tests.root_limit=1048576",
                "--grant",
                "Tasks",
                "--grant",
                "Cores=1",
                "--exact",
                "local/app@1/main/cores_budget",
                "--json",
            ],
        );
        assert_eq!(status, Some(0), "{backend}: {stdout}\n{stderr}");
        let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let tests = report["result"]["tests"].as_array().unwrap();
        assert_eq!(tests.len(), 1, "{backend}: {report}");
        assert_eq!(tests[0]["passed"], true, "{backend}: {report}");
        assert_eq!(tests[0]["seed"], 7, "{backend}: {report}");
    }
}
