/// Law (cli.md, "Test debugging"): a failing determined run keeps its tape,
/// and its printed replay line seals against the failing source (the replay
/// reached the recorded failure) but not against the fixed one. Nine failing
/// seeds leave the newest eight tapes, and the passes of the fixed test
/// delete them.
#[test]
fn debug_keeps_failing_tapes_that_replay_the_failure() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.app(
        "app",
        "dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),",
    );
    let source = |expected: &str| {
        format!(
            "@test\nfn sums() -> Result[(), ()] {{\n    let x = 1u64 + 1u64\n    assert(x == {expected})\n    Ok(())\n}}\n"
        )
    };
    law.write("app/main.hirsel", source("3u64"));
    let tapes = law.path("cache/hirsel/store/tapes");
    let kept = || {
        let mut names = std::fs::read_dir(&tapes)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    let debug = [
        "test", "app", "--debug", "--json", "--sim", "--seeds", "9", "-j", "1",
    ];
    let (status, stdout, stderr) = driver.run(&law, &debug);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let rows = json["tests"].as_array().unwrap();
    assert_eq!(rows.len(), 9, "{json}");
    let paths = rows
        .iter()
        .map(|row| {
            assert_eq!(row["passed"], false, "{row}");
            PathBuf::from(row["tape"].as_str().unwrap_or_else(|| panic!("{row}")))
        })
        .collect::<Vec<_>>();
    // The first seed's tape is the oldest, so pruning removes it.
    let mut newest = paths[1..].to_vec();
    newest.sort();
    assert_eq!(kept(), newest);

    // The printed replay line, as typed, with the fixture's runtime and stores.
    let last = rows.last().unwrap();
    let line = last["replay"].as_str().unwrap();
    let replay = line
        .split_whitespace()
        .skip(1)
        .map(str::to_owned)
        .chain(
            law.request_args(&["test", "--debug"], "packages")
                .into_iter()
                .skip(2),
        )
        .collect::<Vec<_>>();
    // `Sealed`: the replay reached the recorded outcome, the failure.
    let (status, out, err) = driver.run_exact(&law, &replay);
    assert_eq!(status, Some(0), "{out}\n{err}");
    let label = format!("{} (seed 8)", last["definition"].as_str().unwrap());
    assert!(
        out.contains(&format!("pass executed {label}")),
        "{out}\n{err}"
    );

    // The fixed test no longer reaches that failure, so the same tape does
    // not seal against it.
    law.write("app/main.hirsel", source("2u64"));
    let (status, out, err) = driver.run_exact(&law, &replay);
    assert_eq!(status, Some(1), "{out}\n{err}");
    assert!(
        out.lines()
            .any(|line| line.starts_with(&format!("fail executed {label}"))
                && line.contains("replay: ")),
        "{out}\n{err}"
    );

    let (status, stdout, stderr) = driver.run(&law, &debug);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    assert_eq!(kept(), Vec::<PathBuf>::new());
}
