const SEEDED_COVERAGE: &str = r#"
fn classify(s: u64) -> u64 {
    let mut out = 0u64
    if s == 1u64 { out = 1u64 }
    out
}
@test
fn seeded(e: Env) -> Result[(), ()] {
    match std.sim.world.test_seed(e) {
        Some(s) => if classify(s) == 0u64 { Ok(()) } else { Error(()) },
        None => fail("no simulation seed")
    }
}
"#;

/// Coverage merges by test and seed, and `--coverage-out` writes the profile
/// (`docs/coverage.md`, "The profile"). Seeds 0 to 2 run `classify`; by hand,
/// only seed 1 takes its `if`'s `yes` arm, and that run fails. So the entry
/// is reached by two passed runs and one failed, `yes` by the failed run
/// alone and `no` by the two passed ones. Lines are SEEDED_COVERAGE's, the
/// first being its leading break; `no` reaches the join and has no place.
#[test]
fn coverage_merges_seeds_and_writes_the_profile() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),",
    );
    law.write("app/main.hirsel", SEEDED_COVERAGE);
    let out = law.path("profile.json");
    let (status, stdout, stderr) = law.run(&[
        "test",
        "app",
        "--sim",
        "--seeds",
        "3",
        "--json",
        "--coverage-out",
        out.to_str().unwrap(),
    ]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    let profile: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(profile["hirsel_coverage"], 3);
    assert_eq!(
        (
            &profile["runs"],
            &profile["failed_runs"],
            &profile["unobserved_runs"]
        ),
        (&3.into(), &1.into(), &0.into())
    );
    assert_eq!(
        (
            &profile["selection"]["tests"],
            &profile["selection"]["runs"]
        ),
        (&1.into(), &3.into())
    );
    assert_eq!(report["coverage"]["selection"], profile["selection"]);
    let test = &profile["tests"].as_array().unwrap()[0];
    assert_eq!(test["definition"], "local/app@1/main/seeded");
    assert_eq!(
        (&test["seeds"], &test["runs"], &test["failed_runs"]),
        (&serde_json::json!([[0, 2]]), &3.into(), &1.into())
    );
    for row in report["tests"].as_array().unwrap() {
        assert!(row["coverage"]["functions"].as_u64().unwrap() >= 2, "{row}");
    }
    let sites: BTreeMap<String, &serde_json::Value> = profile["sites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["site"].as_str().unwrap().to_owned(), row))
        .collect();
    let item = &SEEDED_COVERAGE[SEEDED_COVERAGE.find("fn classify").unwrap()..];
    let start = item.find("s == 1u64").unwrap();
    let decision = format!(
        "local/app@1/main/classify@{start}-{}.0",
        start + "s == 1u64".len()
    );
    let count = |key: &str| {
        let row = sites[key];
        (
            row["passed_runs"].as_u64().unwrap(),
            row["failed_runs"].as_u64().unwrap(),
        )
    };
    assert_eq!(count("local/app@1/main/classify#e"), (2, 1));
    assert_eq!(count(&format!("{decision}:yes")), (0, 1));
    assert_eq!(count(&format!("{decision}:no")), (2, 0));
    for (arm, arm_line) in [("yes", Some(4)), ("no", None)] {
        let row = sites[&format!("{decision}:{arm}")];
        let place = [&row["line"], &row["col"], &row["end_line"], &row["end_col"]];
        assert_eq!(row["file"], "main.hirsel", "{arm}");
        assert_eq!(
            place,
            [4u64, 8, 4, 17].map(serde_json::Value::from).each_ref(),
            "{arm}"
        );
        assert_eq!(row["arm_line"].as_u64(), arm_line, "{arm}");
    }
    // `--seed-base 1 --seeds 2` runs seeds 1 and 2: by hand, 1 fails and 2 passes.
    let (status, stdout, stderr) = law.run(&[
        "test",
        "app",
        "--sim",
        "--seeds",
        "2",
        "--seed-base",
        "1",
        "--json",
    ]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    let rows: Vec<_> = report["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["seed"].clone(), r["passed"].clone()))
        .collect();
    assert_eq!(rows, [(1.into(), false.into()), (2.into(), true.into())]);
}

#[test]
fn property_simulation_keeps_world_and_data_seeds_separate() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [Tasks], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        r#"
fn odd_world_counterexample(take sample: std.prop.Case[u64, ()]) -> Result[(), String] {
    if sample.world_seed % 2 == 1 && sample.value >= 3 {
        Error(string.from("odd world and value >= 3"))
    } else {
        Ok(())
    }
}

@test
fn prop_seeds(e: Env, tasks: Tasks) -> Result[(), ()] waits {
    let mut c = std.prop.config()
    c.seed = 5
    c.cases = 1
    c.edge_cases = 0
    c.sim_seed = std.sim.world.test_seed(e)
    std.prop.check_tasks(tasks, (), c, std.prop.u64_in(0, 9), odd_world_counterexample)
}
"#,
    );

    // With data seed 5, case 0 draws 4. The world seed is odd for sim
    // seed 0 and even for sim seed 1. Only the former shrinks to 3.
    let (status, stdout, stderr) = law.run(&["test", "app", "--sim", "--seeds", "2"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert_eq!(stdout.lines().count(), 6, "{stdout}");
    assert!(
        stdout.lines().any(|line| {
            line == "test result: 1 passed, 1 failed, 0 timed out, 0 cached, 0 not run"
        }),
        "{stdout}"
    );
    let failure = stdout
        .lines()
        .find(|line| line.starts_with("fail executed local/app@1/main/prop_seeds (seed 0): "))
        .unwrap_or_else(|| panic!("missing sim seed 0 failure\n{stdout}\n{stderr}"));
    assert!(
        failure.contains(r#"sim seed 0; reproduce: prop.replay(cfg, \"AQABAw==\")"#),
        "{failure}"
    );
    assert!(
        failure.contains("shrinks: 3; law: odd world and value >= 3"),
        "{failure}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("pass executed local/app@1/main/prop_seeds (seed 1)")),
        "{stdout}"
    );
}

#[test]
fn property_corpus_replays_minimized_case_before_search() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [Tasks], runs: [])),",
    );
    let source = r#"
fn classify(message: String) -> u64 {
    if message == "original assertion" { 31 } else { 82 }
}
fn planted(take sample: std.prop.Case[u64, ()]) -> Result[(), String] {
    if sample.world_seed == 6869612563719971519 && sample.value >= 3 {
        Error(string.from("original assertion"))
    } else if sample.world_seed == 6869612563719971519 && sample.value == 0 {
        Error(string.from("different assertion"))
    } else {
        Ok(())
    }
}
@test
fn property(e: Env, tasks: Tasks) -> Result[(), ()] waits {
    let seed = option.unwrap(std.sim.world.test_seed(e))
    let mut c = std.prop.config()
    c.seed = if seed == 0 { 5 } else { 0 }
    c.cases = 1
    c.edge_cases = 0
    c.sim_seed = Some(seed + 123)
    let key = std.prop.Corpus(generator: 17, label: Some(classify))
    std.prop.check_tasks_corpus(e, tasks, (), key, c, std.prop.u64_in(0, 9), planted)
}
"#;
    let run = |seed: &str, code: i32| {
        let (status, stdout, stderr) = law.run(&[
            "test",
            "app",
            "--property-corpus",
            "corpus",
            "--seed",
            seed,
            "--json",
        ]);
        assert_eq!(status, Some(code), "{stdout}\n{stderr}");
        let json = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
        json["tests"][0].clone()
    };
    law.write("app/main.hirsel", source);
    let saved = run("0", 1);
    assert_eq!(saved["property_corpus"], "saved");
    let entries: Vec<_> = std::fs::read_dir(law.path("corpus"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(entries.len(), 1);
    let bytes = std::fs::read(&entries[0]).unwrap();
    let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(record["test"], "local/app@1/main/property");
    assert_eq!(record["launch_seed"], 0);
    let input = record["input"].as_str().unwrap();
    // The data RNG first draws 4. The planted assertion first fails at 3.
    // AQABAw== is version 1, case 0, one choice, value 3. CgA= is bound 10 and terminator.
    assert_eq!(
        input,
        "17 5 123 1 4096 1000 1000 1000000 10000000 262144 AQABAw== CgA= returned-31"
    );
    let replayed = run("1", 1);
    assert_eq!(replayed["property_corpus"], "confirmed");
    assert!(
        replayed["failure"]["detail"]
            .as_str()
            .unwrap()
            .contains("0 shrinks: 3; law: original assertion")
    );
    assert_eq!(std::fs::read(&entries[0]).unwrap(), bytes);

    // Keep the generator and tape but return a second failure from the same law.
    law.write(
        "app/main.hirsel",
        source.replace(
            "Error(string.from(\"original assertion\"))",
            "Error(string.from(\"different assertion\"))",
        ),
    );
    let changed = run("1", 1);
    assert_eq!(changed["property_corpus"], "changed-failure");
    assert!(
        changed["failure"]["detail"]
            .as_str()
            .unwrap()
            .contains("returned-82")
    );

    // Same identity and a bound that would otherwise replace saved 3 by zero.
    // The old world still fails if the law sees that coerced value.
    law.write(
        "app/main.hirsel",
        source
            .replace("u64_in(0, 9)", "u64_in(0, 2)")
            .replace("sample.value >= 3", "sample.value == 0"),
    );
    let stale = run("1", 0);
    assert_eq!(stale["property_corpus"], "stale");
    assert!(!entries[0].exists());

    let raised = source.replace(
        "Error(string.from(\"original assertion\"))",
        "if 0u64 == 0 { fail(\"raised assertion\") } else { fail(\"raised assertion\") }",
    );
    law.write("app/main.hirsel", &raised);
    let saved_raise = run("0", 1);
    assert_eq!(saved_raise["property_corpus"], "saved", "{saved_raise}");
    let raise_bytes = std::fs::read(&entries[0]).unwrap();
    let raise_record: serde_json::Value = serde_json::from_slice(&raise_bytes).unwrap();
    assert_eq!(raise_record["site"], "local/app@1/main.hirsel:7:24");
    let replayed_raise = run("1", 1);
    assert_eq!(replayed_raise["property_corpus"], "confirmed");
    assert_eq!(std::fs::read(&entries[0]).unwrap(), raise_bytes);

    law.write(
        "app/main.hirsel",
        raised.replace("if 0u64 == 0", "if 1u64 == 0"),
    );
    let changed_site = run("1", 1);
    assert_eq!(changed_site["property_corpus"], "changed-failure");
    let changed_record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&entries[0]).unwrap()).unwrap();
    assert_eq!(changed_record["site"], "local/app@1/main.hirsel:7:58");

    let mut old_record = record;
    old_record["version"] = 1.into();
    old_record.as_object_mut().unwrap().remove("site");
    std::fs::write(&entries[0], serde_json::to_vec(&old_record).unwrap()).unwrap();
    let replaced = run("0", 1);
    assert_eq!(replaced["property_corpus"], "stale-and-saved");
    let current: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&entries[0]).unwrap()).unwrap();
    assert_eq!(current["version"], 2);
}

include!("test_run_reach_native.rs");
