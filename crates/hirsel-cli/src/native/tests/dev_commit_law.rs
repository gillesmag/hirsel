use super::*;

#[test]
fn dev_save_pack_commit_budget() {
    let mut fixture = Fixture::dedicated();
    let (seeded, _, store) = seed_old(&fixture);
    fixture.trace_commit = true;
    let mut dev = fixture.dev("pack-budget", &["--set", "host.dev.rescan=3600000"]);
    dev.wait_for(PUBLIC);
    let old = fixture.state()[2]["active"].clone();
    assert_eq!(old["identity"], seeded["identity"]);
    let children = dev.children();
    let save = |release, suffix: &str| {
        let target = fixture.law.path("runner/dev_place.hirsel");
        let text = FIXTURE.replace(
            "DEV_FIXTURE_RELEASE: u64 = 0u64",
            &format!("DEV_FIXTURE_RELEASE: u64 = {release}u64"),
        );
        let mut file = tempfile::NamedTempFile::new_in(target.parent().unwrap()).unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file.write_all(suffix.as_bytes()).unwrap();
        file.persist(target).unwrap();
    };
    let wait = |expected| {
        let reply = Command::new(&fixture.compiler)
            .args(["dev", "wait", "runner", "--json"])
            .current_dir(fixture.law.dir.path())
            .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
            .output()
            .unwrap();
        assert!(reply.status.success(), "{reply:?}");
        let report: Value = serde_json::from_slice(&reply.stdout).unwrap();
        assert_eq!(report["result"]["state"], expected, "{report}");
    };
    let work_since = |start, log: &str| {
        let rows: Vec<Value> = log[start..]
            .lines()
            .filter_map(|line| line.strip_prefix("hirsel-build-commit "))
            .map(|json| serde_json::from_str(json).unwrap())
            .collect();
        assert_eq!(rows.len(), 1, "{log}");
        rows.into_iter().next().unwrap()
    };

    for suffix in ["", "\n// same program\n"] {
        let start = dev.log().len();
        save(0, suffix);
        wait("Unchanged");
        assert_eq!(fixture.state()[2]["active"], old);
        assert_eq!(dev.children(), children);
        let log = dev.log();
        assert!(!log[start..].contains("serving generation "), "{log}");
        let unchanged = work_since(start, &log);
        assert_eq!(unchanged["compiled"], 0, "{unchanged}");
        assert_eq!(unchanged["linked"], false, "{unchanged}");
        for field in [
            "new_payload_bytes",
            "forwarded_payload_bytes",
            "pack_bytes",
            "syncs",
        ] {
            assert_eq!(unchanged["packs"][field], 0, "{unchanged}");
        }
        assert_eq!(unchanged["foreground_drain_ns"], 0, "{unchanged}");
    }

    let start = dev.log().len();
    // The prebuilt cache already contains revisions 0 through 3.
    save(4, "");
    wait("Activated");
    let new = fixture.state()[2]["active"].clone();
    assert!(new["number"].as_u64().unwrap() > old["number"].as_u64().unwrap());
    assert_ne!(new["identity"], old["identity"]);
    let log = dev.stop();
    let changed = work_since(start, &log);
    assert!(changed["compiled"].as_u64().unwrap() > 0, "{changed}");
    assert_eq!(changed["linked"], true, "{changed}");
    let version = log[start..]
        .split_once("installed activation ")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        fixture.probe(&fixture.executable(&new), Some(store), version, 271832),
        store
    );
}
