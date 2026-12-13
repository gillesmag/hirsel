const STD_LIMITS: (&str, &str) = (
    "limits",
    r#"fn spin(cap: u64, laps: u64) -> u64 {
    let mut i = 0u64
    while i < laps limit cap {
        i += 1u64
    }
    i
}
fn mutated() -> u64 {
    let mut lim = 3u64
    let mut i = 0u64
    while i < 10u64 limit lim {
        lim += 10u64
        i += 1u64
    }
    i
}
fn broken() -> u64 {
    let mut k = 0u64
    loop limit 5u64 {
        k += 1u64
        if k == 3u64 {
            break k * 10u64
        }
    }
}
fn next(i: u64) -> Option[u64] {
    if i < 5u64 { Some(i + 1u64) } else { None }
}
fn walked(cap: u64) -> u64 {
    let mut i = 0u64
    while let Some(n) = next(i) limit cap {
        i = n
    }
    i
}
fn caught(r: Result[Result[u64, Causes], Capacity]) -> u64 {
    match r {
        Ok(Ok(n)) => n,
        _ => 999u64,
    }
}
pub fn main(out: Stdout) -> Result[(), Exit] {
    let counts = [
        caught(isolate(fn() -> u64 { spin(0u64, 0u64) })),
        caught(isolate(fn() -> u64 { spin(0u64, 1u64) })),
        caught(isolate(fn() -> u64 { spin(3u64, 3u64) })),
        caught(isolate(fn() -> u64 { spin(3u64, 4u64) })),
        caught(isolate(fn() -> u64 { mutated() })),
        caught(isolate(fn() -> u64 { broken() })),
        caught(isolate(fn() -> u64 { walked(5u64) })),
        caught(isolate(fn() -> u64 { walked(4u64) })),
    ]
    let mut line = string.new()
    for n in counts {
        string.push_uint(mut line, n, 10u32, 1, ' ')
        string.push(mut line, " ")
    }
    result.unwrap(stdout.write(out, line));
    loop limit 2u64 {}
}
"#,
);

fn std_differential(modes: &[&str]) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let runtime = |name: &str| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(std::env::var_os(name).unwrap_or_else(|| panic!("{name}")))
    };
    let mut taped = 0;
    let mut prebuilt = false;
    for (name, source) in UNIT_PROGRAMS.into_iter().chain([
        STD_FAILS,
        STD_WAITS,
        STD_RECEIVES,
        STD_CALLBACKS,
        STD_LIMITS,
    ]) {
        let product = std_checked(dir.path(), name, source, "cache");
        if !std::mem::replace(&mut prebuilt, true) {
            let target = native_options(Backend::Llvm, dir.path()).target;
            prebuilt_std(&product, &target)
                .unwrap()
                .lower(None)
                .unwrap();
        }
        let project = dir.path().join(name);
        let mut base = native_options(Backend::Llvm, &dir.path().join("shared"));
        base.codegen = hirsel_core_ids::CodegenProfile::Speed;
        base.instance_limit = crate::native::DEFAULT_INSTANCE_LIMIT;
        base.debug_lines = true;
        base.grant_mask = [
            ("out: Stdout", "Stdout"),
            ("n: Net", "Net"),
            ("tasks: Tasks", "Tasks"),
        ]
        .into_iter()
        .filter(|(param, _)| source.contains(param))
        .fold(0, |mask, (_, kind)| {
            mask | 1 << crate::native::grant_kind(kind).unwrap()
        });
        if source.contains("n: Net") {
            base.net_rules = ["Connect 127.0.0.0/8 1-65535", "Listen 127.0.0.0/8 0-65535"]
                .map(|r| hirsel_core_net::GrantRule::parse(r).unwrap())
                .to_vec();
        }
        for &mode in modes {
            let options = match mode {
                "plain" => base.clone(),
                "charges" => configured(base.clone(), |configured_options| {
                    configured_options.logical_charge_report = Some(project.join("charges"));
                    configured_options.runtime = runtime("HIRSEL_CORE_RT_OBSERVED_ARCHIVE");
                }),
                "limited" => configured(base.clone(), |configured_options| {
                    configured_options.root_limit = 40;
                }),
                "release" => configured(base.clone(), |configured_options| {
                    configured_options.debug_lines = false;
                }),
                "recorded" => configured(base.clone(), |configured_options| {
                    configured_options.recording = true;
                    configured_options.runtime = runtime("HIRSEL_CORE_RT_RECORD_ARCHIVE");
                }),
                _ => unreachable!("{mode}"),
            };
            let parts = std_run(&product, &options, StdBuild::Dev, &project);
            if (name, mode) == ("receives", "plain") {
                assert_eq!(
                    (parts.0, String::from_utf8_lossy(&parts.1)),
                    (Some(0), "231 Cancelled 30 0 1 2 42".into()),
                    "receives: {}",
                    String::from_utf8_lossy(&parts.2)
                );
            }
            if (name, mode) == ("limits", "plain") {
                assert_eq!(
                    (parts.0, String::from_utf8_lossy(&parts.1)),
                    (Some(101), "0 999 3 999 999 30 5 999 ".into()),
                    "limits: {}",
                    String::from_utf8_lossy(&parts.2)
                );
            }
            if (name, mode) == ("waits", "plain") {
                assert_eq!(
                    (parts.0, String::from_utf8_lossy(&parts.1)),
                    (Some(0), "1000 OutOfTime".into()),
                    "waits: each task keeps its step context: {}",
                    String::from_utf8_lossy(&parts.2)
                );
            }
            let mut tapes = vec![(StdBuild::Dev, parts.4.clone())];
            for build in [StdBuild::Parts, StdBuild::Imported, StdBuild::Prebuilt] {
                let shown = std_run(&product, &options, build, &project);
                assert_eq!(
                    (parts.0, &parts.1, &parts.2),
                    (shown.0, &shown.1, &shown.2),
                    "{name} {mode} {build:?}: what the program does and reports"
                );
                assert_eq!(
                    parts.3, shown.3,
                    "{name} {mode} {build:?}: the charge report"
                );
                assert_eq!(
                    parts.4.is_some(),
                    shown.4.is_some(),
                    "{name} {mode} {build:?}: a tape"
                );
                tapes.push((build, shown.4));
            }
            if options.recording {
                taped += std_replay_matrix(&product, &options, &project, &tapes);
            }
        }
    }
    taped
}

#[test]
#[ignore = "explicit native integration target"]
fn a_program_over_a_separate_std_does_what_it_does_whole() {
    std_differential(&["plain", "release", "charges", "limited"]);
}

include!("std_replay_native.rs");

#[test]
#[ignore = "explicit native integration target"]
fn a_program_over_a_separate_std_records_what_it_records_whole() {
    assert!(
        std_differential(&["recorded"]) > 0,
        "a recorded run wrote a tape"
    );
}

#[test]
#[ignore = "explicit native integration target"]
fn a_published_release_binds_its_computed_constants() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"pub fn main(out: Stdout) -> Result[(), Exit] {
    let mut decoded: Bytes = list.new()
    if !std.base64.decode(mut decoded, string.as_bytes("aGVsbG8sIEhpcnNlbA==")) {
        return Error(Exit(status: 2u8))
    }
    let mut line = match string.from_utf8(take decoded) {
        Ok(take line) => take line,
        Error(_) => return Error(Exit(status: 3u8)),
    }
    string.push(mut line, " ")
    std.float.push_f64(mut line, 0.1)
    string.push(mut line, " ")
    std.float.push_f64(mut line, 1000000000000000000000.0)
    result.unwrap(stdout.write(out, line));
    Ok(())
}
"#;
    let product = std_checked(dir.path(), "constants", source, "cache");
    let mut options = native_options(Backend::Cranelift, &dir.path().join("constants"));
    options.instance_limit = crate::native::DEFAULT_INSTANCE_LIMIT;
    options.grant_mask = 1 << 4;
    let (status, stdout, stderr, _, _) = std_run(
        &product,
        &options,
        StdBuild::Dev,
        &dir.path().join("constants"),
    );
    assert_eq!(
        (status, String::from_utf8_lossy(&stdout).into_owned()),
        (
            Some(0),
            "hello, Hirsel 0.1 1000000000000000000000".to_owned()
        ),
        "{}",
        String::from_utf8_lossy(&stderr)
    );
}
