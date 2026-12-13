#[test]
fn property_coverage_counts_passing_random_cases_at_each_site() {
    let law = PackageLaw::property_example();
    law.write(
        "app/main.hirsel",
        r#"
fn burst(mut s: std.prop.Source) -> u64 {
    let mut first = std.rand.new(0, 0)
    let word = std.prop.word(mut s)
    if word == std.rand.next(mut first) {
        for _ in 0u64 .. 100 {
            let _ = std.prop.sometimes("depth", true)
            let _ = std.prop.sometimes("burst raw", true)
        }
    }
    word
}

fn spread(mut s: std.prop.Source) -> u64 {
    let _ = std.prop.sometimes("depth", true)
    let _ = std.prop.sometimes("spread raw", true)
    std.prop.word(mut s)
}

fn edge(mut s: std.prop.Source) -> u64 {
    let _ = std.prop.sometimes("depth", true)
    std.prop.draw(mut s, std.prop.u64_in(0, 7))
}

fn show(n: u64, mut out: String) {
    string.push(mut out, "\(n)")
}

fn ok(n: u64) -> Result[(), String] { Ok(()) }

@test
fn per_case() -> Result[(), ()] {
    let mut c = std.prop.config()
    c.edge_cases = 0
    std.prop.check_coverage(c, std.prop.make(burst, show), ok, "depth")?
    std.prop.check_coverage(c, std.prop.make(spread, show), ok, "depth")?
    c.cases = 4
    c.edge_cases = 4
    std.prop.check_coverage(c, std.prop.make(edge, show), ok, "depth")
}
"#,
    );
    for backend in ["cranelift", "llvm"] {
        let output = law.path(backend);
        PackageLaw::pass(law.run(&[
            "test",
            "app",
            "--laws",
            "--backend",
            backend,
            "--rerun",
            "-o",
            output.to_str().unwrap(),
        ]));
        let executable =
            output.join(ContentHash::of_bytes(b"local/app@1/main/per_case").to_string());
        let observation = law.path(&format!("{backend}.laws"));
        let ran = Command::new(executable)
            .current_dir(law.dir.path())
            .env("HIRSEL_LAWS", &observation)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{backend}: {ran:?}");
        let observed = std::fs::read_to_string(observation).unwrap();
        let coverage = observed
            .lines()
            .filter_map(|line| line.strip_prefix("case-coverage\t"))
            .map(|line| line.split('\t').collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(coverage.len(), 3, "{backend}: {coverage:?}");
        let sites = coverage.iter().map(|row| row[2]).collect::<BTreeSet<_>>();
        assert_eq!(sites.len(), 3, "{backend}: {coverage:?}");
        let counts = coverage
            .iter()
            .map(|row| (row[0], row[1], row[3]))
            .collect::<Vec<_>>();
        assert_eq!(
            counts,
            [
                ("1", "100", "6465707468"),
                ("100", "100", "6465707468"),
                ("0", "0", "6465707468")
            ],
            "{backend}"
        );
        for raw in [
            "witness\t100\t627572737420726177",
            "witness\t100\t73707265616420726177",
            "witness\t204\t6465707468",
        ] {
            assert!(observed.lines().any(|line| line == raw), "{backend}: {raw}");
        }
    }
}

#[test]
fn resumed_property_records_returned_error() {
    let law = PackageLaw::new();
    law.app("app", "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [Clock, Tasks], runs: [])),");
    law.write(
        "app/main.hirsel",
        r#"
fn sleepy(take sample: std.prop.Case[u64, Clock]) -> Result[(), String] waits {
    host.sleep_until(sample.context, host.mono_ns(sample.context) + 1000000)
    Error("after sleep")
}

@test
fn counterexample(c: Clock, tasks: Tasks) -> Result[(), ()] waits {
    std.prop.check_tasks(tasks, c, std.prop.config(), std.prop.just(7u64), sleepy)
}
"#,
    );
    for backend in ["llvm", "cranelift"] {
        let (status, stdout, stderr) = law.run(&[
            "test",
            "app",
            "--laws",
            "--backend",
            backend,
            "--rerun",
            "--json",
        ]);
        assert_eq!(status, Some(1), "{backend}: {stdout}\n{stderr}");
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let test = &json["result"]["tests"][0];
        assert_eq!(test["engine"], backend);
        assert!(
            test["failure"]["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("law: after sleep")),
            "{backend}: {test}"
        );
        let [row] = test["laws"].as_array().unwrap().as_slice() else {
            panic!("{backend}: expected one falsified property: {test}");
        };
        assert_eq!(row["site"], "local/app@1/main/counterexample#1");
        assert_eq!(row["callee"], "check_tasks");
        assert_eq!(row["class"], "falsified");
    }
}

#[test]
fn prop_law_table_reports_and_reuses_rows() {
    let law = PackageLaw::property_example();
    law.app("app", "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [Tasks], runs: [])),");
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.write(
        "app/main.hirsel",
        format!(
            "{PROP_LAW_PACKAGE}{}",
            r#"
fn second_site(first: bool) {
    if first {
        let _ = std.prop.all(std.prop.config(), std.prop.u64_in(0, 9), ok)
    }
    let mut c = std.prop.config()
    c.cases = 10
    let _ = std.prop.all(c, std.prop.u64_in(0, 9), ok)
}

@test
fn exact_limit() -> Result[(), ()] {
    second_site(false)
    Ok(())
}

@test
fn step_bound() -> Result[(), ()] {
    let mut c = std.prop.config()
    c.gen_steps = 0
    let _ = std.prop.all(c, std.prop.u64_in(0, 9), ok)
    Ok(())
}

fn campaign_script(seed: u64) -> std.sim.world.Script {
    std.sim.world.Script(tail: Some(seed), streams: list.new())
}

fn two_draws(take run: std.sim.world.ScriptRun) -> (bool, std.sim.world.Feedback) {
    let std.sim.world.ScriptRun(trial: take trial, feedback: take feedback, ..) = take run
    let mut trace = take feedback
    let mut plan = std.sim.world.plan_from(trial.script, 0)
    let _ = std.sim.world.pick_observed(mut plan, mut trace, 0, 0, 1)
    let _ = std.sim.world.pick_observed(mut plan, mut trace, 0, 1, 1)
    (true, take trace)
}

fn reject_two_draws(take run: std.sim.world.ScriptRun) -> (bool, std.sim.world.Feedback) {
    let (_, take trace) = two_draws(take run)
    (false, take trace)
}

@test
fn campaign_limits(tasks: Tasks) -> Result[(), ()] waits {
    let mut cfg = std.sim.world.CampaignConfig(seed: 0, cases: 1, providers: 1, max_draws: 2,
        max_features: 1, case_steps: 1000000, case_bytes: 1048576)
    let _ = std.sim.world.campaign(tasks, cfg, campaign_script, two_draws)
    cfg.max_features = 2
    let _ = std.sim.world.campaign(tasks, cfg, campaign_script, two_draws)
    cfg.max_draws = 1
    let _ = std.sim.world.campaign(tasks, cfg, campaign_script, two_draws)
    let _ = std.sim.world.campaign(tasks, cfg, campaign_script, reject_two_draws)
    Ok(())
}
"#
        ),
    );
    let (status, text, stderr) = law.run(&["test", "app", "--laws"]);
    assert_eq!(status, Some(1), "{text}\n{stderr}");
    for line in [
        "all  catch_all#1  truncated (run 5, discarded 0; cases=5)",
        "all  discards#1  vacuous (run 0, discarded 4)",
        "all  exhaustive#1  held (run 10, discarded 0)",
        "all  second_site#2  held (run 10, discarded 0)",
        "all  step_bound#1  truncated (run 0, discarded 0; max_choices/gen_steps) (per build)",
        "sim.world.campaign  campaign_limits#1  saturated (1 cases, 1 features, 0 dropped draws; max_features=1)",
        "sim.world.campaign  campaign_limits#2  sampled (1 cases, 2 features, 0 dropped draws; cases=1)",
        "sim.world.campaign  campaign_limits#3  saturated (1 cases, 1 features, 1 dropped draws; max_draws=1)",
        "sim.world.campaign  campaign_limits#4  falsified (1 cases, 0 features, 1 dropped draws)",
    ] {
        assert!(
            text.lines().any(|actual| actual.trim() == line),
            "missing {line}:\n{text}"
        );
    }
    let json_run = |extra: &[&str]| {
        let mut args = vec!["test", "app", "--laws", "--json", "--filter", "exact_limit"];
        args.extend_from_slice(extra);
        let stdout = PackageLaw::pass(driver.run(&law, &args));
        let json = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
        json["tests"][0].clone()
    };
    let executed = json_run(&["--rerun"]);
    let reused = json_run(&[]);
    assert_eq!(executed["source"], "executed");
    assert_eq!(reused["source"], "cached");
    assert_eq!(reused["laws"], executed["laws"]);
    assert_eq!(
        reused["laws"],
        serde_json::json!([{
            "callee": "all", "site": "local/app@1/main/second_site#2", "class": "held",
            "numbers": [10, 0], "bound": null, "per_build": false, "witnessed": {}
        }])
    );
}
