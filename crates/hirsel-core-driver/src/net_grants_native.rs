fn wire_net_source(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(
        r#"
fn one_rule(take r: Rule) -> List[Rule] {
    let mut rules: List[Rule] = list.new()
    list.push(mut rules, take r)
    take rules
}
pub fn main(n: Net) -> Result[(), Exit] waits {
    match host.connect(n, Addr(ip: V4(134744072u32), port: 80), Never) { Error(Denied) => {}, _ => return Error(Exit(status: 1)) }
    let (listener0, local) = match host.listen(n, Addr(ip: V4(2130706433u32), port: 0), 16) {
        Ok(take opened) => take opened,
        Error(Denied) => return Error(Exit(status: 3)),
        Error(_) => return Error(Exit(status: 2))
    }
    let mut listener = listener0
    let client = result.unwrap(host.connect(n, local, Never))
    let (server, peer) = result.unwrap(host.accept(mut listener, Never))
    if local.port == 0 || peer.port == 0 { return Error(Exit(status: 6)) }
    match peer.ip { V4(2130706433u32) => {}, _ => return Error(Exit(status: 7)) }
    match host.listen(n, Addr(ip: V4(0u32), port: 0), 16) { Error(Denied) => {}, _ => return Error(Exit(status: 4)) }
    let child = result.unwrap(net.narrow(n, one_rule(Rule(dir: Connect, prefix: V4(2130706433u32), bits: 32, ports: (80u16, 80u16), reach: Any))))
    match host.connect(child, Addr(ip: V4(2130706433u32), port: 81), Never) { Error(Denied) => {}, _ => return Error(Exit(status: 5)) }
    // NET-18: 126.0.0.0/7 holds public addresses, so the public child keeps it,
    // and a loopback connect it covers is refused and counted once.
    let public = result.unwrap(net.narrow(n, one_rule(Rule(dir: Connect, prefix: V4(0u32), bits: 0, ports: (1u16, 65535u16), reach: Public))))
    match host.connect(public, local, Never) { Error(Denied) => {}, _ => return Error(Exit(status: 8)) }
    if net.denials(n).not_public != 1 { return Error(Exit(status: 9)) }
    match net.class(V4(2130706433u32)) { Loopback => {}, _ => return Error(Exit(status: 10)) }
    match net.narrow(n, one_rule(Rule(dir: Listen, prefix: V4(0u32), bits: 0, ports: (1u16, 65535u16), reach: Public))) { Error(_) => {}, _ => return Error(Exit(status: 11)) }
    Ok(())
}
"#,
        dir.path(),
    );
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{}",
        serde_json::to_string(&product.machine_diagnostics().unwrap()).unwrap()
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << 1;
    let bare = product.build(&entry, &options).unwrap();
    assert_not_started(
        &Command::new(bare.executable).output().unwrap(),
        &format!(
            "not started: Net requires --grant {}\n",
            hirsel_core_net::RULE_SYNTAX
        ),
    );
    options.net_rules = ["Connect 126.0.0.0/7 1-65535", "Listen 127.0.0.0/8 0-65535"]
        .map(|r| hirsel_core_net::GrantRule::parse(r).unwrap())
        .to_vec();
    let granted = product.build(&entry, &options).unwrap();
    assert!(
        granted.linked,
        "the executable key includes explicit Net rules"
    );
    run_clean(&granted.executable, 0);
    options.net_rules =
        vec![hirsel_core_net::GrantRule::parse("Connect 127.0.0.0/8 1-65535").unwrap()];
    let changed = product.build(&entry, &options).unwrap();
    assert!(changed.linked);
    run_clean(&changed.executable, 3);
}
#[test]
fn wire_net_source_cranelift() {
    wire_net_source(Backend::Cranelift);
}
#[test]
fn wire_net_source_llvm() {
    wire_net_source(Backend::Llvm);
}

/// CAP-1 and CAP-7. A wildcard grants only its own names, narrowing preserves
/// the intersection, and a Secret's source cannot also become public input.
#[test]
fn env_authority_bounds_the_snapshot_and_refuses_secret_overlap() {
    use hirsel_core_net::{EnvPatterns, EnvSnapshot, SecretGrant};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
pub fn access(e: Env) -> u8 {
    match env.get(e, "PRIVATE_VALUE") {
        Error(Denied) => {},
        _ => return 11,
    }
    let n = result.unwrap(env.narrow(e, "APP_A,PRIVATE_VALUE"))
    match (env.get(n, "PRIVATE_VALUE"), env.get(n, "APP_B")) {
        (Error(Denied), Error(Denied)) => {},
        _ => return 12,
    }
    match (env.name(n, 0), env.get(n, "APP_A")) {
        (Some(name), Ok(Some(value))) if env.len(n) == 1 && name == "APP_A" && value == "a" => {},
        _ => return 13,
    }
    0
}

pub fn main(e: Env, secret: Secret) -> Result[(), Exit] {
    let status = access(e)
    if status == 0 { Ok(()) } else { Error(Exit(status: status)) }
}
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let access = hirsel_core_ir::Identity::plain(DefPath::from_full("app@1/main/access").unwrap());
    let checked = product.units([access.clone()], 65536).unwrap();
    let modules = checked.modules().unwrap();
    let (module, function) = hirsel_core_materialize::join(&modules, &access).unwrap();
    let env = EnvSnapshot {
        patterns: EnvPatterns::parse("APP_*").unwrap(),
        entries: vec![
            ("APP_A".into(), b"a".to_vec()),
            ("APP_B".into(), b"b".to_vec()),
        ],
    };
    assert_eq!(
        hirsel_core_eval::run_stdio(&module, function, &[0], 1 << 20, &[], Some(env)).outcome,
        hirsel_core_eval::Outcome::Returned(vec![0]),
        "11 means an ungranted value escaped, 12 means narrowing widened or failed to remove a name, 13 means the intersection lost a covered value",
    );

    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = 1 << grant_kind("Env").unwrap();
    options
        .secret_grants
        .push(SecretGrant::new("secret", "env:PRIVATE_VALUE", "tls_send(test.example)").unwrap());
    let launch = |patterns| {
        let mut options = options.clone();
        options.env_patterns = EnvPatterns::parse(patterns);
        let built = product.build(&entry, &options).unwrap();
        Command::new(&built.executable)
            .env_clear()
            .env("APP_A", "a")
            .env("APP_B", "b")
            .env("PRIVATE_VALUE", "fixture")
            .output()
            .unwrap()
    };
    let accepted = launch("APP_*");
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "11 means an ungranted value escaped, 12 means narrowing widened or failed to remove a name, 13 means the intersection lost a covered value: {:?}",
        accepted.stderr
    );
    assert_not_started(
        &launch("APP_*,PRIVATE_*"),
        "not started: Env grant covers Secret source variable \"PRIVATE_VALUE\"\n",
    );
}
