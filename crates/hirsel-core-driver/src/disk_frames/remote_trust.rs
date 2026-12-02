//! Remote-cache trust laws: withdrawal, warm binding and `--frozen` over the
//! request record (`docs/spec/cli.md`, "Remote cache").
use super::*;

fn installed_test_hirsel(root: &Path) -> PathBuf {
    let seed = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").expect("test installation"))
        .canonicalize()
        .unwrap();
    let install = root.join("install");
    assert!(
        std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "mkdir -p \"$2\" && cp -R \"$1\"/. \"$2\" && chmod -R u+w \"$2\"",
                "install"
            ])
            .args([&seed, &install])
            .status()
            .unwrap()
            .success()
    );
    install.join("hirsel")
}

fn write_remote_config(
    config_home: &Path,
    url: &str,
    trusted: &[&str],
    checkers: &[&str],
    signer: Option<&Path>,
) {
    let list = |keys: &[&str]| {
        keys.iter()
            .map(|k| format!("{k:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let signer = signer.map_or_else(|| "None".into(), |p| format!("Some({p:?})"));
    let dir = config_home.join("hirsel");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.hcfg"),
        format!(
            "user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: {url:?}, trusted: [{}], trusted_checkers: [{}], signing_key: {signer}, settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))",
            list(trusted),
            list(checkers),
        ),
    )
    .unwrap();
}

/// `hirsel run app --json` with `extra`, under `slot`'s cache, config and
/// state homes: the run's executable identity, objects compiled and whether it
/// linked. `build` is never request-recorded; `run` is, so a run reaches
/// `request_record::lookup` (guest stdout and stderr go to fds 3 and 4, `docs/spec/cli.md`).
fn run_json(hirsel: &Path, root: &Path, slot: &Path, extra: &[&str]) -> (ContentHash, u64, bool) {
    let out = std::process::Command::new("/bin/sh")
        .args(["-c", "exec \"$0\" \"$@\" 3>/dev/null 4>/dev/null"])
        .arg(hirsel)
        .args(["run", "app", "--json"])
        .args(extra)
        .current_dir(root)
        .env("XDG_CACHE_HOME", slot.join("cache"))
        .env("XDG_CONFIG_HOME", slot.join("config"))
        .env("XDG_STATE_HOME", slot.join("state"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run {extra:?}: {stdout}\n{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("run {extra:?}: {e}: {stdout}\n{stderr}"));
    let native = &doc["result"]["build"]["native"];
    let identity: ContentHash = serde_json::from_value(native["identity"].clone())
        .unwrap_or_else(|e| panic!("run {extra:?}: identity {e}: {stdout}"));
    (
        identity,
        native["compiled"].as_u64().unwrap(),
        native["linked"].as_bool().unwrap(),
    )
}

fn write_locked_app(hirsel: &Path, root: &Path) {
    let app = root.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(
        app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/app", version: "0.1.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))])
"#,
    )
    .unwrap();
    std::fs::write(
        app.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    let lock = std::process::Command::new(hirsel)
        .args(["lock", "app"])
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("lock/cache"))
        .env("XDG_CONFIG_HOME", root.join("lock/config"))
        .env("XDG_STATE_HOME", root.join("lock/state"))
        .output()
        .unwrap();
    assert!(
        lock.status.success(),
        "{}",
        String::from_utf8_lossy(&lock.stderr)
    );
}

/// S04-F1 (Revocation): withdrawing a trusted builder (or moving a trusted
/// checker to `trusted`) after a remote cache hit must withdraw every artifact
/// built from it, including any cached request record (`docs/spec/cli.md`,
/// "Remote cache"). Bug: `request_record::lookup` ignores remote trust state
/// and serves the prior remote-built `native.identity`; slab links omit
/// `remote::bind`. A reader's build warm from the builder's `file://` depot
/// compiles nothing and links an executable byte-identical to the builder's
/// cold one, in release and in development. Bug: a received object or std
/// side whose bytes differ from what the builder linked.
#[test]
fn remote_withdrawn_builder_is_not_served_by_request_record() {
    use crate::store::remote::Builder;
    use hirsel_core_net::key_wrap;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hirsel = installed_test_hirsel(root);
    write_locked_app(&hirsel, root);

    let key_b = key_wrap::ed25519_generate();
    let key_c = key_wrap::ed25519_generate();
    let key_b_path = root.join("builder_b.pk8");
    std::fs::write(&key_b_path, &key_b).unwrap();
    let builder_b = Builder::new(key_wrap::ed25519_public(&key_b).unwrap());
    let builder_c = Builder::new(key_wrap::ed25519_public(&key_c).unwrap());
    let b_hex = hirsel_core_ids::hex::encode(&builder_b.public);
    let c_hex = hirsel_core_ids::hex::encode(&builder_c.public);

    let endpoint = root.join("endpoint");
    std::fs::create_dir_all(&endpoint).unwrap();
    let url = format!("file://{}", endpoint.display());

    let modes: [(&str, &[&str]); 3] = [
        ("dev-exe", &["--debug-lines", "on"]),
        ("dev-slab", &[]),
        (
            "release",
            &["--release", "--set", "build.root_limit=67108864"],
        ),
    ];
    for (label, extra) in modes {
        // An executable mode keeps each slot's executable at `<slot>/exe`.
        let kept = |slot: &Path| -> Vec<String> {
            let mut args: Vec<String> = extra.iter().map(|arg| arg.to_string()).collect();
            if label != "dev-slab" {
                args.extend(["-o".into(), slot.join("exe").display().to_string()]);
            }
            args
        };
        let b_slot = root.join(format!("builder-{label}"));
        let b_args = kept(&b_slot);
        let b_args: Vec<&str> = b_args.iter().map(String::as_str).collect();
        write_remote_config(&b_slot.join("config"), &url, &[], &[], Some(&key_b_path));
        run_json(&hirsel, root, &b_slot, &b_args);

        // Compute the local oracle at the reader's exact cache path (slab keys include it),
        // then clear its cache and store before the cold remote fetch.
        let r_slot = root.join(format!("reader-{label}"));
        let r_args = kept(&r_slot);
        let extra: &[&str] = &r_args.iter().map(String::as_str).collect::<Vec<_>>();
        let (local_id, _, _) = run_json(&hirsel, root, &r_slot, extra);
        let _ = std::fs::remove_dir_all(r_slot.join("cache"));

        // The spec's oracle: an executable linked over received content is
        // keyed apart from one linked over none.
        write_remote_config(&r_slot.join("config"), &url, &[&b_hex], &[], None);
        let (hit_id, compiled, _) = run_json(&hirsel, root, &r_slot, extra);
        assert_eq!(
            compiled, 0,
            "{label}: cold fetch from B should compile 0 locally"
        );
        assert_ne!(
            hit_id, local_id,
            "{label}: a link over B's objects is keyed apart"
        );
        if label != "dev-slab" {
            let exe = |slot: &Path| std::fs::read(slot.join("exe")).unwrap();
            assert!(
                exe(&r_slot) == exe(&b_slot),
                "{label}: warm from the depot linked other bytes than the builder"
            );
        }

        let (warm_id, warm_compiled, warm_linked) = run_json(&hirsel, root, &r_slot, extra);
        assert_eq!(
            (warm_id, warm_compiled, warm_linked),
            (hit_id, 0, false),
            "{label}: warm hit"
        );

        // Withdraw B by replacing `trusted` with C, then also test empty `trusted = []`.
        write_remote_config(&r_slot.join("config"), &url, &[&c_hex], &[], None);
        let (rev_id, _, rev_linked) = run_json(&hirsel, root, &r_slot, extra);
        assert_eq!(
            rev_id, local_id,
            "{label}: withdrawing B (trusted=[C]) served B's identity"
        );
        assert!(
            rev_linked,
            "{label}: withdrawing B (trusted=[C]) hit request record"
        );

        let r2_slot = root.join(format!("reader2-{label}"));
        let (local_id2, _, _) = run_json(&hirsel, root, &r2_slot, extra);
        let _ = std::fs::remove_dir_all(r2_slot.join("cache"));
        write_remote_config(&r2_slot.join("config"), &url, &[&b_hex], &[], None);
        assert_ne!(run_json(&hirsel, root, &r2_slot, extra).0, local_id2);
        write_remote_config(&r2_slot.join("config"), &url, &[], &[], None);
        let (empty_id, _, empty_linked) = run_json(&hirsel, root, &r2_slot, extra);
        assert_eq!(
            empty_id, local_id2,
            "{label}: withdrawing B (trusted=[]) served B's identity"
        );
        assert!(
            empty_linked,
            "{label}: withdrawing B (trusted=[]) hit request record"
        );
    }
}

/// S04-F2 (Warm bind): a warm local hit on `Remote::std_side` must record
/// `builder.id` in `self.used` exactly as a cold remote fetch does, so
/// `remote::bind` produces byte-equal builder-bound keys for `ReleaseUnit` and
/// executable `keys/`/`links/` and never poisons the unbound local key.
/// Bug: `Remote::std_side` returns `Ok(Some(side))` on a warm local hit
/// without inserting `builder.id` into `self.used`.
#[test]
fn remote_std_side_warm_hit_binds_builder_as_cold_fetch() {
    use crate::store::remote::{Builder, Remote};
    use hirsel_core_net::key_wrap;

    let dir = tempfile::tempdir().unwrap();
    let pkcs8 = key_wrap::ed25519_generate();
    let signing_key = dir.path().join("builder.pk8");
    std::fs::write(&signing_key, &pkcs8).unwrap();
    let builder = Builder::new(key_wrap::ed25519_public(&pkcs8).unwrap());
    let trusted = hirsel_core_ids::hex::encode(&builder.public);

    let std_key = ContentHash::of_bytes(b"release std side key");
    let record_payload = b"std-side-manifest-record";
    let blob_bytes = b"\x7fELF release std bitcode blob";
    let builder_cas = Store::cas(&dir.path().join("builder-cas")).unwrap();
    let source_side = builder_cas.side(std_key);
    let bare = source_side.put_blob(blob_bytes).unwrap();
    source_side.put_keyed(std_key, record_payload).unwrap();

    let files = Files::default();
    let (url, _) = remote_fixture(files.clone(), Serve::default());
    let cache = dir.path().join("depot-cache");
    let session = |url: &str, signer: Option<&Path>| {
        let signer = signer.map_or_else(|| "None".into(), |p| format!("Some({p:?})"));
        let config = hirsel_pkg::user_config::decode(
            format!(
                "user_v1.Config(contexts: [], routes: [], cache: Some(Remote(url: {url:?}, trusted: [{trusted:?}], trusted_checkers: [], signing_key: {signer}, settings: Some(RemoteSettings(record_bytes: Some(1048576), blob_bytes: Some(1048576), work_bytes: Some(1048576))))))"
            )
            .as_bytes(),
        )
        .unwrap()
        .cache
        .unwrap();
        std::sync::Arc::new(
            Remote::new(
                config,
                &hirsel_pkg::package_store::Transport::online(),
                Default::default(),
                hirsel_compiler_id::IDENTITY,
                &cache,
            )
            .unwrap()
            .unwrap(),
        )
    };
    let uploader = session(&url, Some(&signing_key));
    uploader.offer_side(&source_side, std_key);
    uploader.finish_uploads();

    let local_cas_dir = dir.path().join("reader-cas");
    let local_cas = Store::cas(&local_cas_dir).unwrap();
    let make_opts = |remote: std::sync::Arc<Remote>| {
        let mut opts = NativeOptions::development(
            hirsel_compiler_id::IDENTITY,
            crate::native::TARGET.to_owned(),
            PathBuf::new(),
            Link::Driver(PathBuf::new()),
            dir.path().join("out"),
            local_cas_dir.clone(),
        );
        opts.remote = Some(remote);
        opts
    };

    let ru_key = ContentHash::of_bytes(b"hirsel.release-unit-selection.v1 sample");
    let exe_key = ContentHash::of_bytes(b"hirsel.core-executable.v11 sample");
    let expected_ru =
        ContentHash::of_parts("hirsel.remote-link.v1", [&ru_key.0[..], &builder.id.0[..]]);
    let expected_exe =
        ContentHash::of_parts("hirsel.remote-link.v1", [&exe_key.0[..], &builder.id.0[..]]);

    let cold_remote = session(&url, None);
    let cold_side = cold_remote.std_side(&local_cas, std_key).unwrap().unwrap();
    assert_eq!(
        cold_side.get(std_key).unwrap().as_deref(),
        Some(&record_payload[..])
    );
    assert_eq!(
        cold_side.get_blob(bare).unwrap().as_deref(),
        Some(&blob_bytes[..])
    );
    let cold_opts = make_opts(cold_remote);
    let cold_ru = crate::store::remote::bind(&cold_opts, ru_key);
    let cold_exe = crate::store::remote::bind(&cold_opts, exe_key);
    assert_eq!((cold_ru, cold_exe), (expected_ru, expected_exe));
    local_cas
        .put_keyed(cold_ru, b"release-unit-from-B")
        .unwrap();

    // Fresh session over an empty remote: MUST hit the unpacked local side.
    let (empty_url, _) = remote_fixture(Files::default(), Serve::default());
    let warm_remote = session(&empty_url, None);
    let warm_side = warm_remote.std_side(&local_cas, std_key).unwrap().unwrap();
    assert_eq!(
        warm_side.get(std_key).unwrap().as_deref(),
        Some(&record_payload[..])
    );
    let warm_opts = make_opts(warm_remote);
    assert_eq!(crate::store::remote::bind(&warm_opts, ru_key), cold_ru);
    assert_eq!(crate::store::remote::bind(&warm_opts, exe_key), cold_exe);
    assert_eq!(
        local_cas.get(cold_ru).unwrap().as_deref(),
        Some(&b"release-unit-from-B"[..])
    );
    assert!(
        local_cas.get(ru_key).unwrap().is_none(),
        "unbound local keys/ poisoned"
    );
}

/// S04-F1 (Frozen, 6376 G3 semantics): `--frozen` (`--locked --offline`) skips
/// an HTTP remote cache as if none were configured (`docs/spec/cli.md`), so a
/// `--frozen` or `--offline` build after a prior HTTP remote hit must not serve
/// the remote-bound request record and must rebuild locally; a `file://` remote
/// makes no connection and stays in use while its builder remains trusted.
/// Bug: `request_record::lookup` ignores remote trust/offline policy and serves
/// the prior HTTP remote-built `native.identity` under `--frozen`.
#[test]
fn remote_frozen_request_never_serves_remote_request_record() {
    use crate::store::remote::Builder;
    use hirsel_core_net::key_wrap;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hirsel = installed_test_hirsel(root);
    write_locked_app(&hirsel, root);

    let key_b = key_wrap::ed25519_generate();
    let key_b_path = root.join("builder_b.pk8");
    std::fs::write(&key_b_path, &key_b).unwrap();
    let builder_b = Builder::new(key_wrap::ed25519_public(&key_b).unwrap());
    let b_hex = hirsel_core_ids::hex::encode(&builder_b.public);

    let files = Files::default();
    let (http_url, _) = remote_fixture(files, Serve::default());
    let modes: [(&str, &[&str]); 2] = [
        ("dev-exe", &["--debug-lines", "on"]),
        (
            "release",
            &["--release", "--set", "build.root_limit=67108864"],
        ),
    ];
    for (label, extra) in modes {
        let b_slot = root.join(format!("builder-{label}"));
        write_remote_config(
            &b_slot.join("config"),
            &http_url,
            &[],
            &[],
            Some(&key_b_path),
        );
        run_json(&hirsel, root, &b_slot, extra);

        let r_slot = root.join(format!("reader-{label}"));
        let (local_id, _, _) = run_json(&hirsel, root, &r_slot, extra);
        let _ = std::fs::remove_dir_all(r_slot.join("cache"));
        let expected_b = ContentHash::of_parts(
            "hirsel.remote-link.v1",
            [&local_id.0[..], &builder_b.id.0[..]],
        );

        write_remote_config(&r_slot.join("config"), &http_url, &[&b_hex], &[], None);
        let (online_id, online_compiled, _) = run_json(&hirsel, root, &r_slot, extra);
        assert_eq!(
            online_compiled, 0,
            "{label}: online build should hit HTTP remote B"
        );
        assert_eq!(online_id, expected_b, "{label}: online build bound to B");

        // Config still lists the HTTP remote and trusts B; `--frozen` must skip it
        // and miss the remote-bound request record, rebuilding locally.
        let mut frozen = extra.to_vec();
        frozen.push("--frozen");
        let (frozen_id, _, frozen_linked) = run_json(&hirsel, root, &r_slot, &frozen);
        assert_eq!(
            frozen_id, local_id,
            "{label}: --frozen served prior HTTP remote B identity"
        );
        assert!(
            frozen_linked,
            "{label}: --frozen hit prior HTTP remote request record"
        );

        // Second `--frozen` build hits the newly published 100%-local request record.
        let (frozen2_id, frozen2_compiled, frozen2_linked) =
            run_json(&hirsel, root, &r_slot, &frozen);
        assert_eq!(
            (frozen2_id, frozen2_compiled, frozen2_linked),
            (local_id, 0, false)
        );
    }
}
