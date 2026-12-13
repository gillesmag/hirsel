use super::*;

fn canonical(source: &str) -> (NameIndex, Vec<ModuleInput>) {
    inputs_with_core(
        source,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core"),
    )
}

#[test]
fn repeat_array_with_live_frame_list() {
    let (index, modules) = canonical(
        "fn fill(x: u8) -> u8 {
            let mut xs: List[u8] = list.new()
            list.push(mut xs, x)
            let a: Inline[u8, 32] = [x; 32]
            a[list.len(xs)]
        }",
    );
    let p = Program::declare(&index, &modules);
    let f = p
        .fns
        .iter()
        .position(|f| f.path.package_is("app", "1"))
        .unwrap();
    let mut e = Emitter::new();
    let check = p.check_lower(f, &mut e);
    assert!(
        check.refusals.is_empty() && check.gaps.is_empty(),
        "{check:?}"
    );
    let body = e.module.functions[check.function.unwrap().index()]
        .body
        .as_ref()
        .unwrap();
    assert!(!body.frame_obligations().is_empty());
    wf::module(&e.module).unwrap();
}

#[test]
fn component_byte_carriers_are_private() {
    let (index, modules) = canonical(
        r#"
fn open(d:Dir) waits { let _ = host.open_bytes(d, b"x", Read) }
fn stat(d:Dir) waits { let _ = host.stat_bytes(d, b"x") }
fn narrow(d:Dir) waits { let _ = host.open_dir_bytes(d, b"x") }
fn remove(d:Dir) waits { let _ = host.remove_bytes(d, b"x") }
fn rename(d:Dir) waits { let _ = host.rename_bytes(d, b"x", b"y") }
fn rename_dir(d:Dir) waits { let _ = host.rename_dir_bytes(d, b"x", b"y") }
fn forge() -> host.Component { host.Component(raw: b"x/y") }
"#,
    );
    let app = modules.last().unwrap();
    for (i, item) in app.syntax.items().enumerate() {
        let resolved = hirsel_core_resolve::resolve(&index, app.id, app.source, i as u32, item);
        assert_eq!(
            resolved.diagnostics.len(),
            1,
            "item {i}: {:?}",
            resolved.diagnostics
        );
        assert_eq!(resolved.diagnostics[0].rule, "PROG-2", "item {i}");
    }
}

#[test]
fn core_operation_declarations_do_not_drift() {
    let (index, modules) = canonical("");
    let p = Program::declare(&index, &modules);
    crate::body::core_ops::assert_declarations(&p);
    for name in [
        "argon2.id",
        "argon2.pooled_id",
        "ed25519.verify",
        "p256.verify",
        "p256.verify_der",
        "p384.verify",
        "p384.verify_der",
        "rsa.verify_pkcs1_sha256",
        "rsa.verify_pss_sha256",
    ] {
        let path = DefPath::core(name);
        let function = p.fns.iter().find(|f| f.path == path).unwrap();
        assert_eq!(
            hirsel_core_ir::is_versioned_builtin(&path),
            function.body.is_none(),
            "{name}"
        );
    }
}

#[test]
fn closed_list_covers_provide() {
    let (index, modules) = canonical("");
    let p = Program::declare(&index, &modules);
    for entry in hirsel_core_ir::CLOSED {
        assert!(
            p.fns.iter().any(|f| f.path.is_core(entry)),
            "{entry} is not a core function"
        );
    }
    for f in p.fns.iter().filter(|f| f.path.package_is("core", "1")) {
        if f.path.0.modules.first().map(String::as_str) == Some("provide") {
            assert!(
                crate::body::closed(&f.path).is_some(),
                "{} is not on the closed list",
                f.path
            );
        }
    }
}

#[test]
fn cap6_ambient_kernels_take_authority() {
    let (index, modules) = canonical("");
    let p = Program::declare(&index, &modules);
    crate::body::core_ops::assert_no_ambient_input(&p);
}

#[test]
fn wire_net_operations_lower() {
    let (index, modules) = canonical(
        r#"
fn one_rule(take r: Rule) -> List[Rule] {
    let mut rules: List[Rule] = list.new()
    list.push(mut rules, take r)
    take rules
}
fn denied(n: Net) -> u64 waits {
    match host.connect(n, Addr(ip: V4(8, 8, 8, 8), port: 80), Never) { Error(Denied) => 1, _ => 0 }
}
fn admitted(n: Net) -> u64 waits {
    match host.connect(n, Addr(ip: V4(127, 0, 0, 1), port: 80), Never) { Error(Refused) => 1, _ => 0 }
}
fn listening(n: Net) -> u64 waits {
    match host.listen(n, Addr(ip: V4(127, 0, 0, 1), port: 80), 16) { Ok((l, addr)) => if addr.port == 80 { 1 } else { 0 }, _ => 0 }
}
fn narrow(n: Net) -> u64 waits {
    match net.narrow(n, one_rule(Rule(dir: Connect, prefix: V4(127, 0, 0, 1), bits: 32, ports: (80u16, 80u16), reach: Any))) {
        Ok(child) => match host.connect(child, Addr(ip: V4(127, 0, 0, 1), port: 81), Never) { Error(Denied) => 1, _ => 0 },
        _ => 0
    }
}
fn halves(take s: Socket) { let (r, w) = net.split(take s) }
fn read(mut r: ReadHalf, mut b: Bytes, c: Clock) waits { let _ = host.recv_bounded(mut r, mut b, 1, At(c, 1)) }
fn write(mut w: WriteHalf, b: Bytes) waits { let _ = host.send_pair(mut w, b, string.as_bytes(""), Never) }
fn accepting(mut l: Listener) waits { let _ = host.accept(mut l, Never) }
fn linked(a: Args) waits {
    match places.accept(a) {
        Ok(inbound) => match places.recv(inbound.wire) {
            Ok(frame) => { let _ = places.send(inbound.wire, frame) },
            _ => {},
        },
        _ => {},
    }
}
fn halved(take w: places.PlaceWire) waits {
    let (r, s) = places.split(take w)
    match places.recv_in(r) {
        Ok(frame) => { let _ = places.send_out(s, frame) },
        _ => {},
    }
}
"#,
    );
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    for (f, function) in p
        .fns
        .iter()
        .enumerate()
        .filter(|(_, f)| f.path.package_is("app", "1"))
    {
        let mut emitter = Emitter::new();
        let checked = p.check_lower(f, &mut emitter);
        assert!(
            checked.refusals.is_empty() && checked.gaps.is_empty(),
            "{}: {checked:?}",
            function.path
        );
        wf::module(&emitter.module).unwrap_or_else(|e| {
            panic!(
                "{}: {e}\n{}",
                function.path,
                hirsel_core_ir::text::print(&emitter.module)
            )
        });
    }
}

#[test]
fn unwrap_of_a_view_payload_lends_it() {
    let (index, modules) = canonical(
        r#"
fn some(upper: Option[View[Bytes]]) -> u64 { list.len(option.unwrap(upper)) }
fn ok(upper: Result[View[Bytes], u64]) -> u64 { list.len(result.unwrap(upper)) }
"#,
    );
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    for (f, function) in p
        .fns
        .iter()
        .enumerate()
        .filter(|(_, f)| f.path.package_is("app", "1"))
    {
        let mut emitter = Emitter::new();
        let checked = p.check_lower(f, &mut emitter);
        assert!(
            checked.refusals.is_empty() && checked.gaps.is_empty(),
            "{}: {checked:?}",
            function.path
        );
        wf::module(&emitter.module).unwrap_or_else(|e| {
            panic!(
                "{}: {e}\n{}",
                function.path,
                hirsel_core_ir::text::print(&emitter.module)
            )
        });
    }
}

#[test]
fn wire_socket_resources_are_move_only_send_and_size_eight() {
    for name in [
        "Socket",
        "ReadHalf",
        "WriteHalf",
        "Listener",
        "UnixListener",
        "UnixDatagram",
        "Proc",
    ] {
        let source = format!("fn f(take x: {name}) {{ let y = x }}");
        let (index, modules) = canonical(&source);
        let p = Program::declare(&index, &modules);
        let f = p
            .fns
            .iter()
            .position(|f| f.path.package_is("app", "1"))
            .unwrap();
        let mut emitter = Emitter::new();
        let c = p.check_lower(f, &mut emitter);
        assert!(c.refusals.is_empty() && c.gaps.is_empty(), "{c:?}");
        let recipes = hirsel_core_layout::compute(&emitter.module.types).unwrap();
        let shape = emitter
            .module
            .types
            .iter()
            .position(|t| t.name.ends_with(&format!("/{name}")))
            .unwrap();
        assert_eq!(recipes[shape].logical_size, Some(8));
        assert!(!recipes[shape].plain);
        let source = format!("fn f(x: Rc[{name}]) {{}}");
        let (index, modules) = canonical(&source);
        let p = Program::declare(&index, &modules);
        assert!(!p.refusals.is_empty(), "{name} must not be shareable");
    }
}

#[test]
fn cores_bounds_ownership_and_entry_grants() {
    let (index, modules) = canonical(
        r#"
pub fn main(tasks: Tasks, c: Cores) -> Result[(), String] {
    let _ = cores.available(c)
    Ok(())
}
@test fn t(tasks: Tasks, c: Cores) {
    let _ = cores.available(c)
}
"#,
    );
    let mut p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    for (f, func) in p
        .fns
        .iter()
        .enumerate()
        .filter(|(_, f)| f.path.package_is("app", "1"))
        .map(|(f, func)| (f, func.path.clone()))
        .collect::<Vec<_>>()
    {
        if func.0.name == "main" {
            p.entry = Some(func.clone());
        } else {
            p.entry = None;
        }
        let mut emitter = Emitter::new();
        let checked = p.check_lower(f, &mut emitter);
        assert!(
            checked.refusals.is_empty() && checked.gaps.is_empty(),
            "{func}: {checked:?}"
        );
        wf::module(&emitter.module).unwrap();
    }

    for (source, rule) in [
        (
            "pub fn main(take c: Cores) -> Result[(), String] { Ok(()) }",
            "PROG-3",
        ),
        (
            "pub fn main(mut c: Cores) -> Result[(), String] { Ok(()) }",
            "PROG-3",
        ),
        ("@test fn t(take c: Cores) {}", "PROG-4"),
        ("@test fn t(mut c: Cores) {}", "PROG-4"),
    ] {
        let (index, modules) = canonical(source);
        let mut p = Program::declare(&index, &modules);
        let f = p
            .fns
            .iter()
            .position(|f| f.path.package_is("app", "1"))
            .unwrap();
        if rule == "PROG-3" {
            p.entry = Some(p.fns[f].path.clone());
        }
        let mut emitter = Emitter::new();
        let checked = p.check_lower(f, &mut emitter);
        let all_rules: Vec<&str> = p
            .refusals
            .iter()
            .chain(checked.refusals.iter())
            .map(|r| r.rule.as_str())
            .collect();
        assert!(
            all_rules.contains(&rule),
            "{source}: expected {rule}, got {all_rules:?}"
        );
    }

    let (index, modules) = canonical(
        r#"
fn child(take c: Cores) -> u32 { cores.available(c) }
fn move_within_unit(tasks: Tasks, c: Cores) -> u32 waits {
    match cores.split(c, 1u32) {
        Ok(sub) => {
            let h = task.spawn(tasks, bytes 4096, take sub, child)
            match task.join(take h) {
                Ok(n) => n,
                Error(_) => 0u32,
            }
        }
        Error(_) => 0u32,
    }
}
"#,
    );
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    let mut emitter = Emitter::new();
    for (f, func) in p
        .fns
        .iter()
        .enumerate()
        .filter(|(_, f)| f.path.package_is("app", "1"))
    {
        let checked = p.check_lower(f, &mut emitter);
        assert!(
            checked.refusals.is_empty() && checked.gaps.is_empty(),
            "{}: {checked:?}",
            func.path
        );
    }
    emitter.seal();
    wf::module(&emitter.module).unwrap();
    let recipes = hirsel_core_layout::compute(&emitter.module.types).unwrap();
    let cores_idx = emitter
        .module
        .types
        .iter()
        .position(|t| t.name.ends_with("/Cores"))
        .unwrap();
    assert_eq!(recipes[cores_idx].logical_size, Some(8));
    assert!(!recipes[cores_idx].plain);

    for (source, expected_rule) in [
        (
            r#"
fn helper(take c: Cores) -> u32 { cores.available(c) }
fn bad(tasks: Tasks, take c: Cores) {
    let _ = task.spawn_unit(tasks, bytes 4096, take c, helper)
}
"#,
            "CONC-15",
        ),
        (
            r#"
fn helper(take c: Cores) -> u32 { cores.available(c) }
fn bad(tasks: Tasks, root: Cores, take sub: Cores) {
    let _ = task.spawn_unit_on(tasks, root, bytes 4096, take sub, helper)
}
"#,
            "CONC-15",
        ),
        (
            r#"
fn bad() {
    let _ : Result[(Client[Cores], Inbox[Cores]), Capacity] = conn.new(1, bytes 64)
}
"#,
            "LANG-12",
        ),
        (
            "fn bad(take c: Cores) { let _ = shared.new(take c) }",
            "LANG-12",
        ),
        (
            "fn bad(take c: Cores) { let _ = arc.new(take c) }",
            "LANG-12",
        ),
        (
            "fn bad(take c: Cores) { let _ = rc.new(take c) }",
            "LANG-12",
        ),
        ("fn bad(c: Cores) { let _ = core.clone(c) }", "LANG-12"),
        (
            "fn sink(take c: Cores) {}\nfn bad(take c: Cores) { sink(take c); sink(take c) }",
            "OWN-4",
        ),
    ] {
        let (index, modules) = canonical(source);
        let p = Program::declare(&index, &modules);
        let mut rules: Vec<String> = p.refusals.iter().map(|r| r.rule.clone()).collect();
        for f in (0..p.fns.len()).filter(|&f| p.fns[f].path.package_is("app", "1")) {
            let mut emitter = Emitter::new();
            let checked = p.check_lower(f, &mut emitter);
            rules.extend(checked.refusals.iter().map(|r| r.rule.clone()));
        }
        assert!(
            !rules.is_empty(),
            "{source}: expected refusal ({expected_rule}), got none"
        );
        if expected_rule == "CONC-15" || expected_rule == "CONC-2" {
            assert!(
                rules.iter().any(|r| r == expected_rule),
                "{source}: expected {expected_rule}, got {rules:?}"
            );
        }
    }
}

#[test]
fn cores_split_and_spawn_unit_on_eval_semantics() {
    let (index, modules) = canonical(
        r#"
fn add_one(take x: u64) -> u64 { x + 1 }
fn bytes_len(take xs: List[u8]) -> u64 { list.len(xs) }

fn check_zero(c: Cores) -> u64 {
    let a: u64 = int.widen(cores.available(c))
    match cores.split(c, 1u32) {
        Ok(_) => 999,
        Error(cap) => a * 100 + cap.requested * 10 + cap.available,
    }
}

fn check_split_and_drop(c: Cores) -> u64 {
    let a0 = cores.available(c)
    let mut score: u64 = 0
    // Splitting 0 succeeds and charges CORES_HANDLE uniformly; dropping refunds it.
    match cores.split(c, 0u32) {
        Ok(z) => {
            if cores.available(z) == 0u32 && cores.available(c) == a0 {
                score = score + 1
            }
        }
        Error(_) => {}
    }
    // Tight 63-byte limit refuses cores.split(c, 0) with Capacity(64, 63).
    let _ = bound bytes 63 {
        match cores.split(c, 0u32) {
            Ok(_) => {}
            Error(cap) => {
                if cap.requested == 64 && cap.available == 63 {
                    score = score + 10
                }
            }
        }
    }
    // Nested splits: drop inner then outer, verify remainder flows back to root.
    match cores.split(c, 3u32) {
        Ok(mid) => {
            if cores.available(c) == 1u32 && cores.available(mid) == 3u32 {
                score = score + 100
            }
            match cores.split(mid, 2u32) {
                Ok(leaf) => {
                    if cores.available(mid) == 1u32 && cores.available(leaf) == 2u32 {
                        score = score + 1000
                    }
                }
                Error(_) => {}
            }
            if cores.available(mid) == 3u32 {
                score = score + 10000
            }
        }
        Error(_) => {}
    }
    if cores.available(c) == 4u32 {
        score = score + 100000
    }
    score
}

fn check_spawn_unit_on(tasks: Tasks, c: Cores) -> u64 waits {
    let mut ok: u64 = 0
    // 1. Core admission checked before bytes: 0-core split refuses with Capacity(1, 0)
    // even when bytes n would fail.
    match cores.split(c, 0u32) {
        Ok(empty) => {
            match task.spawn_unit_on(tasks, empty, bytes 100000000, 7u64, add_one) {
                Ok(_) => {}
                Error((cap, back)) => {
                    if cap.requested == 1 && cap.available == 0 && back == 7 {
                        ok = ok + 1
                    }
                }
            }
        }
        Error(_) => {}
    }
    // 2. Task-byte refusal leaves cores.available untouched.
    match task.spawn_unit_on(tasks, c, bytes 100000000, 9u64, add_one) {
        Ok(_) => {}
        Error((_, back)) => {
            if back == 9 && cores.available(c) == 2u32 {
                ok = ok + 10
            }
        }
    }
    // 3. Content-byte refusal leaves cores.available untouched.
    let mut big: List[u8] = list.with_capacity(64)
    let mut i: u64 = 0
    while i < 64 {
        list.push(mut big, 1u8)
        i = i + 1
    }
    match task.spawn_unit_on(tasks, c, bytes 8, take big, bytes_len) {
        Ok(_) => {}
        Error((cap, back)) => {
            if cap.requested == 64 && cap.available == 8 && list.len(back) == 64 && cores.available(c) == 2u32 {
                ok = ok + 100
            }
        }
    }
    // 4. Spawn 2 helpers (exhausting budget), verify 3rd refuses, join 1st, abandon 2nd.
    match task.spawn_unit_on(tasks, c, bytes 4096, 41u64, add_one) {
        Ok(h1) => {
            match task.spawn_unit_on(tasks, c, bytes 4096, 99u64, add_one) {
                Ok(h2) => {
                    if cores.available(c) == 0u32 {
                        ok = ok + 1000
                    }
                    match task.spawn_unit_on(tasks, c, bytes 4096, 1u64, add_one) {
                        Ok(_) => {}
                        Error((cap, _)) => {
                            if cap.requested == 1 && cap.available == 0 {
                                ok = ok + 10000
                            }
                        }
                    }
                    match task.join(take h1) {
                        Ok(v) => {
                            if v == 42 && cores.available(c) == 1u32 {
                                ok = ok + 100000
                            }
                        }
                        Error(_) => {}
                    }
                    // Dropping h2 abandons it and returns the 2nd core.
                    let _ = h2
                }
                Error(_) => {}
            }
        }
        Error(_) => {}
    }
    if cores.available(c) == 2u32 {
        ok = ok + 1000000
    }
    // 5. Dropped split with active loan: core returns to live ancestor on join.
    let mut pending: Option[Task[u64]] = None
    match cores.split(c, 1u32) {
        Ok(sub) => {
            match task.spawn_unit_on(tasks, sub, bytes 4096, 5u64, add_one) {
                Ok(h) => {
                    pending = Some(h)
                }
                Error(_) => {}
            }
            // `sub` drops here with available == 0 while `h` is still live.
        }
        Error(_) => {}
    }
    if cores.available(c) == 1u32 {
        ok = ok + 10000000
    }
    match take pending {
        Some(h) => {
            match task.join(take h) {
                Ok(v) => {
                    if v == 6 && cores.available(c) == 2u32 {
                        ok = ok + 100000000
                    }
                }
                Error(_) => {}
            }
        }
        None => {}
    }
    ok
}
"#,
    );
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    let mut emitter = Emitter::new();
    let mut fids = std::collections::HashMap::new();
    for (f, func) in p
        .fns
        .iter()
        .enumerate()
        .filter(|(_, f)| f.path.package_is("app", "1"))
    {
        let checked = p.check_lower(f, &mut emitter);
        assert!(
            checked.refusals.is_empty() && checked.gaps.is_empty(),
            "{}: {checked:?}",
            func.path
        );
        fids.insert(func.path.0.name.clone(), checked.function.unwrap());
    }
    emitter.seal();
    wf::module(&emitter.module).unwrap();

    let r_zero = hirsel_core_eval::run_cores(&emitter.module, fids["check_zero"], &[0], 65_536, 0);
    assert_eq!(
        r_zero.outcome,
        hirsel_core_eval::Outcome::Returned(vec![10])
    );
    assert_eq!(r_zero.used, 0);

    let r_split = hirsel_core_eval::run_cores(
        &emitter.module,
        fids["check_split_and_drop"],
        &[0],
        65_536,
        4,
    );
    assert_eq!(
        r_split.outcome,
        hirsel_core_eval::Outcome::Returned(vec![111_111])
    );
    assert_eq!(r_split.used, 0);

    let r_spawn = hirsel_core_eval::run_cores(
        &emitter.module,
        fids["check_spawn_unit_on"],
        &[0, 0],
        1_048_576,
        2,
    );
    assert_eq!(
        r_spawn.outcome,
        hirsel_core_eval::Outcome::Returned(vec![111_111_111])
    );
    assert_eq!(r_spawn.used, 0);
}

#[test]
fn handover_public_operations_lower() {
    let (index, modules) =
        canonical("fn cold(h: Handover, n: Net) waits { let _ = handover.claim(h,n,None,Never) }");
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    let mut bodies = 0;
    for (f, function) in p
        .fns
        .iter()
        .enumerate()
        .filter(|(_, f)| f.path.package_is("app", "1") || f.path.0.modules == ["handover"])
    {
        let mut emitter = Emitter::new();
        let checked = p.check_lower(f, &mut emitter);
        assert!(
            checked.refusals.is_empty() && checked.gaps.is_empty(),
            "{}: {checked:?}",
            function.path
        );
        wf::module(&emitter.module).unwrap_or_else(|e| panic!("{}: {e}", function.path));
        bodies += 1;
    }
    assert!(bodies >= 8);
}
