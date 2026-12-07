#[test]
fn bare_net_grant_is_refused_before_discovery_with_the_rule_syntax() {
    let result = super::dispatch::run(
        hirsel_compiler_id::IDENTITY,
        ["run", "unused", "--grant", "Net"]
            .map(str::to_owned)
            .to_vec(),
    );
    let error = result
        .err()
        .expect("a bare Net grant cannot confer authority");
    assert!(error.to_string().contains(hirsel_core_net::RULE_SYNTAX));

    let tls_case = super::dispatch::run(
        hirsel_compiler_id::IDENTITY,
        [
            "run",
            "unused",
            "--grant",
            "Net=Tls *.example.com 443-443 system",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    let tls_err = tls_case
        .err()
        .expect("lowercase system trust must be refused")
        .to_string();
    assert!(tls_err.contains("`System`"), "{tls_err}");
    assert!(tls_err.contains("case-sensitive"), "{tls_err}");
}

/// L38 (names half): a `--exact` selector, an `--entry` and a `Foreign` grant on a scoped
/// package read back as the package, module and item they name, split at the first `@`,
/// and two scopes with one `NAME` stay two packages.
#[test]
fn scoped_selectors_and_foreign_grants_split_at_the_first_at() {
    use hirsel_cli_args::CompilerOption as Opt;
    let flags = super::flags::CompilerFlags::read(
        vec![
            Opt::TestExact("local/app@1/main/uses_json".into()),
            Opt::TestExact("b.test/json@1/json/version".into()),
            Opt::Entry("a.test/json@1/json/version".into()),
            Opt::Grant("Foreign=fixture.test/demo@1/api/A".into()),
        ],
        "run",
    )
    .expect("scoped names are valid definition paths");
    let parts = |written: &String| {
        let p = crate::definition_path::parse(written).unwrap();
        (
            p.0.package.name.clone(),
            p.0.package.version.clone(),
            p.0.modules.join("/"),
            p.0.name.clone(),
        )
    };
    let part =
        |n: &str, m: &str, i: &str| (n.to_owned(), "1".to_owned(), m.to_owned(), i.to_owned());
    assert_eq!(
        flags.test_exact.iter().map(parts).collect::<Vec<_>>(),
        [
            part("local/app", "main", "uses_json"),
            part("b.test/json", "json", "version")
        ]
    );
    assert_eq!(
        parts(flags.entry.as_ref().unwrap()),
        part("a.test/json", "json", "version")
    );
    assert_ne!(flags.entry.as_ref(), flags.test_exact.get(1));
    assert!(flags.grants.foreign.contains("fixture.test/demo@1/api/A"));
}

/// Gavel G3: `--frozen` is exactly `--locked --offline`, with Cargo's meaning, on every command
/// that resolves a package directory (packages.md §8). Each
/// row gives whether the request may use the network (package fetches, HTTP remote caches and the
/// launcher's toolchain acquisition) and whether it may write the lock; the oracle is Cargo's
/// documented flag table. Bugs it catches: a command that accepts `--offline` and drops it,
/// `--frozen` meaning anything but the pair (before G3 `audit --frozen` never checked the lock),
/// one flag order overriding another, and a launcher that fetches a toolchain under `--offline`.
#[test]
fn frozen_is_locked_offline_on_every_package_command() {
    use hirsel_cli_args::{Action, Invocation};
    let table: [(&[&str], bool, bool); 8] = [
        (&[], true, true),
        (&["--locked"], true, false),
        (&["--offline"], false, true),
        (&["--frozen"], false, false),
        (&["--locked", "--offline"], false, false),
        (&["--offline", "--locked"], false, false),
        (&["--frozen", "--locked"], false, false),
        (&["--offline", "--frozen", "--locked"], false, false),
    ];
    let commands = [
        "check",
        "fix",
        "build",
        "run",
        "test",
        "inspect",
        "tape replay",
        "lock",
        "fetch",
        "pack",
        "audit",
    ];
    for command in commands {
        for (flags, network, writes_lock) in table {
            let args: Vec<String> = command
                .split(' ')
                .chain(flags.iter().copied())
                .map(str::to_owned)
                .collect();
            let mode = match hirsel_cli_args::parse(args.clone()) {
                Ok(Action::Invoke(Invocation::Compiler(mut request))) => {
                    super::packages::options(&mut request, command).0
                }
                Ok(Action::Invoke(Invocation::Audit(request))) => {
                    hirsel_cli_package::package_audit::mode(&request.options)
                }
                _ => panic!("{args:?} is not a package request"),
            };
            assert_eq!(!mode.transport().is_offline(), network, "{args:?}: network");
            assert_eq!(mode.flag().is_none(), writes_lock, "{args:?}: lock writes");
            let os: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
            assert_eq!(
                !hirsel_cli_args::requires_offline(&os),
                network,
                "{args:?}: launcher toolchain acquisition"
            );
        }
    }
}
