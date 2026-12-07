use super::*;

/// A one-shot build still returns its executable when the upload writer is
/// blocked by the depot's publication lock, but it reports the missed drain.
#[test]
fn build_reports_incomplete_remote_drain() {
    use hirsel_core_net::key_wrap;
    let law = PackageLaw::new();
    law.app("work/app", "");
    law.write("builder.pk8", key_wrap::ed25519_generate());
    law.write("depot/.lock", "");
    let signing_key = law.path("builder.pk8");
    let url = format!("file://{}", law.path("depot").display());
    law.write(
        "config/hirsel/config.hcfg",
        format!(
            "user_v1.Config(routes: [], cache: Some(Remote(url: {url:?}, trusted: [], trusted_checkers: [], trusted_testers: [], verdict_epochs: [], signing_key: Some({signing_key:?}), settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824), drain_s: Some(1))))))"
        ),
    );
    let lock = fs::OpenOptions::new()
        .write(true)
        .open(law.path("depot/.lock"))
        .unwrap();
    lock.lock().unwrap();

    let output = law
        .command(
            &[
                "build",
                "work/app",
                "--backend",
                "cranelift",
                "-o",
                "program",
            ],
            "packages",
        )
        .env("XDG_CONFIG_HOME", law.path("config"))
        .env("XDG_STATE_HOME", law.path("state"))
        .env("HIRSEL_TRACE_BUILD_COMMIT", "1")
        .env_remove("HIRSEL_DEPOT_CONFIG")
        .env_remove("HIRSEL_CACHE_DIR")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(law.path("program").is_file());
    let stderr = String::from_utf8(output.stderr).unwrap();
    let commit = stderr
        .lines()
        .find_map(|line| line.strip_prefix("hirsel-build-commit "))
        .unwrap_or_else(|| panic!("no build commit trace: {stderr}"));
    let trace: Value = serde_json::from_str(commit).unwrap();
    assert_eq!(trace["remote_drain"], "foreground_incomplete", "{stderr}");
    assert!(
        stderr.contains("remote cache uploads did not drain"),
        "{stderr}"
    );
}
