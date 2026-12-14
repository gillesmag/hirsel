use super::*;

/// NET-18 `public_reach_narrows`: `Public` is valid only on a `Connect` rule
/// that holds a public address; an intersection is `Public` when either side
/// is, and reaches nothing when no public address is left. Expected values
/// are the spec's table, not this crate's.
#[test]
fn public_reach_narrows() {
    let public = |text: &str| Rule::parse(&format!("{text} public"));
    for bind in [
        "Listen 0.0.0.0/0 1-65535",
        "UdpBind 0.0.0.0/0 1-65535",
        "UdpSend 0.0.0.0/0 1-65535",
    ] {
        assert!(public(bind).is_err(), "{bind}");
    }
    // Holes and embeddings: none of these holds a public address.
    for none in [
        "Connect 10.0.0.0/8 1-1",
        "Connect 224.0.0.0/3 1-65535",
        "Connect 64:ff9b::a00:0/104 1-65535",
        "Connect 2002:a00::/24 1-65535",
        "Connect 2001:0:a00::/40 1-65535",
        "Connect fc00::/7 1-65535",
        "Connect 2001:db8::/32 1-65535",
    ] {
        assert!(public(none).is_err(), "{none}");
    }
    for some in [
        "Connect 0.0.0.0/0 1-65535",
        "Connect ::/0 1-65535",
        "Connect 64:ff9b::/96 1-65535",
        "Connect 2002::/16 1-65535",
        "Connect 2001::/32 1-65535",
        "Connect 126.0.0.0/7 1-65535",
        "Connect 8.8.8.8/32 53-53",
    ] {
        assert!(public(some).is_ok(), "{some}");
    }
    let any = Rule::parse("Connect 0.0.0.0/0 1-65535").unwrap();
    let world = public("Connect 0.0.0.0/0 443-443").unwrap();
    assert_eq!(any.intersect(world).unwrap().reach, Reach::Public);
    assert_eq!(world.intersect(any).unwrap().reach, Reach::Public);
    assert_eq!(any.intersect(any).unwrap().reach, Reach::Any);
    assert_eq!(
        world.intersect(Rule::parse("Connect 10.0.0.0/8 1-65535").unwrap()),
        None
    );
    let mixed = world
        .intersect(Rule::parse("Connect 126.0.0.0/7 1-65535").unwrap())
        .unwrap();
    assert!(mixed.permits(mixed.dir, 0, 0, 0x7e00_0001, 443));
    assert!(!mixed.permits(mixed.dir, 0, 0, 0x7f00_0001, 443));
    assert!(not_public(
        [mixed].into_iter(),
        mixed.dir,
        0,
        0,
        0x7f00_0001,
        443
    ));
    assert!(!not_public(
        [mixed].into_iter(),
        mixed.dir,
        0,
        0,
        0x7f00_0001,
        80
    ));
    assert_eq!(
        address_denial([mixed].into_iter(), mixed.dir, 0, 0, 0x7f00_0001, 443),
        Some(1)
    );
}

#[test]
fn unspecified_prefix_requires_the_family_wildcard() {
    for dir in AddressDirection::ALL {
        for (ip, width, port) in [("0.0.0.0", 32, 13478), ("::", 128, 3478)] {
            for bits in 1..=width {
                let row = format!("{} {ip}/{bits} {port}-{port}", dir.word());
                assert_eq!(
                    GrantRule::parse(&row).unwrap_err(),
                    format!("invalid Net rule `{row}`: spell the wildcard as {ip}/0")
                );
            }
        }
    }
    let listen = Rule::parse("Listen 0.0.0.0/0 13478-13478").unwrap();
    assert!(listen.permits(AddressDirection::Listen, 0, 0, 0, 13478));
}

#[test]
fn udp_grants_bind_and_send_with_distinct_authority() {
    let bind = Rule::parse("UdpBind 0.0.0.0/0 1-1023").unwrap();
    let remaining = Rule::parse("UdpBind 0.0.0.0/0 1024-65535").unwrap();
    let send = Rule::parse("UdpSend 0.0.0.0/0 1-65535").unwrap();
    let tcp = Rule::parse("Listen 0.0.0.0/0 1-65535").unwrap();
    let loopback = Rule::parse("UdpBind 127.0.0.0/8 1-65535").unwrap();
    assert!(bind.intersect(tcp).is_none());
    assert!(bind.intersect(send).is_none());
    assert_eq!(bind.intersect(loopback).unwrap().last, 1023);
    assert_eq!(
        address_denial([bind, send, tcp].into_iter(), bind.dir, 0, 0, 0, 0),
        None,
    );
    assert_eq!(
        address_denial([bind, remaining].into_iter(), bind.dir, 0, 0, 0, 0),
        None,
    );
    assert_eq!(
        address_denial([loopback].into_iter(), bind.dir, 0, 0, 0, 0),
        Some(1)
    );
    assert!(send.permits(send.dir, 0, 0, 0x7f000001, 53));
    assert!(!send.permits(send.dir, 0, 0, 0, 53));
    assert!(!send.permits(send.dir, 0, 0, u64::from(u32::MAX), 53));
    let v6 = Rule::parse("UdpSend ::/0 1-65535").unwrap();
    assert!(!v6.permits(v6.dir, 1, 0, 0xffff_7f00_0001, 53));
    assert!(!v6.permits(v6.dir, 1, 0xfe80_0000_0000_0000, 1, 53));
    assert_eq!(GrantRule::Address(send).logical_size(), 37);
    // Every direction's row decodes as that address rule, never as a text-carrying kind.
    for dir in AddressDirection::ALL {
        let rule = Rule::parse(&format!("{} 127.0.0.0/8 1-65535", dir.word())).unwrap();
        // SAFETY: an address row contains no borrowed text.
        assert_eq!(
            unsafe { RuleView::address(rule).decode() },
            Some(GrantRule::Address(rule))
        );
    }
    let row = RuleRow::from(send);
    for invalid in [
        RuleRow { dir: 5, ..row },
        RuleRow { family: 2, ..row },
        RuleRow { reach: 2, ..row },
    ] {
        assert!(invalid.decode().is_none());
    }
}

#[test]
fn secret_grant_policy_grammar() {
    // TLS-5: `to <patterns>` is CLI sugar for tls_send(<patterns>), so
    // `to mac` sends to the host `mac` and grants no MAC use; a bare name
    // is no policy; the policy is the longest suffix that parses.
    let policy = |spec: &str| {
        SecretGrant::parse(spec)
            .ok()
            .map(|g| (g.source().text(), g.policy().text()))
    };
    let pair = |source: &str, policy: &str| Some((source.to_owned(), policy.to_owned()));
    assert_eq!(
        policy("Secret:k=env:V to mac"),
        pair("env:V", "tls_send(mac)")
    );
    assert_eq!(
        policy("Secret:k=env:V to ALPHA.TEST.,10.0.0.7 mac"),
        pair("env:V", "tls_send(alpha.test,10.0.0.7) mac")
    );
    assert_eq!(
        policy("Secret:k=file:/run/my mac/db wrap sign(ed25519)"),
        pair("file:/run/my mac/db", "sign(ed25519) wrap")
    );
    assert_eq!(policy("Secret:k=env:V alpha.test"), None);
    // TLS-5: a bare `*` is not a `tls_send` pattern, alone or in a list,
    // in a grant or in a seal/unwrap policy.
    assert_eq!(policy("Secret:k=env:V to *"), None);
    assert_eq!(policy("Secret:k=env:V to a.test,*"), None);
    assert_eq!(SecretPolicy::parse("tls_send(a.test,*) mac"), None);
    assert_eq!(
        SecretPolicy::parse("tls_send(a.test) tls_send(b.test)"),
        None
    );
    // TLS-5 allows a single AEAD construction on a designation.
    for uses in [
        "aead(aes256-gcm) open(chacha20-poly1305)",
        "open(chacha20-poly1305) open(aes256-gcm)",
    ] {
        assert_eq!(SecretPolicy::parse(uses), None, "{uses}");
        assert!(SecretGrant::new("k", "env:V", uses).is_none(), "{uses}");
    }
    let combined = "aead(aes256-gcm) wrap";
    assert_eq!(
        policy(&format!("Secret:k=env:V {combined}")),
        pair("env:V", combined)
    );
    // Typed SecretGrant and CredGrant parse once at the boundary and preserve canonical text.
    let secret = SecretGrant::parse("Secret:db=dotenv:/etc/app.env#DB_KEY wrap mac").unwrap();
    assert_eq!(secret.parameter(), "db");
    assert!(matches!(
        secret.source(),
        SecretSource::Dotenv { path, field } if path == "/etc/app.env" && field.as_str() == "DB_KEY"
    ));
    assert_eq!(secret.source().text(), "dotenv:/etc/app.env#DB_KEY");
    assert_eq!(secret.policy().text(), "mac wrap");
    assert!(SecretGrant::new("", "env:V", "mac").is_none());

    let cred = CredGrant::parse("Cred:aws=imds wrap mac").unwrap();
    assert_eq!(cred.parameter(), "aws");
    assert_eq!(cred.source(), &CredSource::Imds(CredSource::DEFAULT_IMDS));
    assert_eq!(cred.source().text(), "imds");
    assert_eq!(cred.policy().text(), "mac wrap");
    assert!(CredGrant::new("", "imds", "mac").is_err());
    assert!(CredGrant::new("aws", "imds", "tls_ticket").is_err());

    // LaunchPlan derives grant_mask and per-kind bindings directly from parameters.
    use hirsel_core_ids::launch::GrantKind;
    let plan = LaunchPlan {
        parameters: vec![
            LaunchParameter {
                index: 0,
                name: "root".into(),
                binding: LaunchBinding::Dir(Some(".".into())),
            },
            LaunchParameter {
                index: 0,
                name: "clock".into(),
                binding: LaunchBinding::Masked {
                    kind: MaskedGrant::Clock,
                    granted: true,
                },
            },
            LaunchParameter {
                index: 0,
                name: "net".into(),
                binding: LaunchBinding::Masked {
                    kind: MaskedGrant::Net,
                    granted: false,
                },
            },
            LaunchParameter {
                index: 0,
                name: "db".into(),
                binding: LaunchBinding::Secret(Some(secret.clone())),
            },
            LaunchParameter {
                index: 0,
                name: "aws".into(),
                binding: LaunchBinding::Cred(Some(cred.clone())),
            },
            LaunchParameter {
                index: 0,
                name: "ffi".into(),
                binding: LaunchBinding::Foreign,
            },
        ],
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 0,
        place_allowance: None,
        accepts_place_links: false,
        target: String::new(),
    };
    assert_eq!(
        plan.grant_mask(),
        GrantKind::Clock.bit() | GrantKind::Foreign.bit()
    );
    assert_eq!(plan.directories().collect::<Vec<_>>(), vec!["."]);
    assert_eq!(
        plan.secret_grants().collect::<Vec<_>>(),
        vec![Some(&secret)]
    );
    assert_eq!(plan.cred_grants().collect::<Vec<_>>(), vec![Some(&cred)]);
}
#[test]
fn rules_intersect_directions_prefixes_ports_and_validate_boundaries() {
    let parent = Rule::parse("Connect 127.0.0.0/8 20-90").unwrap();
    let child = Rule::parse("Connect 127.0.0.0/16 80-100").unwrap();
    let narrowed = parent.intersect(child).unwrap();
    assert_eq!((narrowed.bits, narrowed.first, narrowed.last), (16, 80, 90));
    assert!(narrowed.permits(AddressDirection::Connect, 0, 0, 0x7f000001, 80));
    for r in [
        "Connect 127.0.0.1/8 0-80",
        "Connect 0.0.0.0/33 0-80",
        "Listen ::/129 0-80",
        "Connect ::ffff:0:0/96 0-80",
        "UdpBind fe80::/10 1000-2000",
        "UdpSend 255.255.255.255/32 53-53",
        "Listen 0.0.0.0/0 0-0",
        "Connect ::/0 81-80",
    ] {
        assert!(Rule::parse(r).is_err(), "{r}");
    }
    assert!(
        parent
            .intersect(Rule::parse("Listen 127.0.0.0/8 20-90").unwrap())
            .is_none()
    );
    let v6 = Rule::parse("Connect ::/0 0-65535").unwrap();
    assert!(!v6.permits(AddressDirection::Connect, 1, 0, 0xffff7f000001, 80));
    assert!(!v6.permits(AddressDirection::Connect, 1, 0xfe80000000000000, 1, 80));
    assert!(!v6.permits(AddressDirection::Connect, 1, 0, 0, 80));
    let listen = Rule::parse("Listen 0.0.0.0/0 0-65535").unwrap();
    assert!(listen.permits(AddressDirection::Listen, 0, 0, 0, 0));
    assert!(Rule { last: 80, ..listen }.permits(AddressDirection::Listen, 0, 0, 0x7f000001, 0));
    assert!(!Rule::parse("Listen 127.0.0.0/8 0-65535").unwrap().permits(
        AddressDirection::Listen,
        0,
        0,
        0,
        80
    ));
}
#[test]
fn exec_narrowing_matches_both_grants_and_charges_the_result() {
    use super::exec::{ArgToken, ExecRule, ExecRules, Form, Names, ProfileRules};
    use ArgToken::{Any, Lit, Rest};
    use std::collections::BTreeMap;

    // Scan the original pattern, independently of prefix lengths and intersection.
    fn admits(tokens: &[ArgToken], args: &[&[u8]]) -> bool {
        match tokens.split_first() {
            None => args.is_empty(),
            Some((Rest, _)) => true,
            Some((token, rest)) => args.split_first().is_some_and(|(arg, tail)| {
                (*token == Any || matches!(token, Lit(bytes) if bytes == arg)) && admits(rest, tail)
            }),
        }
    }

    let a = Lit(b"a".to_vec());
    let b = Lit(b"b".to_vec());
    let c = Lit(b"c".to_vec());
    let examples = [
        (
            vec![a.clone(), Rest],
            vec![a.clone(), b.clone(), c.clone()],
            Some(vec![a.clone(), b.clone(), c]),
        ),
        (vec![a.clone()], vec![a.clone(), b.clone(), Rest], None),
        (vec![Any], vec![Any], Some(vec![Any])),
        (vec![], vec![Rest], Some(vec![])),
    ];
    for (left, right, expected) in examples {
        assert_eq!(
            Form::new(left)
                .unwrap()
                .intersect(&Form::new(right).unwrap()),
            expected.map(|tokens| Form::new(tokens).unwrap()),
        );
    }

    let mut inputs = vec![vec![]];
    for len in 1..=4 {
        for word in 0..1 << len {
            inputs.push(
                (0..len)
                    .map(|i| {
                        if word & (1 << i) == 0 {
                            b"a".as_slice()
                        } else {
                            b"b".as_slice()
                        }
                    })
                    .collect(),
            );
        }
    }
    let mut forms = vec![vec![], vec![Rest]];
    for x in [a.clone(), b.clone(), Any] {
        forms.push(vec![x.clone()]);
        forms.push(vec![x.clone(), Rest]);
        for y in [a.clone(), b.clone(), Any] {
            forms.push(vec![x.clone(), y.clone()]);
            forms.push(vec![x.clone(), y, Rest]);
        }
    }
    let program = || "git".to_owned();
    let names = |s| Names::parse(s).unwrap();
    let host = |tokens: &[ArgToken]| {
        ExecRules::host(BTreeMap::from([(
            program(),
            ProfileRules::host(
                vec![Form::new(tokens.to_vec()).unwrap()],
                ["CALLER".into()].into(),
                ["work".into()].into(),
                ["FIXED".into()].into(),
                true,
            ),
        )]))
    };

    for left in &forms {
        let parent = host(left);
        for right in &forms {
            let narrowed = parent
                .narrow(&ExecRule::Form(
                    program(),
                    Form::new(right.clone()).unwrap(),
                ))
                .unwrap();
            for args in &inputs {
                assert_eq!(
                    narrowed.permits("git", args, &["CALLER"], "work", false),
                    admits(left, args) && admits(right, args),
                    "{left:?} and {right:?} for {args:?}",
                );
            }
        }
    }

    let parent = ExecRules::universal();
    let deny = parent
        .narrow(&ExecRule::Dirs(program(), names("")))
        .unwrap();
    for name in ["git", "other"] {
        for args in &inputs {
            for label in ["work", "other"] {
                assert_eq!(
                    deny.permits(name, args, &["CALLER"], label, false),
                    name != "git"
                );
            }
        }
    }
    assert!(
        !deny
            .narrow(&ExecRule::Programs(names("git")))
            .unwrap()
            .permits("git", &[], &[], "work", false)
    );
    assert_eq!(deny.charge(), Some(56)); // 32 + 8 remainder + 8 + 3, rounded.
    let narrow = parent
        .narrow(&ExecRule::Form(
            program(),
            Form::new(vec![Lit(b"status".to_vec())]).unwrap(),
        ))
        .unwrap();
    assert_eq!(narrow.charge(), Some(96)); // EXEC-2's worked example.
    let fixed = host(&[Rest])
        .narrow(&ExecRule::EnvKeys(program(), names("")))
        .unwrap();
    assert!(fixed.permits("git", &[], &[], "work", false));
    assert!(!fixed.permits("git", &[], &["FIXED"], "work", false));
    assert!(!fixed.permits("git", &[], &["CALLER"], "work", false));
    assert_eq!(fixed.charge(), Some(80)); // 32 + 11 + 16 + 8 + 12, rounded.
}

#[test]
fn unix_root_dot_names_the_startup_working_directory() {
    let grant = NetGrant::parse(["UnixRoot ctl .", "UnixConnect ctl launcher.sock"]).unwrap();
    assert_eq!(grant.roots["ctl"], ".");
    let row = RuleView::unix_root(3, "ctl.");
    // SAFETY: a string literal backs the row for the entire call.
    assert_eq!(unsafe { row.decode_unix_root() }, Some(("ctl", ".")));
    assert!(NetGrant::parse(["UnixRoot ctl ./other"]).is_err());
    let row = RuleView::unix_root(3, "ctl./other");
    // SAFETY: a string literal backs the row for the entire call.
    assert_eq!(unsafe { row.decode_unix_root() }, None);
}

#[test]
fn unix_rules_intersect_only_the_same_direction_root_and_path() {
    let exact = GrantRule::parse("UnixConnect pg .s.PGSQL.5432").unwrap();
    assert_eq!(exact.logical_size(), 24); // 8 + 2 + 13, rounded to 8.
    for other in [
        "UnixListen pg .s.PGSQL.5432",
        "UnixConnect other .s.PGSQL.5432",
        "UnixConnect pg .s.PGSQL.1234",
        "Connect 0.0.0.0/0 0-65535",
        "Tls pg.test 0-65535 System",
        "Resolve pg.test",
    ] {
        let other = GrantRule::parse(other).unwrap();
        assert_eq!(exact.intersect(&other), None);
        assert_eq!(other.intersect(&exact), None);
    }
    assert_eq!(exact.intersect(&exact), Some(exact));
    let parsed = NetGrant::parse(["UnixConnect pg x", "UnixRoot pg /run/pg"]).unwrap();
    assert_eq!(parsed.roots["pg"], "/run/pg");
    assert_eq!(parsed.rules.len(), 1);
    for rows in [
        vec!["UnixConnect pg x"],
        vec!["UnixRoot pg /run/pg", "UnixRoot pg /elsewhere"],
        vec!["UnixRoot pg run/pg"],
        vec!["UnixRoot pg /run/pg", "UnixConnect pg ../x"],
    ] {
        assert!(NetGrant::parse(rows).is_err());
    }
    assert!(
        NetGrant::parse(["UnixRoot pg /run/pg"])
            .unwrap()
            .rules
            .is_empty()
    );
}

// TL4. The truth table follows TLS-3's label-suffix rule.
#[test]
fn tls_rule_intersections_match_the_name_and_port_sets() {
    let names = ["a.test", "x.a.test", "y.x.a.test", "X.A.TEST.", "xa.test"]
        .map(|text| Name::parse(text).unwrap());
    let rules = [
        (
            "Tls *.a.test 440-450 System",
            [false, true, true, true, false],
            440..=450,
        ),
        (
            "Tls x.a.test 443-455 System",
            [false, true, false, true, false],
            443..=455,
        ),
        (
            "Tls *.x.a.test 440-450 System",
            [false, false, true, false, false],
            440..=450,
        ),
        // NET-18: a bare `*` covers every name.
        ("Tls * 442-452 System", [true; 5], 442..=452),
    ]
    .map(|(text, verdicts, ports)| (TlsRule::parse(text).unwrap(), verdicts, ports));
    let any = TlsRule::parse("Tls * 0-65535 System").unwrap();
    assert!(!GrantRule::Tls(any.clone()).is_served());
    let root = TlsRule::parse("Tls a.test,*.test 0-65535 System").unwrap();
    for (root, (a, a_names, a_ports)) in [&root, &any]
        .into_iter()
        .flat_map(|root| rules.iter().map(move |rule| (root, rule)))
    {
        for (b, b_names, b_ports) in &rules {
            for (first, second) in [(a, b), (b, a)] {
                let result = root.intersect(first).and_then(|r| r.intersect(second));
                for (i, name) in names.iter().enumerate() {
                    for port in 439..=456 {
                        let expected = a_names[i]
                            && b_names[i]
                            && a_ports.contains(&port)
                            && b_ports.contains(&port);
                        assert_eq!(
                            result
                                .as_ref()
                                .is_some_and(|r| { r.permits(name, port, TlsTrust::System) }),
                            expected,
                            "{first:?} then {second:?}, {name:?}:{port}"
                        );
                    }
                }
            }
        }
    }
    let roots = TlsRule::parse(&format!(
        "Tls *.a.test 440-450 Roots=sha256:{}",
        "00".repeat(32)
    ))
    .unwrap();
    assert!(root.intersect(&roots).is_none());
    let outside = TlsRule::parse("Tls *.a.test 1-1 System").unwrap();
    assert!(rules[0].0.intersect(&outside).is_none());
}

#[test]
fn resolve_narrow_only_keeps_the_shared_names() {
    let parent = GrantRule::parse("Resolve *.a.test,127.0.0.1").unwrap();
    let requested = GrantRule::parse("Resolve *.test,127.0.0.2,127.0.0.1").unwrap();
    for (a, b) in [(&parent, &requested), (&requested, &parent)] {
        let GrantRule::Resolve(result) = a.intersect(b).unwrap() else {
            panic!("NET-11 intersection must be a Resolve rule");
        };
        for (name, shared) in [
            ("x.a.test", true),
            ("X.A.TEST.", true),
            ("deep.x.a.test", true),
            ("a.test", false),
            ("xa.test", false),
            ("x.test", false),
            ("127.0.0.1", true),
            ("127.0.0.2", false),
        ] {
            assert_eq!(
                result.permits(&Name::parse(name).unwrap()),
                shared,
                "resolve_narrow_label_and_literal_authority: {name}"
            );
        }
    }
    let outside = GrantRule::parse("Resolve xa.test").unwrap();
    assert!(parent.intersect(&outside).is_none());
    // NET-18: `*` covers every name, literals included, and gives the
    // other pattern on intersection.
    let any = GrantRule::parse("Resolve *").unwrap();
    assert!(!any.is_served());
    let GrantRule::Resolve(every) = &any else {
        panic!("NET-11 rule must be a Resolve rule");
    };
    for name in ["x.a.test", "a.test", "127.0.0.9"] {
        assert!(every.permits(&Name::parse(name).unwrap()), "{name}");
    }
    assert_eq!(any.intersect(&parent), Some(parent.clone()));
    assert_eq!(parent.intersect(&any), Some(parent.clone()));
    let tls = GrantRule::parse("Tls *.a.test 0-65535 System").unwrap();
    assert!(parent.intersect(&tls).is_none());
}

#[test]
fn tls_rule_errors_explain_case_sensitive_system_and_syntax() {
    let err = TlsRule::parse_checked("Tls *.example.com 443-443 system").unwrap_err();
    assert!(err.contains("case-sensitive"), "{err}");
    assert!(err.contains("`System`"), "{err}");

    let bad_roots =
        TlsRule::parse_checked("Tls *.example.com 443-443 Roots=sha256:abcd").unwrap_err();
    assert!(bad_roots.contains("64 hex"), "{bad_roots}");

    let bad_ports = TlsRule::parse_checked("Tls *.example.com 443 System").unwrap_err();
    assert!(bad_ports.contains("port range"), "{bad_ports}");

    let bad_arity = TlsRule::parse_checked("Tls *.example.com 443-443").unwrap_err();
    assert!(bad_arity.contains("<hosts> <first>-<last>"), "{bad_arity}");

    let grant_err = GrantRule::parse("Tls *.example.com 443-443 system").unwrap_err();
    assert!(grant_err.contains("`System`"), "{grant_err}");
    assert!(grant_err.contains(RULE_SYNTAX), "{grant_err}");
}

#[test]
fn exec_policy_terminal_digest_vectors() {
    use crate::exec::Request;
    let read = |names: &str, a: &str, b: &str, extra: &str| {
        let request = Request::parse(&format!("policy {names}")).unwrap();
        let profile = |name, terminal| {
            format!(
                r#"("{name}", Profile(image: "/bin/t", sha256: "{}", argv0: "t", args: [[]], env: [], dirs: [("work", "/tmp")]{terminal}))"#,
                "00".repeat(32)
            )
        };
        let source = format!(
            "exec_v1.Policy(profiles: [{}, {}, {}])",
            profile("b", b),
            profile("extra", extra),
            profile("a", a)
        );
        request
            .read_from(std::path::Path::new("."), Ok(source))
            .unwrap()
    };
    let both_false = "54e1fbb01157e2aa3d580e83067906ad7592c15f3ec03b5581e2abfdca3b5df9";
    let b_true = "a40cfd4171e14c91fe0871da083cb3dac2e66ce7f49f6ac23d05def88628932e";
    for (names, a, b, extra, expected) in [
        ("a,b", "", "", "", both_false),
        (
            "b,a",
            ", terminal: false",
            "",
            ", terminal: true",
            both_false,
        ),
        ("a,b", "", ", terminal: true", "", b_true),
    ] {
        let policy = read(names, a, b, extra);
        let rules = policy.rules();
        assert!(rules.permits("a", &[], &[], "work", false));
        assert!(!rules.permits("a", &[], &[], "work", true));
        assert_eq!(
            rules.permits("b", &[], &[], "work", true),
            expected == b_true
        );
        let narrowed = rules
            .narrow(&crate::exec::ExecRule::NoTerminal("missing".into()))
            .unwrap();
        assert_eq!(narrowed.charge(), rules.charge());
        assert!(!narrowed.permits("missing", &[], &[], "work", false));
        assert_eq!(hirsel_core_ids::hex::encode(&policy.digest), expected);
    }
}

#[test]
fn exec_policy_key_order_preserves_the_digest() {
    let request = crate::exec::Request::parse("policy t").unwrap();
    let digest = |env, dirs| {
        let source = format!(
            r#"exec_v1.Policy(profiles: [("t", Profile(image: "/bin/t", sha256: "{}", argv0: "t", args: [[]], env: [{env}], dirs: [{dirs}], terminal: true))])"#,
            "00".repeat(32)
        );
        request
            .read_from(std::path::Path::new("."), Ok(source))
            .unwrap()
            .digest
    };
    assert_eq!(
        digest(
            r#"("AA", Caller), ("BB", Fixed("b")), ("CC", Caller)"#,
            r#"("x", "/x"), ("y", "/y")"#
        ),
        digest(
            r#"("CC", Caller), ("AA", Caller), ("BB", Fixed("b"))"#,
            r#"("y", "/y"), ("x", "/x")"#
        ),
    );
}

#[test]
fn exec_terminal_narrowing_preserves_the_universal_remainder() {
    use crate::exec::{ExecRule, ExecRules, Names};
    let parent = ExecRules::universal();
    let no_tty = ExecRule::NoTerminal("git".into());
    let programs = ExecRule::Programs(Names::parse("git,other").unwrap());
    let first = parent.narrow(&no_tty).unwrap();
    let twice = first.narrow(&no_tty).unwrap();
    assert_eq!(first.charge(), Some(80));
    assert_eq!(twice.charge(), Some(80));
    for rules in [
        first.narrow(&programs).unwrap(),
        parent.narrow(&programs).unwrap().narrow(&no_tty).unwrap(),
        twice,
    ] {
        assert!(rules.permits("git", &[], &[], "work", false));
        assert!(!rules.permits("git", &[], &[], "work", true));
        assert!(rules.permits("other", &[], &[], "work", true));
    }
    for name in ["", "git,other", "git\0"] {
        assert!(parent.narrow(&ExecRule::NoTerminal(name.into())).is_none());
    }
    let empty = ExecRule::Dirs("git".into(), Names::parse("").unwrap());
    let denied = parent.narrow(&empty).unwrap().narrow(&no_tty).unwrap();
    assert!(!denied.permits("git", &[], &[], "work", false));
    assert!(denied.permits("other", &[], &[], "work", true));
    assert_eq!(denied.charge(), Some(56));
}

/// EXEC-2: an installed profile names a recorded file by a path relative to the
/// installation root and carries its recorded pin. Each way a record or profile
/// can point outside the installation, or at bytes the record does not bind, is
/// refused before any root is consulted, and a policy read with no host path
/// has no root to resolve against.
#[test]
fn exec_installed_profiles_refuse_escapes_and_unbound_bytes() {
    let request = crate::exec::Request::parse("policy helper").unwrap();
    let pin = "11".repeat(32);
    let parse = |files: &str, image: &str, sha: &str, dir: &str| {
        let source = format!(
            r#"exec_v1.Policy(install: Some(Install(target: "t", files: [{files}])), profiles: [("helper", Profile(image: "{image}", sha256: "{sha}", argv0: "h", args: [[]], env: [], dirs: [("work", "{dir}")], installed: true))])"#
        );
        match request.read_from(std::path::Path::new("."), Ok(source)) {
            Ok(_) => panic!("{image} {dir}: a policy read without a host path has no root"),
            Err(refusal) => refusal,
        }
    };
    let listed = format!(r#"("bin/helper", "{pin}"), ("assets/a.txt", "{pin}")"#);
    for (files, image, sha, dir, cause) in [
        (
            listed.as_str(),
            "/bin/sh",
            pin.as_str(),
            "assets",
            "install image `/bin/sh` is absolute",
        ),
        (&listed, "bin/../bin/helper", &pin, "assets", "`.` or `..`"),
        (&listed, "bin/helper", &pin, "../outside", "`.` or `..`"),
        (
            &listed,
            "bin/other",
            &pin,
            "assets",
            "is not an installed file",
        ),
        (
            &listed,
            "bin/helper",
            &"22".repeat(32),
            "assets",
            "pin differs from the install record",
        ),
        (
            &listed,
            "bin/helper",
            &pin,
            "missing",
            "is not an installed directory",
        ),
        (
            &format!(r#"("bin/helper", "{pin}"), ("BIN/helper", "{pin}")"#),
            "bin/helper",
            &pin,
            "bin",
            "duplicate destination",
        ),
        (
            &format!(r#"("bin/helper", "{pin}"), ("bin", "{pin}")"#),
            "bin/helper",
            &pin,
            "bin",
            "duplicate destination as a file and a directory",
        ),
        (
            &listed,
            "bin/helper",
            &pin,
            "assets",
            "needs a policy file the launch reads from a host path",
        ),
    ] {
        let refusal = parse(files, image, sha, dir);
        assert!(refusal.contains(cause), "{image} {dir}: {refusal}");
    }
    let unrecorded = format!(
        r#"exec_v1.Policy(profiles: [("helper", Profile(image: "bin/helper", sha256: "{pin}", argv0: "h", args: [[]], env: [], dirs: [("work", ".")], installed: true))])"#
    );
    let refusal = request
        .read_from(std::path::Path::new("."), Ok(unrecorded))
        .err()
        .unwrap();
    assert!(
        refusal.contains("needs the policy's install record"),
        "{refusal}"
    );
}

/// Launch "Child environments": a grant reads the four ready-channel names `hirsel dev`
/// hands a development tool, and no grant reads any other toolchain, activation or loader
/// name, even one it lists exactly.
#[test]
fn env_grants_read_the_dev_ready_names_and_no_other_reserved_name() {
    let dev = [
        "HIRSEL_DEV_READY",
        "HIRSEL_DEV_SESSION",
        "HIRSEL_DEV_GENERATION",
        "HIRSEL_DEV_INPUT",
    ];
    let others = [
        "HIRSEL_DEV_OTHER",
        "HIRSEL_DEV_",
        "HIRSEL_HOME",
        "HIRSEL_NETWORK_SETTINGS",
        "LISTEN_FDS",
        "LD_PRELOAD",
    ];
    let exact = EnvPatterns::parse(&dev.join(",")).unwrap();
    let prefix = EnvPatterns::parse("HIRSEL_DEV_*").unwrap();
    let listed = EnvPatterns::parse(&others.join(",")).unwrap();
    let toolchain = EnvPatterns::parse("HIRSEL_*,LISTEN_*").unwrap();
    let unrelated = EnvPatterns::parse("APP_*").unwrap();
    for name in dev {
        assert!(exact.covers(name) && prefix.covers(name), "{name}");
        assert!(!unrelated.covers(name), "{name}");
    }
    for name in others {
        for grant in [&exact, &prefix, &listed, &toolchain] {
            assert!(!grant.covers(name), "{name} under {}", grant.text());
        }
    }
}
