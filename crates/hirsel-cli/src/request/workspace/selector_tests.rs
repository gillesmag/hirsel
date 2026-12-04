use hirsel_native_fixtures::PackageLaw;

const A: &str = "alpha.test/shared@0/checks/selected_one";
const B: &str = "alpha.test/shared@0/checks/selected_two";
const C: &str = "beta.test/shared@1/checks/selected_one";
const LEFT_CONTROL: &str = "alpha.test/shared@0/checks/control";
const RIGHT_CONTROL: &str = "beta.test/shared@1/checks/control";

#[test]
fn workspace_selectors_run_the_requested_bodies() {
    for multi in [false, true] {
        let law = PackageLaw::new();
        let left = if multi { "." } else { "left" };
        let mut members = vec![(left, "alpha.test/shared", "0.1.0")];
        if multi {
            members.push(("right", "beta.test/shared", "1.0.0"));
        }
        for (dir, package, version) in members {
            law.library(
                &format!("work/{dir}"),
                package,
                version,
                "pub fn value() -> u64 { 1u64 }\n",
                r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
                   tests: Some(Tests(sources: [("checks.hirsel", "checks")],
                   root_limit: Some(67108864), grants: [Stdout], runs: []))"#,
            );
            let major = version.split('.').next().unwrap();
            let names: &[&str] = if dir == left {
                &["selected_one", "selected_two", "control"]
            } else {
                &["selected_one", "control"]
            };
            let body = names.iter().map(|name| format!(
                "@test fn {name}(out: Stdout) -> Result[(), ()] waits {{\n    \
                 result.unwrap(stdout.write(out, \"{package}@{major}/checks/{name}\\n\"))\n    Ok(())\n}}\n"
            )).collect::<Vec<_>>().concat();
            law.write(&format!("work/{dir}/checks.hirsel"), body);
        }
        let workspace = if multi {
            let package = std::fs::read_to_string(law.path("work/hirsel.hcfg")).unwrap();
            let package = package.trim().strip_prefix("pkg_v1.").unwrap();
            format!(r#"pkg_v1.Workspace(members: ["right"], root_package: Some({package}))"#)
        } else {
            r#"pkg_v1.Workspace(members: ["left"])"#.to_owned()
        };
        law.write("work/hirsel.hcfg", workspace);
        PackageLaw::pass(law.run(&["lock", "work"]));
        let mut cell = 0;
        let mut run = |locked, options: &[&str], expected: &[&str], code, diagnostic: &str| {
            cell += 1;
            let output = format!("output-{cell}");
            let mut args = vec![
                "test",
                "--workspace",
                "work",
                "--rerun",
                "--test-outputs",
                &output,
                "-j1",
            ];
            if locked {
                args.push("--locked");
            }
            args.extend_from_slice(options);
            let (status, out, err) = law.run(&args);
            assert_eq!(status, Some(code), "{args:?}\n{out}{err}");
            assert!(err.contains(diagnostic), "{args:?}\n{out}{err}");
            let mut executed = out
                .lines()
                .filter_map(|line| {
                    line.split_once(" executed ")
                        .and_then(|(_, row)| row.split_once(' '))
                        .map(|(path, _)| path.trim_end_matches(':'))
                })
                .collect::<Vec<_>>();
            executed.sort_unstable();
            assert_eq!(executed, expected, "{args:?}\n{out}{err}");
            for path in expected {
                let stream = law.path(&format!("{output}/{path}.stdout"));
                assert_eq!(
                    std::fs::read_to_string(stream).unwrap(),
                    format!("{path}\n")
                );
            }
            if expected.contains(&C) {
                assert!(
                    out.find("== .").unwrap() < out.find("== right").unwrap(),
                    "{out}"
                );
            } else if options.first() == Some(&"--exact") && code == 0 {
                assert!(!out.contains("== right"), "{out}");
            }
        };
        for locked in [false, true] {
            let all = if multi {
                &[LEFT_CONTROL, A, B, RIGHT_CONTROL, C][..]
            } else {
                &[LEFT_CONTROL, A, B][..]
            };
            run(locked, &[], all, 0, "");
            run(locked, &["--exact", A], &[A], 0, "");
            run(
                locked,
                &["--exact", B, "--exact", A, "--exact", B],
                &[A, B],
                0,
                "",
            );
            if multi {
                run(
                    locked,
                    &["--exact", C, "--exact", A, "--exact", C],
                    &[A, C],
                    0,
                    "",
                );
            }
            let filtered = if multi { &[A, B, C][..] } else { &[A, B][..] };
            run(locked, &["--filter", "/checks/selected_"], filtered, 0, "");
            run(
                locked,
                &["--filter", "absent"],
                &[],
                2,
                "members that failed",
            );
            run(
                locked,
                &["--exact", A, "--filter", "selected_one"],
                &[],
                2,
                "--filter and --exact cannot be combined",
            );
            for (bad, reason) in [
                (
                    "alpha.test/shared@00/checks/selected_one",
                    "invalid definition path",
                ),
                (
                    "alpha.test/shared@0/checks/unknown",
                    "invalid definition path",
                ),
                (
                    "alpha.test/shared@1/checks/selected_one",
                    "outside the workspace",
                ),
                ("std@1/order/compare", "outside the workspace"),
            ] {
                run(locked, &["--exact", A, "--exact", bad], &[], 2, reason);
            }
            for options in [
                vec![],
                vec!["--exact", A],
                vec!["--filter", "selected_one"],
                vec!["--exact", A, "--filter", "selected_one"],
            ] {
                let options =
                    [options.as_slice(), &["--package", "alpha.test/shared"][..]].concat();
                run(locked, &options, &[], 2, "unknown option `--package`");
            }
        }
        std::fs::remove_file(law.path("work/hirsel.lock")).unwrap();
        run(
            true,
            &["--exact", A],
            &[],
            2,
            "hirsel.lock is missing under --locked",
        );
    }
}
