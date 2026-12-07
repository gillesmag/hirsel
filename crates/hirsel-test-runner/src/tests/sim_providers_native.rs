#[test]
fn sim_clock_cacheable_auto_advances_and_host_clock_stays_live() {
    use crate::test_run::{Runner, Source, TestCache};
    use hirsel_pkg::grant::SimClock;

    if std::env::var_os("LD_LIBRARY_PATH").is_some() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.env_remove("LD_LIBRARY_PATH");
        hirsel_test_platform::process::run_exactly(
            child,
            "test_run::tests::sim_clock_cacheable_auto_advances_and_host_clock_stays_live",
        );
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let source = r#"
fn sleep_and_report(take c: Clock, target: u64) -> u64 waits {
    host.sleep_until(c, target)
    host.mono_ns(c)
}

@test
fn clock_multi_task(c: Clock, tasks: Tasks) -> Result[(), ()] waits {
    let start_mono = host.mono_ns(c)
    let start_wall = host.wall_ms(c)
    assert(start_mono == 1000000u64)
    assert(start_wall == 1700000000000u64)
    let late = task.spawn(tasks, bytes 65536, (c, start_mono + 5000000000u64), fn(take p: (Clock, u64)) -> u64 waits {
        sleep_and_report(p.0, p.1)
    })
    let early = task.spawn(tasks, bytes 65536, (c, start_mono + 2000000000u64), fn(take p: (Clock, u64)) -> u64 waits {
        sleep_and_report(p.0, p.1)
    })
    let first = result.unwrap(task.join(take early))
    let second = result.unwrap(task.join(take late))
    assert(first == start_mono + 2000000000u64)
    assert(second == start_mono + 5000000000u64)
    assert(host.mono_ns(c) == start_mono + 5000000000u64)
    assert(host.boot_ns(c) == start_mono + 5000000000u64)
    Ok(())
}

@test
fn clock_reads(c: Clock) -> Result[(), ()] {
    let _ = host.mono_ns(c)
    Ok(())
}

fn denied[T](r: Result[T, IoError]) -> bool {
    match r {
        Error(Denied) => true,
        _ => false,
    }
}

// Entries made in shuffled order list in name order, whatever the host's readdir
// order: one-byte names, so each record is its kind, a two-byte length and the name.
@test
fn sim_dir_lists_in_name_order(d: Dir) -> Result[(), ()] waits {
    result.unwrap(host.mkdir(d, "d"))
    result.unwrap(host.mkdir(d, "b"))
    result.unwrap(host.mkdir(d, "a"))
    result.unwrap(host.mkdir(d, "c"))
    let mut h = result.unwrap(host.entries(d, None))
    let mut buf: Bytes = list.with_capacity(4096)
    assert(result.unwrap(host.next_entries(mut h, mut buf)) == 4u64)
    assert(list.len(buf) == 16u64)
    assert(buf[3] == b'a' && buf[7] == b'b' && buf[11] == b'c' && buf[15] == b'd')
    let s = result.unwrap(host.stat(d, "c"))
    assert(s.modified_ns == 0 && s.size == 0u64)
    assert(denied(host.open_dir(d, "..")))
    assert(denied(host.open(d, "/etc/passwd", Read)))
    Ok(())
}

@test
fn telemetry_emits(t: Telemetry, c: Clock) -> Result[(), ()] {
    telemetry.emit(t, telemetry.Name(id: 1u32), host.mono_ns(c))
    telemetry.open(t, telemetry.SpanId(id: 9u64))
    telemetry.close(t, telemetry.SpanId(id: 9u64), telemetry.Name(id: 2u32), 0u64)
    Ok(())
}
"#;
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(prog4_request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let cache = TestCache::open(&dir.path().join("passes")).unwrap();
    let test = |name: &str| DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
    let base = native_options(Backend::Cranelift, dir.path());

    // SimClock is cacheable and auto-advances across virtual sleeps instantaneously.
    let mut sim = base.clone();
    sim.root_limit = 4 * 1024 * 1024;
    sim.grant_mask = 1 << grant_kind("Tasks").unwrap();
    sim.sim_providers.clock = Some(SimClock {
        start_mono_ns: 1_000_000,
        start_wall_ms: 1_700_000_000_000,
    });
    let (cold, source) = TestProduct(&product)
        .run_test_reusing(
            &test("clock_multi_task"),
            &sim,
            None,
            &Runner::Native,
            Some(&cache),
            false,
        )
        .unwrap();
    assert_eq!(source, Source::Executed);
    assert!(cold.passed(), "{cold:?}");

    let (warm, source) = TestProduct(&product)
        .run_test_reusing(
            &test("clock_multi_task"),
            &sim,
            None,
            &Runner::Native,
            Some(&cache),
            false,
        )
        .unwrap();
    assert_eq!(source, Source::Cached);
    assert!(warm.passed(), "{warm:?}");

    // Same test bound to SimClock is cacheable; bound to host Clock stays live.
    let mut sim_simple = base.clone();
    sim_simple.sim_providers.clock = Some(SimClock {
        start_mono_ns: 42,
        start_wall_ms: 99,
    });
    let (r1, s1) = TestProduct(&product)
        .run_test_reusing(
            &test("clock_reads"),
            &sim_simple,
            None,
            &Runner::Native,
            Some(&cache),
            false,
        )
        .unwrap();
    assert_eq!(s1, Source::Executed);
    assert!(r1.passed(), "{r1:?}");
    let (r2, s2) = TestProduct(&product)
        .run_test_reusing(
            &test("clock_reads"),
            &sim_simple,
            None,
            &Runner::Native,
            Some(&cache),
            false,
        )
        .unwrap();
    assert_eq!(s2, Source::Cached);
    assert!(r2.passed(), "{r2:?}");

    // Tier 2: a SimTelemetry entry links its trampoline binding, runs, and caches.
    let mut sim_telemetry = sim_simple.clone();
    sim_telemetry.sim_providers.telemetry = Some(hirsel_pkg::grant::SimTelemetry);
    for expected in [Source::Executed, Source::Cached] {
        let (outcome, source) = TestProduct(&product)
            .run_test_reusing(
                &test("telemetry_emits"),
                &sim_telemetry,
                None,
                &Runner::Native,
                Some(&cache),
                false,
            )
            .unwrap();
        assert_eq!(source, expected);
        assert!(outcome.passed(), "{outcome:?}");
    }

    // Tier 2 SimDir: two executions see the same name order and fixed metadata
    // (asserted inside the test), and the binding caches.
    let mut sim_dir = base.clone();
    sim_dir.directories = vec![hirsel_core_ids::launch::SIM_DIR_SLOT.into()];
    for (cache, expected) in [
        (None, Source::Executed),
        (Some(&cache), Source::Executed),
        (Some(&cache), Source::Cached),
    ] {
        let (outcome, source) = TestProduct(&product)
            .run_test_reusing(
                &test("sim_dir_lists_in_name_order"),
                &sim_dir,
                None,
                &Runner::Native,
                cache,
                false,
            )
            .unwrap();
        assert_eq!(source, expected);
        assert!(outcome.passed(), "{outcome:?}");
    }

    let mut host = base;
    host.grant_mask = 1 << grant_kind("Clock").unwrap();
    let (h1, hs1) = TestProduct(&product)
        .run_test_reusing(
            &test("clock_reads"),
            &host,
            None,
            &Runner::Native,
            Some(&cache),
            false,
        )
        .unwrap();
    assert_eq!(hs1, Source::Executed);
    assert!(h1.passed(), "{h1:?}");
    let (h2, hs2) = TestProduct(&product)
        .run_test_reusing(
            &test("clock_reads"),
            &host,
            None,
            &Runner::Native,
            Some(&cache),
            false,
        )
        .unwrap();
    assert_eq!(hs2, Source::Executed);
    assert!(h2.passed(), "{h2:?}");
}

/// Hand-computed oracle for `SimRandom` from the plan's seed formula:
/// `H("hirsel.test-sim-rand.v1", [seed_le, param_ordinal_le])` -> LE u64 -> SplitMix64.
fn hand_sim_random_bytes(seed: u64, param_ordinal: u64, len: usize) -> Vec<u8> {
    let digest = ContentHash::of_parts(
        "hirsel.test-sim-rand.v1",
        [&seed.to_le_bytes()[..], &param_ordinal.to_le_bytes()[..]],
    );
    let mut state = u64::from_le_bytes([
        digest.0[0],
        digest.0[1],
        digest.0[2],
        digest.0[3],
        digest.0[4],
        digest.0[5],
        digest.0[6],
        digest.0[7],
    ]);
    let mut out = vec![0u8; len];
    for chunk in out.chunks_mut(8) {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut word = state;
        word = (word ^ (word >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        word = (word ^ (word >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let bytes = (word ^ (word >> 31)).to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    out
}

fn hirsel_byte_checks(var: &str, expected: &[u8]) -> String {
    expected
        .iter()
        .enumerate()
        .map(|(i, byte)| format!("    assert({var}[{i}] == {byte}u8)\n"))
        .collect()
}

#[test]
fn sim_random_and_clock_match_seed_oracle_and_vary_cache_key_by_seed() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    // Parameter ordinals: e=0, c=1, r0=2, r1=3.
    let s7_r0 = hand_sim_random_bytes(7, 2, 16);
    let s7_r1 = hand_sim_random_bytes(7, 3, 16);
    let s8_r0 = hand_sim_random_bytes(8, 2, 16);
    let s8_r1 = hand_sim_random_bytes(8, 3, 16);
    assert_ne!(s7_r0, s7_r1);
    assert_ne!(s7_r0, s8_r0);

    let source = format!(
        r#"
@test
fn sim_entry(e: Env, c: Clock, r0: Random, r1: Random) -> Result[(), ()] waits {{
    assert(host.mono_ns(c) == 5000u64)
    assert(host.wall_ms(c) == 1700000000000u64)
    host.sleep_until(c, 15000u64)
    assert(host.mono_ns(c) == 15000u64)
    assert(host.boot_ns(c) == 15000u64)
    assert(host.wall_ms(c) == 1700000000000u64)
    let mut b0: Bytes = list.with_capacity(16)
    host.random(r0, mut b0)
    assert(list.len(b0) == 16)
    let mut b1: Bytes = list.with_capacity(16)
    host.random(r1, mut b1)
    assert(list.len(b1) == 16)
    match std.sim.world.test_seed(e) {{
        Some(7) => {{
{s7_0}{s7_1}            Ok(())
        }},
        Some(8) => {{
{s8_0}{s8_1}            Ok(())
        }},
        _ => fail("unexpected seed"),
    }}
}}
"#,
        s7_0 = hirsel_byte_checks("b0", &s7_r0),
        s7_1 = hirsel_byte_checks("b1", &s7_r1),
        s8_0 = hirsel_byte_checks("b0", &s8_r0),
        s8_1 = hirsel_byte_checks("b1", &s8_r1),
    );
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],"#,
    );
    law.write("app/main.hirsel", source);

    let cache = law.path("sim-passes");
    let run = |extra: &[&str]| {
        let mut args = vec![
            "test",
            "app",
            "--set",
            "tests.root_limit=1048576",
            "--grant",
            "SimClock=5000,1700000000000",
            "--grant",
            "SimRandom",
            "--test-cache",
            cache.to_str().unwrap(),
            "--json",
        ];
        args.extend(extra);
        let (status, stdout, stderr) = driver.run(&law, &args);
        assert_eq!(status, Some(0), "{stdout}\n{stderr}");
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take()
    };

    // Explain confirms eligibility and distinct cache keys for seeds 7 vs 8.
    let plan7 = run(&["--seed", "7", "--explain"]);
    let plan8 = run(&["--seed", "8", "--explain"]);
    assert_eq!(plan7["tests"][0]["eligible"], true, "{plan7}");
    assert_eq!(plan8["tests"][0]["eligible"], true, "{plan8}");
    assert_ne!(
        plan7["tests"][0]["key"], plan8["tests"][0]["key"],
        "different seeds must produce distinct cache keys"
    );

    // Seed 7: cold execute -> warm hit -> forced fresh rerun matches recorded pass.
    let cold7 = run(&["--seed", "7"]);
    assert_eq!(cold7["tests"][0]["source"], "executed", "{cold7}");
    assert_eq!(cold7["tests"][0]["passed"], true, "{cold7}");

    let warm7 = run(&["--seed", "7"]);
    assert_eq!(warm7["tests"][0]["source"], "cached", "{warm7}");
    assert_eq!(warm7["tests"][0]["passed"], true, "{warm7}");

    let rerun7 = run(&["--seed", "7", "--rerun"]);
    assert_eq!(rerun7["tests"][0]["source"], "executed", "{rerun7}");
    assert_eq!(rerun7["tests"][0]["passed"], true, "{rerun7}");

    // Seed 8: cache miss (distinct key) -> executes and matches seed-8 oracle -> warm hit.
    let cold8 = run(&["--seed", "8"]);
    assert_eq!(cold8["tests"][0]["source"], "executed", "{cold8}");
    assert_eq!(cold8["tests"][0]["passed"], true, "{cold8}");

    let warm8 = run(&["--seed", "8"]);
    assert_eq!(warm8["tests"][0]["source"], "cached", "{warm8}");
    assert_eq!(warm8["tests"][0]["passed"], true, "{warm8}");
}
