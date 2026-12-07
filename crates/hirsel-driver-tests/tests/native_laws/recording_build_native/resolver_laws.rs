/// NET-11: the host supplies a duplicate IPv6 result followed by IPv4.
/// Replay must deliver the same list with the resolver disabled.
#[test]
fn cli_replays_resolution_without_resolver() {
    const PROGRAM: &str = r#"fn one_rule(take r: Rule) -> List[Rule] {
    let mut rules: List[Rule] = list.new()
    list.push(mut rules, take r)
    take rules
}
pub fn main(n: Net) -> Result[(), Exit] waits {
    let child = result.unwrap(net.narrow(n, one_rule(Resolve(names: "dup.test"))))
    let mut ips: List[Ip] = list.with_capacity(4)
    result.unwrap(std.net.lookup(child, mut ips, "DUP.TEST.", Never))
    if list.len(ips) != 2 {
        return Error(Exit(status: 31))
    }
    let V6(0, 0, 0, 0, 0, 0, 0, 1) = ips[0] else {
        return Error(Exit(status: 32))
    }
    let V4(192, 0, 2, 17) = ips[1] else {
        return Error(Exit(status: 33))
    }
    Ok(())
}
"#;
    const RESOLVER: &str =
        include_str!("../../../../hirsel-core-driver/src/testdata/replay_resolver.c");

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(app.join("main.hirsel"), PROGRAM).unwrap();

    let native = native_options(Backend::Cranelift, dir.path());
    let source = dir.path().join("resolve.c");
    use hirsel_core_layout::ObjectFormat;
    let elf = match crate::host::HOST_TARGET.object_format() {
        ObjectFormat::Elf => true,
        ObjectFormat::MachO => false,
    };
    let library = dir.path().join(if elf {
        "libnss_hirsellaw.so.2"
    } else {
        "libresolve.dylib"
    });
    std::fs::write(&source, RESOLVER).unwrap();
    command(
        Command::new(native.link.driver())
            .args(["-shared", "-fPIC"])
            .arg(source)
            .arg("-o")
            .arg(&library),
    )
    .unwrap();
    let common = [
        app.display().to_string(),
        "--backend".into(),
        "cranelift".into(),
        "--runtime".into(),
        env_record_runtime().display().to_string(),
        "--cc".into(),
        native.link.driver().display().to_string(),
        "--libraries".into(),
        root.join("core").display().to_string(),
        "--source-core".into(),
        "--source-std".into(),
        "--store".into(),
        dir.path().join("cache").display().to_string(),
    ];
    let invoke = |command: &str, args: &[&str]| {
        let mut call = command
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        call.extend(common.iter().cloned());
        call.extend(args.iter().map(|&arg| arg.to_owned()));
        let mut command = hirsel_native_fixtures::process::tape_request_command(&call, dir.path());
        if elf {
            let mut paths = vec![dir.path().to_owned()];
            paths.extend(std::env::split_paths(
                &std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default(),
            ));
            command
                .env("LD_LIBRARY_PATH", std::env::join_paths(paths).unwrap())
                .env("HIRSEL_TEST_NSS", "1");
        } else {
            command.env("DYLD_INSERT_LIBRARIES", &library);
        }
        command
    };
    let tape = dir.path().join("resolve.tape");
    let path = tape.to_str().unwrap();
    let rule = "Resolve *.test,2001:db8::1";
    let record = invoke(
        "run",
        &["--grant", &format!("Net={rule}"), "--record", path],
    )
    .env_remove("HIRSEL_NET11_OFFLINE")
    .output()
    .unwrap();
    let record_log = String::from_utf8_lossy(&record.stderr);
    assert_eq!(record.status.code(), Some(0), "{record_log}");
    assert_eq!(record_log.matches("resolver called\n").count(), 1);

    use hirsel_tape_format::{Blocks, Decoder, END, Frame, op::RESOLVE};
    let recorded = std::fs::read(&tape).unwrap();
    let mut bytes = recorded.as_slice();
    let (mut blocks, header) = Blocks::open(|buf| std::io::Read::read(&mut bytes, buf)).unwrap();
    assert_eq!(
        header.kind.grants().unwrap().net_rules,
        [hirsel_core_net::GrantRule::parse(rule).unwrap()],
        "resolve_rule_survives_grant_snapshot"
    );
    let (mut issues, mut deliveries) = (0, 0);
    let mut decoder = Decoder::default();
    while let Some((flags, payload)) = blocks
        .next(|buf| std::io::Read::read(&mut bytes, buf))
        .unwrap()
    {
        for frame in decoder.block(payload, flags & END != 0).unwrap() {
            match frame {
                Frame::Issue { op: RESOLVE, .. } => issues += 1,
                Frame::Done { .. } => deliveries += 1,
                _ => {}
            }
        }
    }
    assert_eq!(
        (issues, deliveries),
        (1, 1),
        "resolve_records_one_issue_and_delivery"
    );

    let replay = invoke("tape replay", &["--tape", path])
        .env("HIRSEL_NET11_OFFLINE", "1")
        .output()
        .unwrap();
    let replay_log = String::from_utf8_lossy(&replay.stderr);
    assert!(
        !replay_log.contains("offline resolver called"),
        "resolve_replay_makes_no_query: {replay_log}"
    );
    assert_eq!(
        replay.status.code(),
        Some(0),
        "resolve_replays_recorded_order: {replay_log}"
    );
}

fn brokered_command(image: &Path) -> Command {
    let mut command = Command::new(image);
    hirsel_launch::services(image)
        .unwrap()
        .direct(&mut command)
        .unwrap();
    command
}

/// LAUNCH "launcher run": the signed launcher alone runs a built image with its
/// host services. No toolchain is on `PATH`, no manager home exists, and the
/// image still resolves a granted name and reads its Secret. A run path that
/// reaches for a toolchain fails to start here, and one that does not wire the
/// resolver is refused at startup with 103. The MAC is Python's
/// `hmac.new(KEY, b"x", "sha256")`.
#[test]
fn launcher_runs_built_image_without_toolchain() {
    const KEY: &[u8] = b"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    const MAC_OF_X: &str = "6601539f5439dea50305982bb16cb241bfde747c9db741797a9b913aa4c318d8";
    let source = r#"
pub fn main(n: Net, key: Secret, out: Stdout) -> Result[(), Exit] waits {
    let mut ips: List[Ip] = list.with_capacity(4)
    match host.resolve(n, "localhost", mut ips, Never) {
        Ok(count) => if count == 0 { return Error(Exit(status: 41)) },
        Error(_) => return Error(Exit(status: 43)),
    }
    let tag = result.unwrap(secret.hmac_sha256(key, string.as_bytes("x")))
    let mut tag_data: Bytes = list.with_capacity(32)
    if !bytebuf.append_inline(mut tag_data, tag, 0, 32) {
        return Error(Exit(status: 5))
    }
    result.unwrap(stdout.write_bytes(out, tag_data))
    Ok(())
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("key");
    std::fs::write(&key, KEY).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] = PackageManifest::directory(&root, package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = (1 << grant_kind("Net").unwrap()) | (1 << grant_kind("Stdout").unwrap());
    options
        .net_rules
        .push(hirsel_core_net::GrantRule::parse("Resolve localhost").unwrap());
    options.secret_grants = vec![
        hirsel_core_net::SecretGrant::new("key", &format!("file:{}", key.display()), "mac")
            .unwrap(),
    ];
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let build = product.build(&entry, &options).unwrap();

    let launcher = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_RUNTIME_LAUNCHER").unwrap())
        .canonicalize()
        .unwrap();
    let empty = dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let output = Command::new(launcher)
        .args(["launcher", "run"])
        .arg(&build.executable)
        .env_clear()
        .env("PATH", &empty)
        .current_dir(&empty)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(hirsel_core_ids::hex::encode(&output.stdout), MAC_OF_X);
}
