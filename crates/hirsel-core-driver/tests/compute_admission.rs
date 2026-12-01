hirsel_guard::install!();

use hirsel_core_driver::{
    CheckRequest, Driver, LibraryInput, Meter,
    compute::{ComputeDescriptor, Role},
    package,
};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::{
    Identity,
    release_recipe::{GrantBinding, GrantKind},
};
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
pub fn net_loopback() -> bool {
    match net.class(V4(127, 0, 0, 1)) {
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
pub type Holder { clock: Clock }
pub fn holder_open() -> Holder { fail("none") }
pub type Caller { f: fn() -> u64 }
pub fn caller_open() -> Caller { Caller(f: one) }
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
    ] {
        let err = check(&request, &[name], None).unwrap_err().to_string();
        assert!(
            err.contains(&path(name).to_string()) && err.contains(reason),
            "{name}: {err}"
        );
    }
    let mut broad = request.clone();
    let dependency_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dependency_dir.path().join("main.hirsel"),
        "pub fn unused() {}",
    )
    .unwrap();
    let mut unused = hirsel_core_resolve::PackageManifest::directory(
        dependency_dir.path(),
        package("unused"),
        false,
    )
    .unwrap();
    unused.namespace = Some(hirsel_core_resolve::PackageNamespace {
        version: None,
        root: None,
        foreign: ContentHash::default(),
        published_bindings: BTreeMap::new(),
        aliases: BTreeMap::new(),
        foreign_inputs: BTreeMap::new(),
        program_exports: BTreeMap::new(),
        stated_loops: false,
        authority: vec![(package("local/app"), "app dependencies.unused".into(), 1)],
    });
    broad.inputs.packages[0]
        .dependencies
        .push(unused.package.clone());
    broad.inputs.packages.push(unused);
    let err = check(&broad, &["identity"], None).unwrap_err().to_string();
    assert!(
        err.contains("dependencies.unused") && err.contains("nonempty"),
        "{err}"
    );
    for containment in [
        hirsel_core_resolve::Containment::Native,
        hirsel_core_resolve::Containment::Wasm,
    ] {
        let mut foreign = request.clone();
        let fixture = libraries.join("programs/wasm_laws");
        for name in ["laws", "native"] {
            foreign.inputs.packages[0]
                .sources
                .push(hirsel_core_resolve::ModuleSource {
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
            err.contains("zzforeign/probe")
                && err.contains("native/count")
                && err.contains(&format!("{containment:?} foreign call")),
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
        (
            "Holder",
            &["holder_open"][..],
            "compute_state: state carries a capability in",
        ),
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
