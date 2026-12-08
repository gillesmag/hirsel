mod explain;
mod fleet;
mod sdk;

use crate::{Action, parse};

#[test]
fn path_grant_help_names_resolution_bases() {
    let Action::Help(Some(command)) = parse(["build", "--help"].map(str::to_owned)).unwrap() else {
        panic!("build did not select help");
    };
    let help = crate::help(Some(command));
    for (flag, details) in [
        (
            "--dir PATH",
            &["Relative paths resolve from the program's working directory at startup."][..],
        ),
        (
            "--grant KIND",
            &[
                "Net UnixRoot takes an absolute path or . for the startup working directory.",
                "Unix socket paths are relative to their UnixRoot.",
                "Relative Secret file: and Cred STS file: or roots: paths use the program's working directory.",
                "Exec=FILE NAME[,NAME] reads a relative FILE from the CLI working directory at build time and the launch working directory at startup.",
            ],
        ),
    ] {
        let mut lines = help
            .lines()
            .skip_while(|line| !line.trim_start().starts_with(flag));
        let first = lines
            .next()
            .unwrap_or_else(|| panic!("missing {flag} help"));
        let option: Vec<_> = std::iter::once(first)
            .chain(lines.take_while(|line| line.starts_with("    ")))
            .collect();
        for detail in details {
            assert!(
                option.iter().any(|line| line.contains(detail)),
                "{flag} must explain {detail:?}: {option:?}"
            );
        }
    }
}

#[test]
fn slice3_rejects_retired_commands_and_declares_their_replacements() {
    let parse = |args: &[&str]| crate::parse(args.iter().map(|word| (*word).to_owned()));
    for (flag, key, value) in [
        ("--idle-ms", "host.idle_ms", "1"),
        ("--max-places", "host.max_places", "1"),
        ("--lifecycle", "host.lifecycle", "leader"),
    ] {
        for command in ["host", "launcher"] {
            assert!(parse(&[command, flag, value]).is_err());
            assert!(parse(&[command, flag, value, "--set", &format!("{key}={value}")]).is_err());
        }
    }
    for args in [
        &["publish", ".", "--code-store", "code"][..],
        &["dry-run", "--help"],
        &["primer"],
        &["tapes", "check", "--help"],
        &[
            "tape",
            "check",
            "state",
            "--recorded",
            "old",
            "--release",
            "new",
        ],
        &["tape", "show", "--help"],
        &["replay", "--help"],
        &["dev", "--wait"],
        &["dev", "--stop"],
        &["dev", "--status"],
    ] {
        assert!(parse(args).is_err(), "accepted retired form {args:?}");
    }
    assert!(parse(&["publish", "--help"]).is_ok());
    for args in [
        &["build", ".", "--emit", "recipe", "--code-store", "code"][..],
        &["publish", "--help"],
        &["store", "rehearse", "state", "--release", "program"],
        &[
            "tape",
            "inspect",
            "run.htape",
            "--include-credentials",
            "--out",
            "private.json",
        ],
        &["tape", "replay", ".", "--tape", "run.htape"],
        &["explain", "primer"],
    ] {
        assert!(parse(args).is_ok(), "refused replacement {args:?}");
    }
}

#[test]
fn released_command_schema_covers_parser() {
    use crate::{Action, COMMANDS, CompilerOption, Invocation, describe};
    use std::collections::BTreeSet;

    for (first, second) in [("-o", "--output"), ("--output", "-o")] {
        assert!(
            parse(["lean", "extract", first, "a", second, "b"].map(str::to_owned)).is_err(),
            "accepted duplicate output through {first} and {second}"
        );
    }
    let Action::Invoke(Invocation::Compiler(test)) =
        parse(["test", "--exact", "app@1/main/a", "--exact", "app@1/main/b"].map(str::to_owned))
            .unwrap()
    else {
        panic!("expected test request");
    };
    assert_eq!(
        test.options,
        [
            CompilerOption::TestExact("app@1/main/a".into()),
            CompilerOption::TestExact("app@1/main/b".into()),
        ],
    );
    let Action::Invoke(Invocation::Compiler(run)) = parse(
        [
            "run", "-o", "a", "--output", "b", "--", "--output", "c", "--json",
        ]
        .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected run request");
    };
    assert_eq!(
        run.options,
        [
            CompilerOption::Output("a".into()),
            CompilerOption::Output("b".into())
        ],
    );
    assert_eq!(run.arguments, ["--output", "c", "--json"]);

    let mut paths = BTreeSet::new();
    for command in COMMANDS {
        assert!(
            paths.insert(command.name),
            "duplicate command {}",
            command.name
        );
        let schema = describe(command);
        assert!(
            matches!(
                schema["result"]["type"].as_str(),
                Some("help" | "finite" | "stream" | "ndjson")
            ),
            "{}",
            command.name
        );
        let words: Vec<_> = command.name.split_ascii_whitespace().collect();
        let parse_command = |extra: &[&str]| {
            crate::parse(
                words
                    .iter()
                    .copied()
                    .chain(extra.iter().copied())
                    .map(str::to_owned),
            )
        };
        for flag in ["--help", "-h"] {
            let Action::Help(Some(selected)) = parse_command(&[flag, "--json"]).unwrap() else {
                panic!("{} {flag} did not select help", command.name);
            };
            assert_eq!(selected.name, schema["name"]);
        }
        assert!(
            parse_command(&["--unregistered-option"]).is_err(),
            "{}",
            command.name
        );
        let mut aliases = BTreeSet::new();
        for option in schema["options"].as_array().unwrap() {
            let multiplicity = option["multiplicity"].as_str().unwrap_or_else(|| {
                panic!(
                    "{} has no multiplicity for {}",
                    command.name, option["names"]
                )
            });
            assert!(matches!(multiplicity, "once" | "repeatable" | "last_wins"));
            let names = option["names"].as_array().unwrap();
            let canonical = names[0].as_str().unwrap();
            match (command.name, canonical) {
                ("op get", "--wait" | "--context") | ("lean extract", "-o") => {
                    assert_eq!(multiplicity, "once");
                }
                ("test", "--exact") => assert_eq!(multiplicity, "repeatable"),
                ("run", "-o") => assert_eq!(multiplicity, "last_wins"),
                _ => {}
            }
            for name in names {
                let name = name.as_str().unwrap();
                assert!(aliases.insert(name), "duplicate {name} in {}", command.name);
                if ["-h", "--help"].contains(&name) {
                    continue;
                }
                let assigned;
                let mut args = Vec::new();
                if schema["operands"].as_str().unwrap().starts_with("host/") {
                    args.push(
                        "host/00000000000000000000000000000000/00000000000000000000000000000000",
                    );
                } else if schema["operands"] == "one_or_pair" {
                    args.push("in");
                }
                args.push(name);
                match option["syntax"].as_str().unwrap() {
                    "value" => {
                        assert!(
                            parse_command(&args).is_err(),
                            "{} {name} takes a value",
                            command.name
                        );
                        args.push("example");
                    }
                    "optional_equals" => {
                        assert!(matches!(parse_command(&args), Ok(Action::Invoke(_))));
                        assigned = format!("{name}=1s");
                        *args.last_mut().unwrap() = &assigned;
                        assert!(matches!(parse_command(&args), Ok(Action::Invoke(_))));
                    }
                    "optional_value" => args.push("sampled"),
                    "switch" => {}
                    other => panic!("unknown flag syntax {other}"),
                }
                assert!(
                    matches!(parse_command(&args), Ok(Action::Invoke(_))),
                    "{} {args:?}",
                    command.name
                );
                args.push(canonical);
                match option["syntax"].as_str().unwrap() {
                    "value" => args.push("another"),
                    "optional_value" => args.push("exact"),
                    _ => {}
                }
                assert_eq!(
                    parse_command(&args).is_err(),
                    multiplicity == "once",
                    "{} {args:?}",
                    command.name
                );
            }
        }
        let children = schema["subcommands"].as_array().unwrap();
        let prefix = format!("{} ", command.name);
        let expected: BTreeSet<_> = COMMANDS
            .iter()
            .filter_map(|child| child.name.strip_prefix(&prefix))
            .filter(|rest| !rest.contains(' '))
            .collect();
        assert_eq!(
            children
                .iter()
                .map(|child| child.as_str().unwrap())
                .collect::<BTreeSet<_>>(),
            expected
        );
        let operand_counts = match schema["operands"].as_str().unwrap() {
            "namespace" => {
                assert!(matches!(parse_command(&[]), Ok(Action::Help(Some(_)))));
                assert!(parse_command(&["unregistered-subcommand"]).is_err());
                continue;
            }
            form if form.starts_with("host/") => {
                assert!(parse_command(&[]).is_err());
                assert!(parse_command(&["fail"]).is_err());
                assert_eq!(
                    parse_command(&["@file.json"]).is_ok(),
                    form.contains("@RECEIPT")
                );
                continue;
            }
            "none" => [true, false, false, false],
            "one" | "guest_tail" => [true, true, false, false],
            "pair" | "sql" => [true, true, true, false],
            "one_or_pair" => [false, true, true, false],
            "many" => [true; 4],
            other => panic!("unknown operand form {other}"),
        };
        for (n, accepted) in operand_counts.into_iter().enumerate() {
            let operands = ["p", "q", "r"];
            assert_eq!(
                parse_command(&operands[..n]).is_ok(),
                accepted,
                "{} {n} operands",
                command.name
            );
        }
        let tail = parse_command(&["--", "--unregistered-option"]);
        assert_eq!(
            tail.is_ok(),
            schema["operands"] == "guest_tail",
            "{} guest delimiter",
            command.name
        );
    }
}

#[test]
fn bare_box_host_entrypoints() {
    use crate::{FleetOption, HostOption, HostReadyOption, Invocation, UpOption};
    let parse = |args: &[&str]| crate::parse(args.iter().copied().map(str::to_owned));
    assert!(matches!(parse(&["up"]), Ok(Action::Invoke(_))));
    assert!(matches!(parse(&["host", "run"]), Ok(Action::Invoke(_))));
    assert!(matches!(parse(&["host", "ready"]), Ok(Action::Invoke(_))));
    assert!(parse(&["host", "--state", "state"]).is_err());
    for flag in ["--admission", "--edge-http", "--edge-https"] {
        for entry in [&["up"][..], &["host", "run"], &["launcher"]] {
            assert!(parse(&[entry, &[flag, "value"]].concat()).is_err());
        }
    }

    let Action::Invoke(Invocation::Up(up)) = parse(&[
        "up",
        "--state",
        "/var/lib/cenote",
        "--units",
        "/tmp/units",
        "--ports",
        "8080,8443",
        "--fleet-listen",
        "127.0.0.1:7443",
        "--invitation",
        "invite",
    ])
    .unwrap() else {
        panic!("expected up invocation");
    };
    assert_eq!(
        up.options,
        vec![
            UpOption::HostState("/var/lib/cenote".into()),
            UpOption::UpUnits("/tmp/units".into()),
            UpOption::UpPorts("8080,8443".into()),
            UpOption::UpFleetListen("127.0.0.1:7443".into()),
            UpOption::Invitation("invite".into()),
        ]
    );
    assert!(parse(&["up", "--state", "/a", "--state", "/b"]).is_err());
    assert!(parse(&["up", "--units", "/a", "--units", "/b"]).is_err());
    assert!(parse(&["up", "--ports", "80", "--ports", "8080"]).is_err());
    assert!(
        parse(&[
            "up",
            "--fleet-listen",
            "127.0.0.1:7443",
            "--fleet-listen",
            "127.0.0.1:7444"
        ])
        .is_err()
    );
    assert!(parse(&["up", "--invitation", "a", "--invitation", "b"]).is_err());

    let Action::Invoke(Invocation::Host(host_run)) = parse(&[
        "host",
        "run",
        "--state",
        "/var/lib/cenote",
        "--ports",
        "8080",
        "--external-controller",
    ])
    .unwrap() else {
        panic!("expected host run invocation");
    };
    assert_eq!(
        host_run.options,
        vec![
            HostOption::HostState("/var/lib/cenote".into()),
            HostOption::UpPorts("8080".into()),
            HostOption::ExternalController,
        ]
    );

    let ready_args = ["host", "ready", "--state", "/a", "--fleet-only"];
    let Action::Invoke(Invocation::HostReady(ready)) = parse(&ready_args).unwrap() else {
        panic!("expected host ready invocation");
    };
    let expected = [
        HostReadyOption::HostState("/a".into()),
        HostReadyOption::FleetOnly,
    ];
    assert_eq!(ready.options, expected);
    assert!(parse(&["host", "ready", "--state", "/a", "--state", "/b"]).is_err());

    let Action::Invoke(Invocation::Fleet(fleet_ctl)) = parse(&[
        "fleet",
        "control",
        "--state",
        "/var/lib/cenote",
        "--listen",
        "127.0.0.1:7443",
        "--founder",
    ])
    .unwrap() else {
        panic!("expected fleet control invocation");
    };
    assert_eq!(
        fleet_ctl.options,
        vec![
            FleetOption::FleetState("/var/lib/cenote".into()),
            FleetOption::FleetListen("127.0.0.1:7443".into()),
            FleetOption::FleetFounder,
        ]
    );
    assert!(parse(&["fleet", "status", "--state", "/a", "--founder"]).is_err());

    let Action::Invoke(Invocation::Fleet(fleet_dev)) = parse(&[
        "fleet",
        "dev",
        "start",
        "--nodes",
        "3",
        "--port",
        "19000",
        "--no-fsync",
        "--json",
    ])
    .unwrap() else {
        panic!("expected fleet dev invocation");
    };
    assert_eq!(fleet_dev.command.name, "fleet dev");
    assert_eq!(fleet_dev.positional.as_deref(), Some("start"));
    assert_eq!(
        fleet_dev.options,
        vec![
            FleetOption::FleetNodes("3".into()),
            FleetOption::FleetPort("19000".into()),
            FleetOption::FleetNoFsync,
            FleetOption::Json,
        ]
    );

    let Action::Invoke(Invocation::Fleet(fleet_snap)) = parse(&[
        "fleet",
        "dev",
        "snapshot",
        "before-upgrade",
        "--state",
        "/tmp/fd",
    ])
    .unwrap() else {
        panic!("expected fleet dev snapshot invocation");
    };
    assert_eq!(fleet_snap.positional.as_deref(), Some("snapshot"));
    assert_eq!(fleet_snap.arguments, vec!["before-upgrade".to_owned()]);
    assert_eq!(
        fleet_snap.options,
        vec![FleetOption::FleetState("/tmp/fd".into())]
    );
}

#[test]
fn fleet_remove_waits_for_retained_or_erased() {
    use crate::FleetOption;
    let parse = |args: &[&str]| crate::parse(args.iter().map(|word| (*word).to_owned()));
    let options = |args: &[&str]| match parse(args) {
        Ok(Action::Invoke(crate::Invocation::Fleet(request))) => request.options,
        _ => panic!("fleet remove did not parse as a fleet invocation"),
    };
    let with = |extra| options(&["fleet", "remove", "--place", "7", "--state", "s", extra]);
    assert_eq!(with("--wait")[2], FleetOption::Wait(None));
    let five = Some(std::time::Duration::from_secs(5));
    assert_eq!(with("--wait=5s")[2], FleetOption::Wait(five));
    assert_eq!(with("--wait=erased")[2], FleetOption::WaitErased);
    let mut drain = vec!["fleet", "drain", "3", "--state", "s", "--wait=erased"];
    assert!(parse(&drain).is_err(), "only remove waits for an erase");
    drain.pop();
    assert!(parse(&drain).is_ok());
}

#[test]
fn fleet_invite_uses_controller_allocated_identity() {
    let parse = |args: &[&str]| crate::parse(args.iter().map(|word| (*word).to_owned()));
    let Ok(Action::Invoke(crate::Invocation::Fleet(request))) = parse(&[
        "fleet",
        "invite",
        "--state",
        "ctl",
        "--expires-at",
        "123",
        "--json",
    ]) else {
        panic!("fleet invite did not select the Fleet controller");
    };
    assert_eq!(request.command.name, "fleet invite");
    assert!(request.positional.is_none());
    for args in [
        &[
            "fleet",
            "invite",
            "8",
            "--pin",
            "abcd",
            "--listen",
            "127.0.0.1:99",
        ][..],
        &["fleet", "control", "--node", "8"],
        &["host", "enroll", "8", "--seed", "abcd"],
        &["fleet", "deploy", "group", "--place", "1", "--host", "8"],
    ] {
        assert!(parse(args).is_err(), "accepted retired arguments {args:?}");
    }
}

#[test]
fn store_export_parses_options_and_collection_scope() {
    use crate::{Invocation, StoreOption};
    let run = |words: &[&str]| parse(words.iter().map(|s| s.to_string()));
    let Action::Invoke(Invocation::Store(req)) = run(&[
        "store",
        "export",
        "./state",
        "orders",
        "users",
        "--format",
        "parquet",
        "--out",
        "./dump",
        "--at",
        "version:0,4",
        "--since",
        "./prev/manifest.json",
        "--json",
    ])
    .unwrap() else {
        panic!("expected store export invocation");
    };
    assert_eq!(req.command.name, "store export");
    assert_eq!(req.positional.as_deref(), Some("./state"));
    assert_eq!(req.arguments, vec!["orders", "users"]);
    assert_eq!(
        req.options,
        vec![
            StoreOption::DeskFormat("parquet".into()),
            StoreOption::DeskOut("./dump".into()),
            StoreOption::DeskAt("version:0,4".into()),
            StoreOption::DeskSince("./prev/manifest.json".into()),
            StoreOption::Json,
        ]
    );
    assert!(
        run(&[
            "store",
            "export",
            "group:app",
            "--state",
            "./host",
            "--format",
            "csv",
            "--out",
            "./dump",
        ])
        .is_ok()
    );
    assert!(matches!(
        run(&["store", "export", "--help"]).unwrap(),
        Action::Help(Some(spec)) if spec.name == "store export"
    ));
}

#[test]
fn store_horizon_parses_source_and_optional_state() {
    use crate::{Invocation, StoreOption};
    let run = |words: &[&str]| parse(words.iter().map(|s| s.to_string()));
    let Action::Invoke(Invocation::Store(plain)) = run(&["store", "horizon", "./store"]).unwrap()
    else {
        panic!("expected store horizon invocation");
    };
    assert_eq!(plain.command.name, "store horizon");
    assert_eq!(plain.positional.as_deref(), Some("./store"));
    assert!(plain.arguments.is_empty());
    assert!(plain.options.is_empty());

    let Action::Invoke(Invocation::Store(with_state)) =
        run(&["store", "horizon", "@bucket.json", "--state", "/var/hirsel"]).unwrap()
    else {
        panic!("expected store horizon invocation with --state");
    };
    assert_eq!(with_state.positional.as_deref(), Some("@bucket.json"));
    assert_eq!(
        with_state.options,
        vec![StoreOption::HostState("/var/hirsel".into())]
    );
    let Action::Invoke(Invocation::Store(missing)) = run(&["store", "horizon"]).unwrap() else {
        panic!("expected store horizon invocation with missing positional");
    };
    assert!(missing.positional.is_none());
    assert!(run(&["store", "horizon", "./a", "./b"]).is_err());
    assert!(matches!(
        run(&["store", "horizon", "--help"]).unwrap(),
        Action::Help(Some(spec)) if spec.name == "store horizon"
    ));
}

#[test]
fn deployment_rejects_operator_documents_and_creation_switch() {
    for argv in [
        &["deploy", "--spec", "group.hcfg"][..],
        &["deploy", "--create"],
        &["rollback", "1", "--spec", "group.hcfg"],
        &["ps", "--spec", "group.hcfg"],
        &["status", "--spec", "group.hcfg"],
        &["logs", "--spec", "group.hcfg"],
        &["host", "--admission", "admission.hcfg"],
        &["launcher", "--admission", "admission.hcfg"],
    ] {
        assert!(
            parse(argv.iter().copied().map(str::to_owned)).is_err(),
            "{argv:?}"
        );
    }
}

#[test]
fn operator_login_takes_one_host_and_one_invitation() {
    let accepts = |args: &[&str]| parse(args.iter().map(|arg| arg.to_string())).is_ok();
    assert!(accepts(&["host", "pair", "invite", "--context", "local"]));
    assert!(!accepts(&["login", "host", "--code", "12345678"]));
    assert!(!accepts(&["up", "--print-pin"]));
    assert!(accepts(&[
        "login",
        "example.org:4433",
        "--invitation",
        "workstation.invite"
    ]));
    assert!(accepts(&[
        "host",
        "run",
        "--set",
        "host.operator_listen=127.0.0.1:4433"
    ]));
    assert!(accepts(&[
        "launcher",
        "--set",
        "host.operator_listen=127.0.0.1:4433"
    ]));
    assert!(!accepts(&[
        "login",
        "example.org:4433",
        "--invitation",
        "a",
        "--invitation",
        "b"
    ]));
    assert!(!accepts(&[
        "login",
        "example.org:4433",
        "second",
        "--invitation",
        "a"
    ]));
    assert!(!accepts(&[
        "login",
        "example.org:4433",
        "--state",
        "dir",
        "--invitation",
        "a"
    ]));
}

#[test]
fn attached_short_flag_values() {
    use crate::{CompilerOption, Invocation};
    let run = |args: &[&str]| parse(args.iter().copied().map(str::to_owned));

    let Action::Invoke(Invocation::Compiler(attached)) =
        run(&["test", ".", "--workspace", "-j2"]).unwrap()
    else {
        panic!("expected test invocation");
    };
    let Action::Invoke(Invocation::Compiler(separate)) =
        run(&["test", ".", "--workspace", "-j", "2"]).unwrap()
    else {
        panic!("expected test invocation");
    };
    assert_eq!(attached.options, separate.options);
    assert_eq!(attached.typed, separate.typed);
    assert_eq!(
        attached.options,
        vec![
            CompilerOption::Workspace,
            CompilerOption::TestJobs("2".into())
        ]
    );

    let Action::Invoke(Invocation::Compiler(built)) = run(&["build", ".", "-oout/app"]).unwrap()
    else {
        panic!("expected build invocation");
    };
    assert_eq!(
        built.options,
        vec![CompilerOption::Output("out/app".into())]
    );

    let Action::Invoke(Invocation::Compiler(last_wins)) = run(&["test", "-j2", "-j4"]).unwrap()
    else {
        panic!("expected test invocation");
    };
    assert_eq!(
        last_wins.options,
        vec![
            CompilerOption::TestJobs("2".into()),
            CompilerOption::TestJobs("4".into()),
        ]
    );

    assert!(run(&["lean", "extract", "-oa", "-ob"]).is_err());
    assert!(run(&["test", "-h2"]).is_err());
    assert!(run(&["test", "-x2"]).is_err());
    assert!(run(&["test", "-é"]).is_err());
}

#[test]
fn secret_status_accepts_manifest_context_state_and_json() {
    use crate::{Invocation, SecretOption};

    let run = |words: &[&str]| parse(words.iter().map(|s| (*s).to_owned()));
    let Action::Invoke(Invocation::Secret(req)) = run(&[
        "secret",
        "status",
        "--manifest",
        "deploy/stack.hcfg",
        "--settings",
        "/etc/hirsel/host.hcfg",
        "--context",
        "prod",
        "--json",
    ])
    .unwrap() else {
        panic!("expected secret invocation");
    };
    assert_eq!(req.command.name, "secret status");
    assert_eq!(
        req.options,
        vec![
            SecretOption::SecretManifest("deploy/stack.hcfg".into()),
            SecretOption::SettingsFile("/etc/hirsel/host.hcfg".into()),
            SecretOption::Context("prod".into()),
            SecretOption::Json,
        ]
    );
    assert!(run(&["secret", "status", "--manifest", "a", "--manifest", "b"]).is_err());
    assert!(run(&["secret", "status", "--settings", "a", "--settings", "b"]).is_err());
    assert!(run(&["secret", "set", "api", "--manifest", "deploy"]).is_err());
    assert!(
        run(&[
            "secret",
            "set",
            "api",
            "--settings",
            "/etc/hirsel/host.hcfg"
        ])
        .is_err()
    );
    assert!(run(&["secret", "set", "api", "--json"]).is_err());
}

#[test]
fn front_add_parses_names_address_ttl_proxied_provider_and_host_flags() {
    use crate::{FrontOption, Invocation};

    let run = |words: &[&str]| parse(words.iter().map(|s| (*s).to_owned()));
    assert!(matches!(
        run(&["front"]).unwrap(),
        Action::Help(Some(spec)) if spec.name == "front"
    ));
    assert!(matches!(
        run(&["front", "add", "--help"]).unwrap(),
        Action::Help(Some(spec)) if spec.name == "front add"
    ));
    let Action::Invoke(Invocation::Front(req)) = run(&[
        "front",
        "add",
        "app.example.org",
        "api.example.org",
        "--address",
        "203.0.113.10,2001:db8::10",
        "--ttl",
        "300",
        "--proxied",
        "--provider",
        "cloudflare",
        "--settings",
        "/etc/hirsel/host.hcfg",
        "--state",
        "/var/lib/hirsel",
        "--json",
    ])
    .unwrap() else {
        panic!("expected front invocation");
    };
    assert_eq!(req.command.name, "front add");
    assert_eq!(req.positional.as_deref(), Some("app.example.org"));
    assert_eq!(req.arguments, vec!["api.example.org"]);
    assert_eq!(
        req.options,
        vec![
            FrontOption::FrontAddress("203.0.113.10,2001:db8::10".into()),
            FrontOption::FrontTtl("300".into()),
            FrontOption::FrontProxied,
            FrontOption::FrontProvider("cloudflare".into()),
            FrontOption::SettingsFile("/etc/hirsel/host.hcfg".into()),
            FrontOption::HostState("/var/lib/hirsel".into()),
            FrontOption::Json,
        ]
    );
    let Action::Invoke(Invocation::Front(manifest_req)) = run(&[
        "front",
        "add",
        "--manifest",
        "deploy/stack",
        "--address",
        "203.0.113.10",
        "--context",
        "prod",
    ])
    .unwrap() else {
        panic!("expected front manifest invocation");
    };
    assert!(manifest_req.positional.is_none());
    assert_eq!(
        manifest_req.options,
        vec![
            FrontOption::FrontManifest("deploy/stack".into()),
            FrontOption::FrontAddress("203.0.113.10".into()),
            FrontOption::Context("prod".into()),
        ]
    );
    assert!(
        run(&[
            "front",
            "add",
            "a.example.org",
            "--address",
            "1.1.1.1",
            "--address",
            "2.2.2.2"
        ])
        .is_err()
    );
    assert!(
        run(&[
            "front",
            "add",
            "a.example.org",
            "--ttl",
            "60",
            "--ttl",
            "120"
        ])
        .is_err()
    );
    assert!(run(&["front", "add", "a.example.org", "--proxied", "--proxied"]).is_err());
    assert!(run(&["front", "unknown"]).is_err());
}

#[test]
fn launcher_wake_phases_flag_is_opt_in() {
    use crate::{Action, Invocation, LauncherOption, parse};
    let run = |args: &[&str]| parse(args.iter().map(|word| (*word).to_owned()));

    let Action::Invoke(Invocation::Launcher(default_req)) =
        run(&["dev", "launcher", "--state", "s"]).unwrap()
    else {
        panic!("expected launcher invocation");
    };
    assert!(!default_req.options.contains(&LauncherOption::WakePhases));

    for cmd in [
        &["dev", "launcher", "--state", "s", "--hirsel-wake-phases"][..],
        &["launcher", "--state", "s", "--hirsel-wake-phases"][..],
    ] {
        let Action::Invoke(Invocation::Launcher(req)) = run(cmd).unwrap() else {
            panic!("expected launcher invocation for {cmd:?}");
        };
        assert!(req.options.contains(&LauncherOption::WakePhases));
    }
}

#[test]
fn dev_telemetry_args_keep_dev_launch_and_trace_distinct() {
    use crate::{DevControlOption, Invocation};

    let read = |args: &[&str]| parse(args.iter().copied().map(str::to_owned));
    let Action::Invoke(Invocation::DevControl(trace)) =
        read(&["dev", "trace", "app", "--follow", "--json"]).unwrap()
    else {
        panic!("expected dev trace");
    };
    assert_eq!(trace.positional.as_deref(), Some("app"));
    assert_eq!(
        trace.options,
        [DevControlOption::Follow, DevControlOption::Json]
    );
    assert!(read(&["dev", "trace", "--follow", "--follow"]).is_err());
    assert!(read(&["dev", "trace", "--record"]).is_err());
    let Action::Invoke(Invocation::Dev(dev)) =
        read(&["dev", "./trace", "--record", "--", "--follow"]).unwrap()
    else {
        panic!("expected a dev launch");
    };
    assert_eq!(dev.positional.as_deref(), Some("./trace"));
    assert_eq!(dev.arguments, ["--follow"]);
}

#[test]
fn lean_probe_takes_definitions_after_double_dash() {
    use crate::{Invocation, LeanOption};

    let read = |args: &[&str]| parse(args.iter().copied().map(str::to_owned));
    let Action::Invoke(Invocation::Lean(probe)) = read(&[
        "lean",
        "probe",
        "--inputs",
        "manifest.json",
        "--store",
        "store",
        "--",
        "app@1/main/a",
        "app@1/main/b",
    ])
    .unwrap() else {
        panic!("expected lean probe invocation");
    };
    assert_eq!(probe.command.name, "lean probe");
    assert_eq!(probe.positional, None);
    assert_eq!(
        probe.options,
        [
            LeanOption::Inputs("manifest.json".into()),
            LeanOption::Store("store".into()),
        ]
    );
    assert_eq!(probe.arguments, ["app@1/main/a", "app@1/main/b"]);
}

#[test]
fn docs_commands_declare_offline_schema_and_exits() {
    use crate::{DocsOption, Invocation, describe, named};

    let read = |args: &[&str]| parse(args.iter().copied().map(str::to_owned));
    let Action::Invoke(Invocation::Docs(search)) = read(&[
        "docs",
        "search",
        "OWN-7",
        "--section",
        "rules",
        "--limit",
        "10",
        "--json",
    ])
    .unwrap() else {
        panic!("expected docs search invocation");
    };
    assert_eq!(search.command.name, "docs search");
    assert_eq!(search.positional.as_deref(), Some("OWN-7"));
    assert_eq!(
        search.options,
        [
            DocsOption::DocsSection("rules".into()),
            DocsOption::DocsLimit("10".into()),
            DocsOption::Json,
        ]
    );

    let Action::Invoke(Invocation::Docs(show)) =
        read(&["docs", "show", "guide/primer#ownership", "--json"]).unwrap()
    else {
        panic!("expected docs show invocation");
    };
    assert_eq!(show.command.name, "docs show");
    assert_eq!(show.positional.as_deref(), Some("guide/primer#ownership"));

    let Action::Invoke(Invocation::Docs(dump)) =
        read(&["docs", "dump", "/tmp/hirsel-docs", "--json"]).unwrap()
    else {
        panic!("expected docs dump invocation");
    };
    assert_eq!(dump.command.name, "docs dump");
    assert_eq!(dump.positional.as_deref(), Some("/tmp/hirsel-docs"));

    for cmd in ["docs search", "docs show", "docs dump"] {
        let spec = named(cmd).unwrap();
        let codes = spec.exits.codes();
        assert_eq!(codes, vec![0, 1, 2, 6, 66, 75], "{cmd} exits");
        let schema = describe(spec);
        assert_eq!(schema["result"]["v"], hirsel_envelope::SCHEMA_VERSION);
    }
}
