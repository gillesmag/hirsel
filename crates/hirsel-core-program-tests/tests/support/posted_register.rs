use hirsel_core_program_tests::SourceProgram;

#[test]
fn posted_register_lowers_checked_and_evaluates() {
    let source = r#"
type Wrap: cross {
    p: Publisher[u64],
    r: Reader[u64]
}

fn root_price() -> u64 noalloc {
    option.unwrap(charge.posted())
}

fn read_u64(x: u64) -> u64 noalloc {
    x
}

fn helper(take r: Reader[u64]) -> u64 waits {
    let snap = posted.read(r)
    snap.version * 1000u64 + read_u64(snap.value)
}

fn check_cross_spawn(tasks: Tasks) -> u64 waits {
    let (p, r) = posted.new(shared.new(7u64))
    let _ = posted.publish(p, shared.new(9u64))
    let (tx, rx): (Client[Wrap], Inbox[Wrap]) = result.unwrap(conn.new(1, bytes 0))
    let r2 = posted.reader(r)
    let _ = conn.try_send(tx, Wrap(p: take p, r: take r2))
    let Ok(got) = conn.try_receive(rx) else {
        fail("expected Wrap")
    }
    let _ = posted.publish(got.p, shared.new(11u64))
    let Ok(h) = task.spawn_unit(tasks, bytes 65536, take r, helper) else {
        fail("spawn_unit failed")
    }
    let Ok(res) = task.join(take h) else {
        fail("join failed")
    }
    res
}

fn lifecycle_and_charge() -> bool {
    let need = root_price()
    if need != 64u64 {
        return false
    }
    let first = shared.new(10u64)
    let Ok(Error(causes)) = isolate(
        fn() -> Result[bool, Capacity] {
            let s = shared.share(first)
            bound bytes need - 1 {
                let _ = posted.new(take s)
                true
            }
        },
    ) else {
        fail("expected Posted admission refusal")
    }
    let mut refused = false
    for cause in causes {
        if let Capacity(c) = cause.kind {
            refused = c.requested == need && c.available == need - 1
        }
    }
    if !refused {
        return false
    }
    let (p, r) = result.unwrap(
        bound bytes need {
            posted.new(take first)
        },
    )
    let s1 = posted.read(r)
    if s1.version != 1u64 || read_u64(s1.value) != 10u64 {
        return false
    }
    if let Some(_) = posted.read_if_newer(r, 1u64) {
        return false
    }
    let Some(s1_again) = posted.read_if_newer(r, 0u64) else {
        return false
    }
    if s1_again.version != 1u64 || read_u64(s1_again.value) != 10u64 {
        return false
    }
    let v2 = posted.publish(p, shared.new(42u64))
    if v2 != 2u64 {
        return false
    }
    let r2 = posted.reader(r)
    drop(take p)
    let Some(s2) = posted.read_if_newer(r2, 1u64) else {
        return false
    }
    let s2_other = posted.read(r)
    s2.version == 2u64 && read_u64(s2.value) == 42u64 && s2_other.version == 2u64 && read_u64(s2_other.value) == 42u64
}
"#;
    let (program, names) = SourceProgram::lower(source, None);
    hirsel_core_ir::wf::module(&program).expect("posted program must pass CoreIR wf");
    let report = hirsel_core_eval::run(&program, names["lifecycle_and_charge"], &[], 1_000_000);
    assert_eq!(report.outcome, hirsel_core_eval::Outcome::Returned(vec![1]));
    assert_eq!(report.used, 32);
}

#[test]
fn posted_register_law1_refuses_invalid_uses() {
    let cases = [
        (
            "affine_publisher_double_move",
            r#"
fn consume(take _p: Publisher[u64]) {}
fn bad() {
    let (p, _r) = posted.new(shared.new(1u64))
    consume(take p)
    consume(take p)
}
"#,
        ),
        (
            "publisher_in_shared",
            r#"
fn bad() {
    let (p, _r) = posted.new(shared.new(1u64))
    let _ = shared.new(take p)
}
"#,
        ),
        (
            "reader_in_shared",
            r#"
fn bad() {
    let (_p, r) = posted.new(shared.new(1u64))
    let _ = shared.new(take r)
}
"#,
        ),
        (
            "publisher_in_arc",
            r#"
fn bad() {
    let (p, _r) = posted.new(shared.new(1u64))
    let _ = arc.new(take p)
}
"#,
        ),
        (
            "reader_in_posted",
            r#"
fn bad(_x: posted.Posted[Reader[u64]]) {}
"#,
        ),
        (
            "publisher_in_codec",
            r#"
type BadCodec: codec { p: Publisher[u64] }
"#,
        ),
        (
            "reader_in_codec",
            r#"
type BadCodec: codec { r: Reader[u64] }
"#,
        ),
        (
            "publisher_in_key",
            r#"
type BadKey: key { p: Publisher[u64] }
"#,
        ),
        (
            "posted_not_key",
            r#"
fn need_key[K: key](_k: K) {}
fn bad(x: posted.Posted[u64]) { need_key(x) }
"#,
        ),
        (
            "posted_not_ordered",
            r#"
fn need_ord[O: ordered](_o: O) {}
fn bad(x: posted.Posted[u64]) { need_ord(x) }
"#,
        ),
        (
            "non_shareable_t",
            r#"
fn bad(_p: Publisher[Cell[u64]]) {}
"#,
        ),
        (
            "non_cross_t",
            r#"
fn bad(_r: Reader[Arc[u64]]) {}
"#,
        ),
        (
            "reader_cannot_publish",
            r#"
fn bad() {
    let (_p, r) = posted.new(shared.new(1u64))
    let _ = posted.publish(r, shared.new(2u64))
}
"#,
        ),
    ];
    for (name, source) in cases {
        let checked = hirsel_core_program_tests::Checked::source(source, None);
        assert!(
            checked.product.incomplete.is_empty(),
            "Law 1 case {name} hit compiler incomplete gap: {:?}",
            checked.product.incomplete
        );
        assert!(
            !checked.product.diagnostics.is_empty() || !checked.product.resources.is_empty(),
            "Law 1 case {name} unexpectedly compiled without refusal"
        );
    }
}
