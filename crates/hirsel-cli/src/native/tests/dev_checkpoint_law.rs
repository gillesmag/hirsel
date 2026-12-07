use super::{
    Fixture, PUBLIC,
    diff_law::{dev_call_entry, dev_public_address, write_dev_diff_fixture},
};
use std::{process::Command, time::Instant};

/// Prints the dev Store's `dev_data` rows at its head.
fn rows(fixture: &Fixture) -> String {
    let output = Command::new(&fixture.compiler)
        .args(["store", "rows", "dev:runner", "dev_data"])
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap();
    succeeded("store rows", &output);
    String::from_utf8(output.stdout).unwrap()
}

/// Runs `hirsel dev VERB NAME runner` and returns its output and wall time in ms.
fn dev_verb(fixture: &Fixture, verb: &str, name: &str) -> (std::process::Output, f64) {
    let started = Instant::now();
    let output = Command::new(&fixture.compiler)
        .args(["dev", verb, name, "runner"])
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap();
    (output, started.elapsed().as_secs_f64() * 1000.0)
}

fn succeeded(verb: &str, output: &std::process::Output) {
    assert!(
        output.status.success(),
        "{verb} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn package_dev_checkpoint_restore_round_trip() {
    let fixture = Fixture::new();
    write_dev_diff_fixture(&fixture);
    let mut dev = fixture.dev("checkpoint", &[]);
    dev.wait_for(PUBLIC);
    let address = dev_public_address(&dev);
    let put = |v: &str| {
        dev_call_entry(
            &fixture,
            &address,
            "runner/dev_fixture_put_row",
            &["--k", "0", "--v", v],
        )
    };

    put("4242");
    let before = rows(&fixture);
    assert!(before.contains("4242"), "{before}");

    let (saved, checkpoint_ms) = dev_verb(&fixture, "checkpoint", "seeded");
    succeeded("dev checkpoint", &saved);
    put("7777");
    let changed = rows(&fixture);
    assert!(
        changed.contains("7777") && !changed.contains("4242"),
        "{changed}"
    );

    let (restored, restore_ms) = dev_verb(&fixture, "restore", "seeded");
    succeeded("dev restore", &restored);
    // The Store is back at the checkpoint's row, and the reopened Place answers.
    assert_eq!(rows(&fixture), before);
    put("4343");
    assert!(rows(&fixture).contains("4343"));
    eprintln!(
        "dev checkpoint {checkpoint_ms:.0} ms ({}), dev restore {restore_ms:.0} ms ({}), on {}",
        String::from_utf8_lossy(&saved.stdout).trim(),
        String::from_utf8_lossy(&restored.stdout).trim(),
        fixture.law.dir.path().display()
    );

    let (unknown, _) = dev_verb(&fixture, "restore", "missing");
    assert!(!unknown.status.success());
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(
        stderr.contains("unknown_checkpoint") && stderr.contains("missing"),
        "{stderr}"
    );
    // An unknown name leaves the Place serving its Store.
    put("4444");
    assert!(rows(&fixture).contains("4444"));
    dev.stop();
}
