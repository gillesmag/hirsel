/// Only hirsel.hcfg changes. Compare both directions with an empty-cache process;
/// in particular a resident refusal is not evidence against a larger envelope.
#[test]
fn resident_hcfg_comptime_policy_matches_fresh_checks() {
    let law = PackageLaw::new();
    let root = law.dir.path();
    let runtime = root.join("runtime");
    let shared = |cmd: &mut Command| {
        cmd.env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("HIRSEL_NO_RESIDENT", "0");
    };
    let server = start_resident(&runtime, root, shared);
    let args = ["check", "app", "--json"];
    let source = "fn count(n: u64) -> u64 { let mut i: u64 = 0; while i < n { i += 1 }; i }\nconst Z: u64 = count(3)\nconst A: u64 = count(3)\nfn reserve() -> u64 { let _ = bound bytes 32 { 1u64 }; 3 }\nconst B: u64 = reserve()\n";
    law.write("app/main.hirsel", source);
    let mut comparisons = vec![];
    for (field, small, large, cause) in [
        ("steps", 4, 5, "OutOfTime"),
        ("activations", 1, 2, "Activations"),
        ("bytes", 31, 32, "Capacity"),
        ("package_steps", 9, 12, "package_steps=9"),
    ] {
        let mut fresh_answers = std::collections::BTreeMap::new();
        for limit in [small, large, small, large, large] {
            law.manifest("app", "local/app", "1.0.0", &format!("sources: [(\"main.hirsel\", \"main\")], dependencies: [], comptime: Some(Comptime({field}: {limit}))"));
            let fresh = fresh_answers.entry(limit).or_insert_with(|| {
                let cache = tempfile::tempdir().unwrap();
                let mut cmd = law.command(&args, "packages");
                cmd.env("XDG_CACHE_HOME", cache.path())
                    .env("HIRSEL_NO_RESIDENT", "1");
                PackageLaw::output(cmd)
            });
            let mut cmd = law.command(&args, "packages");
            shared(&mut cmd);
            comparisons.push((
                field,
                limit,
                large,
                cause,
                fresh.clone(),
                PackageLaw::output(cmd),
            ));
        }
    }
    stop_resident(&runtime, root, server);
    for (field, limit, large, cause, (want, output, err), (got, reply, resident_err)) in comparisons
    {
        assert_eq!(
            want == Some(0),
            limit == large,
            "{field}={limit}: {output} {err}"
        );
        if limit != large {
            assert!(output.contains(cause), "{output} {err}");
        }
        let semantic = |s: &str| {
            let mut v: serde_json::Value = serde_json::from_str(s).unwrap();
            for row in v["diagnostics"].as_array_mut().unwrap() {
                // A recorded reply need not repeat the optional human rendering.
                row.as_object_mut().unwrap().remove("rendered");
            }
            (
                v["result"]["accepted"].clone(),
                v["result"]["root"].clone(),
                v["diagnostics"].clone(),
            )
        };
        assert_eq!(
            (got, semantic(&reply)),
            (want, semantic(&output)),
            "{field}={limit}: {resident_err}"
        );
    }
}

/// Changing only a published producer's aggregate invalidates the whole image,
/// even when every individual initializer returned. Make the archive directly:
/// `pack` itself rightly refuses to publish the below-budget fixture.
#[test]
fn published_comptime_policy_matches_source_and_composed_images() {
    use hirsel_pkg::package_content::{Content, Id, Library, PackageArchive, Source};
    let law = PackageLaw::new();
    let mut warmed = std::collections::BTreeSet::new();
    for (i, limit) in [9, 10, 9, 11, 10].into_iter().enumerate() {
        let content = Content {
            assets: Default::default(),
            comptime: hirsel_core_ids::ComptimeEnvelope { package_steps: limit, ..Default::default() },
            id: Id { name: "fixture.test/dep".into(), major: 1 },
            version: hirsel_pkg::package_manifest::name::Version::parse("1.0.0").unwrap(),
            min_hirsel: hirsel_core_ids::hirsel_version::Core::new(0, 5, 0),
            files: [("dep.hirsel".into(), Source { module: vec!["dep".into()], bytes: "fn count(n: u64) -> u64 { let mut i: u64 = 0; while i < n { i += 1 }; i }\npub const Z: u64 = count(3)\npub const A: u64 = count(3)\n".into() })].into(),
            bindings: Default::default(), foreign: Default::default(),
        };
        let (root, encoded) = content.inventory().unwrap().encode().unwrap();
        let archive = PackageArchive::encode(
            root,
            &[(
                root,
                Library {
                    content,
                    encoded: encoded.into(),
                },
            )]
            .into(),
            None,
        )
        .unwrap();
        law.write("app/dep.hpkg", archive);
        law.app("app", &format!("dependencies: [(\"dep\", Published(package: \"fixture.test/dep\", major: 1, root: \"{root}\", locator: Archive(\"dep.hpkg\"), authority: []))],"));
        // Fresh consumer body so neither recorded replies nor a resident can mask an image miss.
        law.write(
            "app/main.hirsel",
            format!("pub fn read() -> u64 {{ dep.Z + dep.A + {i}u64 }}\n"),
        );
        for source in [false, true] {
            let mut args = vec!["check", "app", "--json", "--metrics", "meter.json"];
            if source {
                args.push("--source-core");
            }
            let mut command = law.command(&args, "packages");
            command.env("HIRSEL_NO_RESIDENT", "1");
            let (status, out, err) = PackageLaw::output(command);
            let reply: serde_json::Value = serde_json::from_str(&out).unwrap();
            if limit == 9 {
                assert_eq!(status, Some(1), "{out} {err}");
                let d = &reply["diagnostics"][0];
                assert_eq!(d["rule"], "LANG-20");
                assert!(d["message"].as_str().unwrap().contains("dep@1/dep/A is refused: it exceeds its package's budget (OutOfTime, MEM-34, package_steps=9)"));
            } else {
                assert_eq!(status, Some(0), "{out} {err}");
                if !source {
                    let metrics: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(law.path("meter.json")).unwrap())
                            .unwrap();
                    assert_eq!(metrics["image_selection"], "image used: package images");
                    if !warmed.insert(limit) {
                        assert_eq!(metrics["counters"]["constant_runs"], 0);
                    }
                }
            }
        }
    }
}

fn constant_call_unrelated_body_sequence() -> Seq {
    let request = |other| {
        build(app(&[
            ("a.hirsel", "a", "fn f()->u8{1u8}\npub const X:u8=f()"),
            ("b.hirsel", "b", other),
            (
                "main.hirsel",
                "main",
                "pub fn main()->Result[(),Exit]{Error(Exit(status:b.read()))}",
            ),
        ]))
    };
    seq(
        "constant_call_unrelated_body",
        vec![
            request("pub fn read()->u8{a.X}\nfn other()->u8{1u8}"),
            request("pub fn read()->u8{a.X}\nfn other()->u8{2u8}"),
        ],
    )
}

#[test]
fn constant_call_unrelated_body_is_fast_without_evaluations() {
    let seq = constant_call_unrelated_body_sequence();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let runtime = root.join("runtime");
    let inputs = root.join("inputs.json");
    let metrics = root.join("metrics.json");
    let output = root.join("program");
    let options = native_options(Backend::Cranelift, root);
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let mut args = vec!["build".into(), "--json".into(), "--source-core".into()];
    for (flag, path) in [
        ("--inputs", inputs.clone()),
        ("--store", root.join("store")),
        ("--runtime", options.runtime.canonicalize().unwrap()),
        ("--cc", cc.canonicalize().unwrap()),
        ("--metrics", metrics.clone()),
        ("-o", output.clone()),
    ] {
        args.extend([
            flag.to_owned(),
            path.into_os_string().into_string().unwrap(),
        ]);
    }
    args.extend(["--entry".into(), seq.steps[0].entry.unwrap().into()]);
    let shared = |command: &mut Command| {
        command
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("HIRSEL_NO_RESIDENT", "0")
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
    };
    let server = start_resident(&runtime, root, shared);
    let mut written = BTreeSet::new();
    let rows = [
        (&seq.steps[0], false),
        (&seq.steps[0], true),
        (&seq.steps[1], false),
    ]
    .map(|(req, pad)| {
        let manifest = materialize(req, pad, &root.join("src"), &mut written);
        std::fs::write(&inputs, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let _ = std::fs::remove_file(&metrics);
        let mut command = hirsel_native_fixtures::process::tape_request_command(&args, root);
        shared(&mut command);
        let answer = hirsel_native_fixtures::process::tape_request_output(command);
        (answer, std::fs::read(&metrics))
    });
    stop_resident(&runtime, root, server);

    let measurements = rows.map(|((status, stdout, stderr), metrics)| {
        assert_eq!(status, Some(0), "{stdout}\n{stderr}");
        assert!(stderr.contains("hirsel-request-phases"), "{stderr}");
        serde_json::from_slice::<serde_json::Value>(&metrics.unwrap()).unwrap()
    });
    // Initializers that call a function run in the evaluator. Literal tables do not.
    let initializers = [
        "a.X",
        "int.DECIMAL_PAIRS",
        "ryu.WIDE_POWER5",
        "ryu.POW5_U64",
        "ryu.DECIMAL",
        "crc32.TABLE",
        "crc32c.TABLE",
        "crc32c.POWERS",
        "crc64nvme.TABLE",
        "crc64nvme.POWERS",
        "mlkem_poly.ZETA",
        "verify_ed.ORDER",
        "verify_ed.ONE",
        "verify_ed.D",
        "verify_ed.D2",
        "verify_ed.SQRT_M1",
    ];
    assert_eq!(
        measurements[0]["counters"]["constant_runs"],
        initializers.len(),
        "cold source initializers: {initializers:?}"
    );
    assert_eq!(measurements[2]["layer_class"], "fast");
    assert_eq!(measurements[2]["counters"]["constant_runs"], 0);
    assert_eq!(Command::new(output).status().unwrap().code(), Some(1));
}
