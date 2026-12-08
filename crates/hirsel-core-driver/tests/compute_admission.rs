hirsel_guard::install!();

#[path = "compute_admission/codec_parity.rs"]
mod codec_parity;

use hirsel_core_driver::{
    CheckRequest, Driver, LibraryInput, Meter,
    compute::{ComputeDescriptor, ComputeKit, ComputeProfile, Role},
    package,
};
use hirsel_core_ids::DefPath;
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ir::{Identity, release_recipe::GrantBinding};
use hirsel_core_layout::{BuildTarget, Target};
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
fn copy_tuple(mut dst: (scoped fn(u64) -> u64, scoped fn(u64) -> u64, u64, fn(u64) -> u64)) {
    dst.1 = dst.0
}
pub fn mut_destructured_plain() -> u64 {
    let mut n: u64 = 1
    let mut m: u64 = 10
    let mut p = (
        scoped fn(x: u64) -> u64 { n += x; n },
        scoped fn(x: u64) -> u64 { m += x; m },
        7u64,
        identity,
    )
    copy_tuple(mut p)
    let (_a, b, count, plain) = take p
    count + plain(n) + b(2) + n + m
}
fn reassign_plain_inner(mut dst: (fn() -> u64, u64)) {
    dst.0 = two
}
fn reassign_plain(mut dst: (fn() -> u64, u64)) -> u64 {
    let before = (dst.0)()
    reassign_plain_inner(mut dst)
    before + dst.1
}
pub fn mut_reassigned_plain() -> u64 {
    let mut pair: (fn() -> u64, u64) = (one, 5)
    let before = reassign_plain(mut pair)
    before + (pair.0)()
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
type PlainDoc { n: u64 }
pub fn data_decode_op() -> u64 {
    let w: std.data.Witness[PlainDoc] = std.data.witness("p")
    let lim = std.data.Limits(
        input_bytes: 64, depth: 4, nodes: 16, collection: 16,
        decoded_bytes: 64, comparison_bytes: 64, diagnostics: 1,
        validation_steps: 64, validation_bytes: 64,
    )
    match std.data.decode(w, b"", lim) { Ok(d) => d.n, Error(_) => 0 }
}
pub fn secret_seal_op() -> u64 {
    let k: Bytes = list.new()
    let _ = secret.seal(take k, "mac")
    0
}
pub fn random_tape_op() -> u64 {
    let t: Bytes = list.new()
    let _ = provide.random_tape(take t)
    0
}
pub fn random_op() -> u64 { let _ = provide.random(0); 0 }
pub fn dir_provider_op() -> u64 { let _ = provide.dir(bytes 0); 0 }
pub fn quic_initial_op() -> u64 { let _ = schedule.quic_initial(Client, b"12345678"); 0 }
pub fn channel_new_op() -> u64 {
    let (_tx, _rx): (Sender[u64], Receiver[u64]) = channel.new(1)
    0
}
pub fn latest_new_op() -> u64 { let _ = latest.new(arc.new(1u64)); 0 }
pub fn shared_new_op() -> u64 {
    let b: Bytes = list.new()
    let _ = shared.new(take b)
    0
}
fn reach_sframe_sealer(take s: Option[schedule.Schedule]) -> u64 {
    match take s {
        Some(take s0) => {
            let mut sched = take s0
            let _ = schedule.sframe_sealer(mut sched, 1, 1, 0)
            1
        },
        None => 0,
    }
}
pub fn host_sframe_sealer() -> u64 { reach_sframe_sealer(None) }
fn reach_schedule_opener(s: Option[schedule.Schedule]) -> u64 {
    match s {
        Some(sched) => {
            let _ = schedule.opener(sched, Application)
            1
        },
        None => 0,
    }
}
pub fn host_schedule_opener() -> u64 { reach_schedule_opener(None) }
fn reach_secret_hmac(s: Option[Secret]) -> u64 {
    match s {
        Some(sec) => {
            let _ = secret.derive_hmac_sha256(sec, b"p", b"d", "mac")
            1
        },
        None => 0,
    }
}
pub fn host_secret_hmac() -> u64 { reach_secret_hmac(None) }
fn reach_secret_argon2(s: Option[Secret]) -> u64 {
    let cost = Argon2Cost(memory_kib: 8, passes: 1, lanes: 1)
    match s {
        Some(sec) => {
            let _ = secret.derive_argon2id(sec, b"saltsalt", cost, 32, "mac")
            1
        },
        None => 0,
    }
}
pub fn host_secret_argon2() -> u64 { reach_secret_argon2(None) }
fn reach_import_sframe(take s: Option[Secret]) -> u64 {
    match take s {
        Some(take sec) => {
            let _ = schedule.import_sframe(Aes128GcmSha256_128(), take sec)
            1
        },
        None => 0,
    }
}
pub fn host_import_sframe() -> u64 { reach_import_sframe(None) }
fn reach_try_send(tx: Option[Sender[u64]]) -> u64 {
    match tx {
        Some(s) => {
            let _ = channel.try_send(s, 1u64)
            1
        },
        None => 0,
    }
}
pub fn try_send_op() -> u64 { reach_try_send(None) }
fn buffered(rx: Option[Receiver[u64]]) -> u64 {
    match rx { Some(r) => channel.depth(r), None => 0 }
}
pub fn channel_depth_op() -> u64 { buffered(None) }
pub fn carries_dir(d: Dir) -> u64 { 0 }
pub fn carries_file(take f: HostFile) -> u64 { 0 }
pub fn carries_secret(s: Secret) -> u64 { 0 }
pub fn carries_latest(l: Latest[u64]) -> u64 { 0 }
pub fn carries_sender(s: Sender[u64]) -> u64 { 0 }
pub fn carries_slice(s: std.stream.Slice) -> u64 { 0 }
type HoldHandles {
    s: Option[Secret],
    d: Option[Dir],
    f: Option[HostFile],
    l: Option[Latest[u64]],
    tx: Option[Sender[u64]],
    sl: Option[std.stream.Slice],
}
pub fn hold_handles_none() -> u64 {
    let h = HoldHandles(s: None, d: None, f: None, l: None, tx: None, sl: None)
    match h.sl { Some(_) => 1, None => 0 }
}
@test
pub fn test_entry() -> Result[(), ()] { Ok(()) }
pub fn unsupported_op() -> u64 {
    if target.os == (Freestanding : target.Os) {
        target.unsupported("needs host")
    } else {
        0
    }
}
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
        "hold_handles_none",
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
    let id_adapter = Identity::plain(path("identity$callable[fn(u64) -> u64]")).digest();
    let destructured = check(&request, &["mut_destructured_plain"], None).unwrap();
    let mut_destructured_plain = Identity::plain(path("mut_destructured_plain")).digest();
    assert!(
        destructured.indirect.iter().any(|site| {
            site.caller == mut_destructured_plain
                && site.targets == std::collections::BTreeSet::from([id_adapter])
        }),
        "expected unmodified plain field after mut helper to resolve to identity: {:?}",
        destructured.indirect
    );
    let reassigned = check(&request, &["mut_reassigned_plain"], None).unwrap();
    let mut_reassigned_plain = Identity::plain(path("mut_reassigned_plain")).digest();
    assert!(
        reassigned.indirect.iter().any(|site| {
            site.caller == mut_reassigned_plain
                && site.targets == std::collections::BTreeSet::from([adapter, two])
        }),
        "expected transitively reassigned plain field to resolve to {{one, two}}: {:?}",
        reassigned.indirect
    );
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
        // Non-pure runtime ops, host ops, boundary handles, @test and PROG-6
        // refuse at check time (docs/spec/cli.md "Compute admission", core.md,
        // language.md closed list, programs.md PROG-6).
        ("data_decode_op", "unavailable runtime operation DataDecode"),
        (
            "secret_seal_op",
            "unavailable runtime operation secret.seal",
        ),
        (
            "random_tape_op",
            "unavailable runtime operation provide.random_tape",
        ),
        ("random_op", "unavailable runtime operation provide.random"),
        (
            "dir_provider_op",
            "unavailable runtime operation provide.dir",
        ),
        (
            "quic_initial_op",
            "unavailable runtime operation schedule.quic_initial",
        ),
        (
            "channel_new_op",
            "unavailable runtime operation channel.new",
        ),
        ("latest_new_op", "unavailable runtime operation latest.new"),
        ("shared_new_op", "unavailable runtime operation SharedNew"),
        (
            "host_sframe_sealer",
            "unavailable runtime operation Host(ScheduleSframeSealer)",
        ),
        (
            "host_schedule_opener",
            "unavailable runtime operation Host(ScheduleOpener)",
        ),
        (
            "host_secret_hmac",
            "unavailable runtime operation Host(SecretDeriveHmac)",
        ),
        (
            "host_secret_argon2",
            "unavailable runtime operation Host(SecretDeriveArgon2id)",
        ),
        (
            "host_import_sframe",
            "unavailable runtime operation Host(ScheduleImportSframe)",
        ),
        ("try_send_op", "unavailable runtime operation TrySend"),
        (
            "channel_depth_op",
            "unavailable runtime operation ChannelDepth",
        ),
        ("carries_dir", "boundary carries a capability"),
        ("carries_file", "boundary carries a capability"),
        ("carries_secret", "boundary carries a capability"),
        ("carries_latest", "resource or borrowed boundary type"),
        ("carries_sender", "resource or borrowed boundary type"),
        ("carries_slice", "is not declared codec"),
        (
            "test_entry",
            "compute requires a closed synchronous function",
        ),
        ("unsupported_op", "target.unsupported: needs host"),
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
        &hirsel_core_driver::compute::module_build(hirsel_compiler_id::IDENTITY.0),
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
