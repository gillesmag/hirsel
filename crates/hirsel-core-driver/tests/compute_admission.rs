hirsel_guard::install!();

use hirsel_core_driver::{
    CheckRequest, Driver, LibraryInput, Meter,
    compute::{ComputeDescriptor, ComputeKit, ComputeProfile, Role},
    package,
};
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::{Identity, release_recipe::GrantBinding};
use hirsel_core_layout::{BuildTarget, Target};
use std::collections::BTreeMap;
use std::path::Path;

const SOURCE: &str = r#"
fn ambient() -> u64 { runtime.root_limit() }
pub fn selected(x: u64) -> u64 {
    if target.os == (Freestanding : target.Os) && target.arch == (Wasm32 : target.Arch) {
        int.zero_byte_marks(x)
    } else { ambient() }
}
pub fn identity(x: u64) -> u64 { x }
pub fn wide(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
    a ^ b ^ c ^ d ^ e ^ f
}
pub fn depth(n: u64) -> u64 { if n == 0 { 0 } else { depth(n - 1) + 1 } }
pub type Ledger: codec { postings: List[(u32, u64)] }
pub fn ledger(take records: Ledger) -> Ledger { take records }
pkg fn internal(x: u64) -> u64 { x }
pub opaque type Token: codec via u64(to: token_wire, from: token_read) { n: u64 }
fn token_wire(x: Token) -> View[u64] in x { view x.n }
fn token_read(take n: u64) -> Result[Token, ()] { Ok(Token(n: n)) }
pub fn token(x: Token) -> u64 { x.n }
pub fn effect() -> u64 { ambient() }
pub fn virtual_clock() -> u64 {
    let (_clock, _hand) = provide.clock(0, 0)
    0
}
pub fn blocking() -> u64 waits {
    let (_clock, hand0) = provide.clock(0, 0)
    let mut hand = hand0
    let _ = clock.idle(mut hand)
    1
}
pub fn carries(clock: Clock) -> u64 { 0 }
fn invoke(f: fn() -> u64) -> u64 { f() }
fn one() -> u64 { 1 }
pub fn known_callback() -> u64 { invoke(one) }
fn two() -> u64 { 2 }
pub fn indirect_relay() -> u64 {
    let callbacks = [one, two]
    let relay = fn(f: fn() -> u64) -> fn() -> u64 { f }
    let chosen = relay(callbacks[1]);
    chosen()
}
pub fn captured_callback() -> u64 {
    let callbacks = [one, two]
    let run = scoped fn() -> u64 { callbacks[1]() }
    run()
}
pub fn changed_capture() -> u64 {
    let mut chosen: fn() -> u64 = one
    let change = scoped fn() { chosen = two }
    change()
    chosen()
}
pub fn indirect() -> u64 {
    let mut fs: List[fn() -> u64] = list.with_capacity(1)
    list.push(mut fs, one)
    (fs[0])()
}
pub fn callback() -> u64 { invoke(ambient) }
pub opaque type Checked: codec via u64(to: wire, from: read_checked) { n: u64 }
fn wire(x: Checked) -> View[u64] in x { view x.n }
fn read_checked(take n: u64) -> Result[Checked, ()] {
    if ambient() == n { Error(()) } else { Ok(Checked(n: n)) }
}
pub fn decoded(x: Checked) -> u64 { x.n }
resource type Cleanup { n: u64 } drop(c) { let _ = ambient() }
pub fn cleaned(n: u64) -> u64 {
    let c = result.unwrap(Cleanup(n: n))
    c.n
}
type Meter { steps: u64 }
pub fn cell_meter(n: u64) -> u64 {
    let meter = cell.new(Meter(steps: n))
    let mut s = cell.get(meter)
    s.steps += 1
    cell.set(meter, s)
    cell.into_inner(take meter).steps
}
type ColRow { label: String, n: u64 }
pub fn columns_drop(n: u64) -> u64 {
    let mut c: Columns[ColRow] = columns.new()
    columns.push(mut c, ColRow(label: string.from("row"), n: n))
    c.n[0] + string.byte_len(c.label[0])
}
pub fn argon2_hash_len() -> u64 {
    let cost = Argon2Cost(memory_kib: 8, passes: 1, lanes: 1)
    let mut phc = string.new()
    result.unwrap(std.argon2.hash(mut phc, b"pass", b"saltsalt", cost))
    string.byte_len(phc)
}
pub fn ed25519_bad() -> bool {
    ed25519.verify(b"", b"msg", b"")
}
const LOOPBACK: AddressClass = net.class(V4(127, 0, 0, 1))
pub fn net_loopback() -> bool {
    match LOOPBACK {
        Loopback => true,
        _ => false,
    }
}
pub type Machine { cells: List[u64] }
pub fn m_open() -> Machine { Machine(cells: list.new()) }
pub fn m_try(n: u64) -> Result[Machine, u64] {
    if n == 0 { Error(n) } else { Ok(m_open()) }
}
pub fn m_step(mut m: Machine, x: u64) -> u64 {
    list.push(mut m.cells, x)
    list.len(m.cells)
}
pub fn m_view(m: Machine, x: u64) -> u64 { list.len(m.cells) + x }
pub fn m_take(take m: Machine) -> u64 { list.len(m.cells) }
pub fn m_second(x: u64, m: Machine) -> u64 { x }
pub fn m_nested() -> Option[Machine] { None }
pub fn m_failed(n: u64) -> Result[u64, Machine] { Ok(n) }
pub fn m_mut(m: Machine, mut xs: List[u64]) -> u64 { list.len(xs) }
type Hidden { n: u64 }
pub fn hidden_open() -> Hidden { Hidden(n: 0) }
pub type Generic[T] { x: T }
pub type Caller { f: fn() -> u64 }
pub fn caller_open() -> Caller { Caller(f: one) }
type Wire { sock: UdpSocket, rx: Bytes }
type Core { tick: u64, udp: Option[Wire], openers: List[Option[packet.Opener]], clock: Option[Clock] }
fn core_new() -> Core { Core(tick: 0, udp: None, openers: list.new(), clock: None) }
fn core_step(mut c: Core, n: u64) -> u64 {
    c.tick += n
    c.tick
}
pub fn core_run(n: u64) -> u64 {
    let mut c = core_new()
    core_step(mut c, n)
}
fn phase_ns(timing: Option[Clock], prev: u64) -> u64 {
    match timing {
        Some(clk) => host.mono_ns(clk),
        None => prev,
    }
}
fn hot_tick(timing: Option[Clock], n: u64) -> u64 { phase_ns(timing, n) }
pub fn timed_tick(n: u64) -> u64 { hot_tick(None, n) }
fn quiet_tick(timing: Option[Clock], n: u64) -> u64 {
    match timing {
        Some(_) => n + 1,
        None => n,
    }
}
pub fn untimed_tick(n: u64) -> u64 { quiet_tick(None, n) }
pub type Bench { core: Core }
pub fn bench_open() -> Bench { Bench(core: core_new()) }
pub fn bench_step(mut b: Bench, n: u64) -> u64 { core_step(mut b.core, n) }
pub type Timed { clock: Clock }
pub fn timed_open() -> Timed {
    let (clock, _hand) = provide.clock(0, 0)
    Timed(clock: clock)
}
pub type ServerConfig: send { match_id: u64, zone: String, tick_hz: u32 }
pub fn configured(take c: ServerConfig) -> u64 { c.match_id }
"#;

fn check_stateless(
    driver: &mut Driver,
    request: &CheckRequest,
    package: &hirsel_core_ids::PackageId,
    root: DefPath,
    meter: &mut Meter,
) -> String {
    driver
        .check_compute(request.clone(), package, &[root], None, &[], None, meter)
        .unwrap_err()
        .to_string()
}

#[test]
fn only_selected_closed_compute_roots_are_admitted() {
    let before = [
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "aarch64-apple-ios",
        "aarch64-apple-ios-sim",
    ];
    for (i, triple) in before.into_iter().enumerate() {
        let native = Target::from_triple(triple).unwrap();
        assert_eq!(BuildTarget::Native(native).index(), i);
        assert_eq!(BuildTarget::ALL[i].triple(), triple);
    }
    assert_eq!(BuildTarget::Wasm32.index(), 5);
    assert!(Target::from_triple("wasm32-unknown-unknown").is_none());
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut meter = Meter::new(false);
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let library = CheckRequest::libraries(&libraries, &dir.path().join("image")).unwrap();
    let (checked, image) = driver.produce_image(library, &mut meter).unwrap();
    let store_helper = DefPath::from_full("std@1/file/write").unwrap();
    assert!(checked.demand_body(&store_helper).is_ok());
    let image = image.unwrap_or_else(|| panic!("{:?}", checked.diagnostics));
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(app.join("main.hirsel"), SOURCE).unwrap();
    let mut request = CheckRequest::program(&app, &libraries, &dir.path().join("check")).unwrap();
    let root_package = package("local/app");
    request
        .inputs
        .packages
        .retain(|p| p.package == root_package);
    request.entry = None;
    request.library = LibraryInput::Image(image);
    let path = |name: &str| DefPath::from_full(&format!("local/app@1/main/{name}")).unwrap();
    let mut check = |request: &CheckRequest, names: &[&str], cached: Option<&ComputeDescriptor>| {
        let roots = names.iter().map(|name| path(*name)).collect::<Vec<_>>();
        driver.check_compute(
            request.clone(),
            &package("local/app"),
            &roots,
            None,
            &[],
            cached,
            &mut meter,
        )
    };
    let names = [
        "selected",
        "identity",
        "known_callback",
        "token",
        "ledger",
        "cell_meter",
        "columns_drop",
        "argon2_hash_len",
        "ed25519_bad",
        "net_loopback",
        // Types are admitted by name: a reached layout or signature may name a
        // handle compute lacks (cli.md "Compute admission").
        "core_run",
        "untimed_tick",
    ];
    let good = check(&request, &names, None).unwrap();
    assert_eq!(good.exports.len(), names.len());
    let invoke = Identity::plain(path("invoke")).digest();
    let adapter = Identity::plain(path("one$callable[fn() -> u64]")).digest();
    let indirect = good
        .indirect
        .iter()
        .find(|site| site.caller == invoke)
        .unwrap();
    assert_eq!(indirect.targets, [adapter].into());
    let two = Identity::plain(path("two$callable[fn() -> u64]")).digest();
    for export in ["indirect_relay", "captured_callback"] {
        let descriptor = check(&request, &[export], None).unwrap();
        let callback_targets = descriptor
            .indirect
            .iter()
            .filter(|site| site.targets.contains(&adapter) || site.targets.contains(&two))
            .map(|site| &site.targets)
            .collect::<Vec<_>>();
        assert_eq!(callback_targets, [&std::collections::BTreeSet::from([two])]);
    }
    let changed = check(&request, &["changed_capture"], None).unwrap_err();
    assert!(
        changed.to_string().contains("unresolved indirect call"),
        "{changed}"
    );
    assert!(
        good.bodies
            .iter()
            .any(|(id, _)| *id == Identity::plain(path("one")))
    );
    let persisted: ComputeDescriptor =
        serde_json::from_slice(&serde_json::to_vec(&good).unwrap()).unwrap();
    let reversed: Vec<_> = names.iter().rev().copied().collect();
    assert_eq!(
        check(&request, &reversed, Some(&persisted))
            .unwrap()
            .hash()
            .unwrap(),
        good.hash().unwrap()
    );
    assert!(
        good.bodies
            .iter()
            .any(|(id, _)| id.definition.to_string() == "std@1/int/zero_byte_marks")
    );
    for absent in [path("ambient"), store_helper] {
        assert!(
            good.bodies
                .iter()
                .all(|(id, _)| id != &Identity::plain(absent.clone()))
        );
    }
    let sentinel = app.join("compute.wasm");
    std::fs::write(&sentinel, b"existing output").unwrap();
    for (name, reason) in [
        ("effect", "runtime.root_limit"),
        ("virtual_clock", "provide.clock"),
        ("blocking", "synchronous"),
        ("internal", "public function"),
        ("carries", "capability"),
        ("indirect", "indirect"),
        ("callback", "runtime.root_limit"),
        ("decoded", "runtime.root_limit"),
        ("cleaned", "runtime.root_limit"),
        ("timed_tick", "unavailable runtime operation Host(MonoNs)"),
        // A nominal type crosses only by its declared codec.
        ("configured", "ServerConfig is not declared codec"),
    ] {
        let err = check(&request, &[name], None).unwrap_err().to_string();
        assert!(
            err.contains(&path(name).to_string()) && err.contains(reason),
            "{name}: {err}"
        );
    }
    // Reach is not narrowed by what a value can be: the `Some` arm is retained,
    // and the refusal names the function whose code reads the clock.
    let err = check(&request, &["timed_tick"], None);
    let chain = [path("timed_tick"), path("hot_tick"), path("phase_ns")]
        .map(|p| p.to_string())
        .join(" -> ");
    let err = err.unwrap_err().to_string();
    assert!(
        err.contains(&format!(
            "{}: compute reaches unavailable runtime operation Host(MonoNs)\n  {chain} at byte ",
            path("timed_tick")
        )),
        "{err}"
    );
    use hirsel_core_resolve::Containment;
    for (containment, reason) in [
        (
            Containment::Native(hirsel_core_ids::ForeignThread::Any),
            "Native foreign call",
        ),
        (Containment::Wasm, "Wasm foreign call"),
    ] {
        let mut foreign = request.clone();
        let fixture = libraries.join("programs/wasm_laws");
        for name in ["laws", "native"] {
            foreign.inputs.packages[0]
                .sources
                .push(hirsel_core_resolve::ModuleSource {
                    package_path: None,
                    file: fixture.join(format!("{name}.hirsel")),
                    modules: vec![name.into()],
                    signatures: false,
                    captured: None,
                    foreign: (name == "native").then_some(containment),
                });
        }
        let helper = dir.path().join("zzforeign.hirsel");
        std::fs::write(
            &helper,
            r#"fn token() -> Foreign[laws.Box] { fail("test") }
pub fn probe() -> u64 { native.count(token()) }"#,
        )
        .unwrap();
        foreign.inputs.packages[0]
            .sources
            .push(hirsel_core_resolve::ModuleSource {
                package_path: None,
                file: helper,
                modules: vec!["zzforeign".into()],
                signatures: false,
                captured: None,
                foreign: None,
            });
        let root = DefPath::from_full("local/app@1/zzforeign/probe").unwrap();
        let rejected = driver.check_compute(
            foreign,
            &package("local/app"),
            &[root],
            None,
            &[],
            None,
            &mut meter,
        );
        let err = rejected.unwrap_err().to_string();
        assert!(
            err.contains("zzforeign/probe") && err.contains("native/count") && err.contains(reason),
            "{err}"
        );
    }
    let explicit = [path("identity")];
    let grant = GrantBinding {
        ordinal: 0,
        kind: GrantKind::Clock,
        values: Vec::new(),
        policy: None,
        archive: None,
    };
    for (roots, grants, reason) in [
        (&[][..], &[][..], "explicit export"),
        (&explicit[..], std::slice::from_ref(&grant), "launch grants"),
    ] {
        let err = driver
            .check_compute(
                request.clone(),
                &root_package,
                roots,
                None,
                grants,
                None,
                &mut meter,
            )
            .unwrap_err();
        assert!(err.to_string().contains(reason), "{err}");
    }
    // The role comes from the signature, and the refusals are those of the state table.
    let mut machine = |state: &str, names: &[&str]| {
        let roots = names.iter().map(|name| path(*name)).collect::<Vec<_>>();
        driver.check_compute(
            request.clone(),
            &root_package,
            &roots,
            Some(&path(state)),
            &[],
            None,
            &mut meter,
        )
    };
    let roles = machine(
        "Machine",
        &["identity", "m_open", "m_step", "m_try", "m_view"],
    )
    .unwrap()
    .exports
    .iter()
    .map(|export| export.role)
    .collect::<Vec<_>>();
    assert_eq!(
        roles,
        [Role::Call, Role::Open, Role::Step, Role::Open, Role::View]
    );
    // A state type may name handles compute lacks when no reached code makes
    // one: `Bench` holds `Core`'s socket, opener and clock fields, all None.
    let roles = machine("Bench", &["bench_open", "bench_step"])
        .unwrap()
        .exports
        .iter()
        .map(|export| export.role)
        .collect::<Vec<_>>();
    assert_eq!(roles, [Role::Open, Role::Step]);
    for (state, names, reason) in [
        (
            "Machine",
            &["m_step", "m_view"][..],
            "compute_state: no open export",
        ),
        (
            "Machine",
            &["identity"][..],
            "compute_state: no open export",
        ),
        (
            "Machine",
            &["m_open", "m_take"][..],
            "m_take: take state parameter",
        ),
        (
            "Machine",
            &["m_open", "m_second"][..],
            "m_second: state type outside the state position",
        ),
        (
            "Machine",
            &["m_open", "m_nested"][..],
            "m_nested: state type outside the state position",
        ),
        (
            "Machine",
            &["m_open", "m_failed"][..],
            "m_failed: state type outside the state position",
        ),
        (
            "Machine",
            &["m_open", "m_mut"][..],
            "m_mut: mutable export parameter",
        ),
        (
            "Hidden",
            &["hidden_open"][..],
            "compute_state: expected a public type",
        ),
        (
            "Generic",
            &["identity"][..],
            "compute_state: expected a closed owned type",
        ),
        (
            "identity",
            &["identity"][..],
            "compute_state: expected a closed owned type",
        ),
        // The state position follows rule A like any other: an open that
        // makes a clock is refused for the operation, not for the type.
        ("Timed", &["timed_open"][..], "provide.clock"),
        (
            "Caller",
            &["caller_open"][..],
            "compute_state: state carries a callable in",
        ),
    ] {
        let err = machine(state, names).unwrap_err().to_string();
        assert!(err.contains(reason), "{state} {names:?}: {err}");
    }
    // With no state type a `mut` first parameter is no step.
    let err = check_stateless(
        &mut driver,
        &request,
        &root_package,
        path("m_step"),
        &mut meter,
    );
    assert!(err.contains("m_step: mutable export parameter"), "{err}");

    // Only an activation that can recurse is checked against the stack
    // (FAIL-17's Wasm32 clause), so admission refuses a stack below the
    // largest such frame and states it, and admits that size. Exports with no
    // recursion need no activation stack at all.
    // A kit opens only with this compiler's runtime surface. This kit holds
    // nothing else, so a profile refusal must come before the compiler opens
    // any other kit input.
    let kit_dir = dir.path().join("kit");
    std::fs::create_dir(&kit_dir).unwrap();
    std::fs::write(
        kit_dir.join("compute-rt.json"),
        hirsel_core_layout::compute_rt::json(),
    )
    .unwrap();
    let kit = ComputeKit::open(&kit_dir).unwrap();
    let mut compile = |roots: &[&str], stack: u32| {
        let roots = roots.iter().map(|name| path(name)).collect::<Vec<_>>();
        driver
            .compile_compute(
                request.clone(),
                &root_package,
                &roots,
                &kit,
                ComputeProfile {
                    memory_pages: 2,
                    stack_bytes: stack,
                    cleanup_bytes: 0,
                },
                &mut meter,
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    let refusal =
        |stack: u32| format!("compute.stack_bytes: {stack} bytes are below the minimum of ");
    let error = compile(&["identity", "depth"], 1).unwrap_err();
    let minimum: u32 = error
        .strip_prefix(&refusal(1))
        .and_then(|rest| rest.strip_suffix(" bytes for one activation frame"))
        .unwrap_or_else(|| panic!("{error}"))
        .parse()
        .unwrap();
    // A recursive frame holds the 24-byte header and `n`'s 8-byte cell, and
    // frames advance in multiples of 16 (compute ABI frame layout).
    assert!(minimum >= 32 && minimum.is_multiple_of(16), "{minimum}");
    let below = compile(&["identity", "depth"], minimum - 1).unwrap_err();
    assert_eq!(
        below,
        format!(
            "{}{minimum} bytes for one activation frame",
            refusal(minimum - 1)
        )
    );
    for (roots, stack) in [
        (&["identity", "depth"][..], minimum),
        (&["identity", "wide"][..], 0),
    ] {
        if let Err(error) = compile(roots, stack) {
            assert!(!error.starts_with("compute.stack_bytes:"), "{error}");
        }
    }

    std::fs::write(
        app.join("main.hirsel"),
        SOURCE.replace("int.zero_byte_marks(x)", "int.zero_byte_marks(x + 1)"),
    )
    .unwrap();
    let roots = names.map(path);
    let err = driver
        .check_compute(
            request.clone(),
            &package("local/app"),
            &roots,
            None,
            &[],
            Some(&good),
            &mut meter,
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("stale compute descriptor"), "{err}");
    assert_eq!(std::fs::read(sentinel).unwrap(), b"existing output");
}

#[test]
fn compute_admits_pure_exports_with_transitive_authority_ceilings() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(
        workspace.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["app", "bridge", "leaf"])"#,
    )
    .unwrap();
    let bridge_edge = r#"[("leaf", Path(package: "fixture.test/leaf", major: 1,
        path: "../leaf", authority: [Clock]))]"#;
    for (name, dependencies, source) in [
        (
            "app",
            r#"[("bridge", Path(package: "fixture.test/bridge", major: 1,
                path: "../bridge", authority: [])), ("std", Toolchain(package: "std", major: 1, authority: []))]"#,
            "pub fn selected(x: u64) -> u64 { bridge.api.pure(x) + 1u64 }",
        ),
        (
            "bridge",
            bridge_edge,
            "pub fn pure(x: u64) -> u64 { leaf.api.pure(x) + 1u64 }",
        ),
        (
            "leaf",
            "[]",
            "pub fn pure(x: u64) -> u64 { x + 1u64 }\npub fn clock_value(c: Clock) -> u64 { host.mono_ns(c) }",
        ),
    ] {
        let member = workspace.join(name);
        std::fs::create_dir(&member).unwrap();
        std::fs::write(member.join("api.hirsel"), source).unwrap();
        std::fs::write(
            member.join("hirsel.hcfg"),
            format!(
                r#"pkg_v1.Package(name: "fixture.test/{name}", version: "1.0.0",
                    min_hirsel: "0.4.4", charge: ChargeV1,
                    sources: [("api.hirsel", "api")], dependencies: {dependencies})"#
            ),
        )
        .unwrap();
    }
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let store = workspace.join("store");
    let app = workspace.join("app");
    let request = || {
        let mut request = CheckRequest::program(&app, &libraries, &store).unwrap();
        request.entry = None;
        request
    };
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut meter = Meter::new(false);
    let package = package("fixture.test/app");
    let roots = [DefPath::from_full("fixture.test/app@1/api/selected").unwrap()];
    let descriptor = driver
        .check_compute(request(), &package, &roots, None, &[], None, &mut meter)
        .unwrap();
    let admitted: Vec<_> = descriptor
        .bodies
        .iter()
        .map(|(body, _)| body.definition.to_string())
        .collect();
    assert!(
        admitted
            .iter()
            .any(|name| name == "fixture.test/leaf@1/api/pure"),
        "{admitted:?}"
    );
    assert!(
        admitted
            .iter()
            .all(|name| name != "fixture.test/leaf@1/api/clock_value"),
        "{admitted:?}"
    );

    let bridge = workspace.join("bridge/hirsel.hcfg");
    let denied = std::fs::read_to_string(&bridge)
        .unwrap()
        .replace("authority: [Clock]", "authority: []");
    std::fs::write(bridge, denied).unwrap();
    let err = driver
        .check_compute(request(), &package, &roots, None, &[], None, &mut meter)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("dependencies.leaf") && err.contains("Clock"),
        "{err}"
    );
}

/// Bug class: the compute ABI describes a codec-derivable type differently from
/// `std.codec.of()`, so a host decodes a value with the wrong schema. Oracle: the schema
/// bytes `std.codec.of()` writes on the evaluator. A vector shape also has the schema and
/// fingerprint of `Inline[T, n]` on both sides (SEM-11): a vector codec family of its own
/// would stop reading rows written as the array.
#[test]
fn codec_derivable_types_compute_abi_parity() {
    use hirsel_core_layout::Vector;
    use hirsel_sdk::Schema;
    use std::fmt::Write as _;

    let mut types: Vec<(String, String)> = vec![
        ("unit".into(), "()".into()),
        ("bool".into(), "bool".into()),
        ("char".into(), "char".into()),
        ("u8".into(), "u8".into()),
        ("u16".into(), "u16".into()),
        ("u32".into(), "u32".into()),
        ("u64".into(), "u64".into()),
        ("i8".into(), "i8".into()),
        ("i16".into(), "i16".into()),
        ("i32".into(), "i32".into()),
        ("i64".into(), "i64".into()),
        ("f32".into(), "f32".into()),
        ("f64".into(), "f64".into()),
        ("string".into(), "String".into()),
        ("bytes".into(), "Bytes".into()),
        ("list".into(), "List[u32]".into()),
        ("option".into(), "Option[u32]".into()),
        ("map".into(), "Map[String, u32]".into()),
        ("result".into(), "Result[u32, String]".into()),
        ("result_never".into(), "Result[u8, Never]".into()),
        ("tuple".into(), "(u8, String)".into()),
        ("inline_empty".into(), "Inline[u8, 0]".into()),
        (
            "inline_nested_simd".into(),
            "Inline[Simd[f32, 4], 2]".into(),
        ),
        ("rec".into(), "Rec".into()),
        ("sum".into(), "Sum".into()),
        ("via".into(), "Via".into()),
        ("simd_rec".into(), "SimdRec".into()),
    ];
    let mut simd_pairs: Vec<(String, String)> = Vec::new();
    for v in Vector::ALL {
        let lane = v.lane().name();
        let n = v.lanes();
        let simd_name = format!("simd_{lane}x{n}");
        let arr_name = format!("inline_{lane}x{n}");
        types.push((simd_name.clone(), format!("Simd[{lane}, {n}]")));
        types.push((arr_name.clone(), format!("Inline[{lane}, {n}]")));
        simd_pairs.push((simd_name, arr_name));
    }

    let mut source = String::from(
        r#"pub type Rec: codec { a: u32, b: String }
pub type Sum: codec = One | Two(u64, bool)
pub opaque type Via: codec via u64(to: via_to, from: via_from) { n: u64 }
fn via_to(x: Via) -> View[u64] in x { view x.n }
fn via_from(take n: u64) -> Result[Via, ()] { Ok(Via(n: n)) }
pub type SimdRec: codec { tag: u8, lanes: Simd[f32, 4] }
fn append_entry[T](mut out: Bytes, c: std.codec.Codec[T]) {
    let mut schema: Bytes = list.new()
    result.unwrap(std.codec.schema(c, mut schema))
    std.codec.put_u32(mut out, int.narrow(list.len(schema)))
    list.append(mut out, schema)
    let fp = option.unwrap(std.codec.fingerprint(c))
    for i in 0u64 .. 32u64 {
        list.push(mut out, fp[i])
    }
}
"#,
    );
    for (name, ty) in &types {
        writeln!(
            source,
            "pub fn id_{name}(take x: {ty}) -> {ty} {{ take x }}"
        )
        .unwrap();
    }
    source.push_str(
        "pub fn std_schemas(out: Stdout) -> Result[(), Exit] waits {\n    let mut buf: Bytes = list.new()\n",
    );
    for (name, ty) in &types {
        writeln!(
            source,
            "    let c_{name}: std.codec.Codec[{ty}] = std.codec.of()\n    append_entry(mut buf, c_{name})"
        )
        .unwrap();
    }
    source.push_str("    result.unwrap(stdout.write_bytes(out, buf))\n    Ok(())\n}\n");

    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut meter = Meter::new(false);
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let library = CheckRequest::libraries(&libraries, &dir.path().join("image")).unwrap();
    let (checked, image) = driver.produce_image(library, &mut meter).unwrap();
    let image = image.unwrap_or_else(|| panic!("{:?}", checked.diagnostics));
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(app.join("main.hirsel"), &source).unwrap();
    let mut request = CheckRequest::program(&app, &libraries, &dir.path().join("check")).unwrap();
    let root_package = package("local/app");
    request
        .inputs
        .packages
        .retain(|p| p.package == root_package);
    request.entry = None;
    request.library = LibraryInput::Image(image);

    let roots: Vec<_> = types
        .iter()
        .map(|(name, _)| DefPath::from_full(&format!("local/app@1/main/id_{name}")).unwrap())
        .collect();
    let descriptor = driver
        .check_compute(
            request.clone(),
            &root_package,
            &roots,
            None,
            &[],
            None,
            &mut meter,
        )
        .unwrap();
    let by_name: BTreeMap<_, _> = descriptor
        .exports
        .iter()
        .map(|e| (e.definition.0.name.clone(), e))
        .collect();

    // Evaluate `std_schemas` on the evaluator to obtain the oracle schema bytes and
    // storage fingerprints from `std.codec.of()`.
    let mut eval_req = request.clone();
    let entry = DefPath::from_full("local/app@1/main/std_schemas").unwrap();
    eval_req.entry = Some(entry.clone());
    let checked = driver.check(eval_req, &mut meter).unwrap();
    assert!(
        checked.accepted(),
        "std_schemas check failed: {:?} {:?} {:?}",
        checked.diagnostics,
        checked.resources,
        checked.incomplete
    );
    let root = Identity::plain(entry);
    let units = checked.units([root.clone()], 100_000).unwrap();
    let mut revisions: hirsel_core_eval::Revisions = units
        .revisions()
        .unwrap()
        .into_iter()
        .map(|(id, rev)| (id.digest(), rev))
        .collect();
    if let Some(rev) = units.revision(&root) {
        revisions.insert(root.digest(), rev);
    }
    let modules = units.modules().unwrap();
    let (module, function) = hirsel_core_materialize::join(&modules, &root).unwrap();
    hirsel_core_ir::wf::module(&module).unwrap();
    let sig = &module.signatures[module.functions[function.index()].signature.index()];
    let layouts = hirsel_core_layout::compute(&module.types).unwrap();
    let dest_size = sig
        .dest
        .map(|d| match &layouts[d.index()].layout {
            hirsel_core_layout::Layout::Fixed(l) => l.size as usize,
            _ => panic!("expected fixed dest layout"),
        })
        .unwrap_or(0);
    let mut destination = vec![0u8; dest_size];
    let report = hirsel_core_eval::run_entry(
        &module,
        function,
        &[0],
        u64::MAX,
        hirsel_core_eval::Nans::Canonical,
        (dest_size > 0).then_some(destination.as_mut_slice()),
        1_000_000_000,
        &revisions,
        false,
        &[],
        None,
        None,
    )
    .0;
    assert!(
        matches!(report.outcome, hirsel_core_eval::Outcome::Returned(_)),
        "std_schemas evaluation failed: {:?}",
        report.outcome
    );
    let raw = &report.stdout;

    let mut at = 0usize;
    let mut std_results: BTreeMap<String, (Vec<u8>, [u8; 32])> = BTreeMap::new();
    for (name, _) in &types {
        let len = u32::from_le_bytes(raw[at..at + 4].try_into().unwrap()) as usize;
        at += 4;
        let schema_bytes = raw[at..at + len].to_vec();
        at += len;
        let fp: [u8; 32] = raw[at..at + 32].try_into().unwrap();
        at += 32;

        let export = by_name[&format!("id_{name}")];
        let oracle = Schema::read(&schema_bytes)
            .unwrap_or_else(|e| panic!("{name}: Schema::read failed: {e}"));
        assert_eq!(
            export.parameters[0], oracle,
            "{name}: compute ABI schema differs from std.codec.of()"
        );
        std_results.insert(name.clone(), (schema_bytes, fp));
    }
    assert_eq!(at, raw.len());

    for (simd_name, arr_name) in &simd_pairs {
        assert_eq!(
            by_name[&format!("id_{simd_name}")].parameters[0],
            by_name[&format!("id_{arr_name}")].parameters[0],
            "{simd_name} vs {arr_name}: compute ABI schema mismatch"
        );
        assert_eq!(
            std_results[simd_name].0, std_results[arr_name].0,
            "{simd_name} vs {arr_name}: std.codec.schema mismatch"
        );
        assert_eq!(
            std_results[simd_name].1, std_results[arr_name].1,
            "{simd_name} vs {arr_name}: std.codec.fingerprint mismatch"
        );
    }
}

/// A host operation compute has no capability for refuses the module whole,
/// naming the instance that reached it, before any kit input past the runtime
/// surface is read.
#[test]
fn net_permits_connect_refuses_standalone_compute() {
    let module = hirsel_core_ir::text::parse(
        "core v1
sig g0 = (u64, u8, u64, u64, u16) -> (u64, u8, u32, u64)
inst n0 = tests@1/net/permits [] []
fn f0 = n0 g0 {
b0(v0: u64, v1: u8, v2: u64, v3: u64, v4: u16):
 v5: u64, v6: u8, v7: u32, v8: u64 = call rt.net_permits_connect g0 (v0,v1,v2,v3,v4) fail b1
 return v5,v6,v7,v8
b1:
 propagate
}",
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("compute-rt.json"),
        hirsel_core_layout::compute_rt::json(),
    )
    .unwrap();
    let kit = ComputeKit::open(dir.path()).unwrap();
    let profile = ComputeProfile {
        memory_pages: 4,
        stack_bytes: 4096,
        cleanup_bytes: 4096,
    };
    let export = module.identity(module.functions[0].instance);
    let message = hirsel_core_driver::compute::link_module(
        &module,
        &[export],
        &kit,
        profile,
        &hirsel_core_driver::compute::ModuleBuild::new(hirsel_compiler_id::IDENTITY.0),
    )
    .err()
    .expect("compute linked a connect permit check")
    .to_string();
    assert!(
        message.starts_with("tests@1/net/permits"),
        "refusal does not name the connect instance: {message}"
    );
    assert!(
        message.ends_with("unavailable compute host operation NetPermitsConnect"),
        "refusal does not report the unavailable host operation: {message}"
    );
}
