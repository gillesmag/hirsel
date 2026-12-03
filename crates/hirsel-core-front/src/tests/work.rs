use super::*;

pub(super) fn check_doubling() {
    for shape in ["scoped-callback", "scoped-writer"] {
        let (four, ..) = work(shape, 4);
        let (eight, ..) = work(shape, 8);
        eprintln!("{shape}: work {four} to {eight}");
        assert!(
            eight <= four * 3,
            "{shape}: work grew from {four} to {eight}"
        );
    }
    for shape in [
        "size",
        "nesting",
        "arity",
        "chain",
        "generic",
        "generic-inferred",
        "generic-inferred-sink",
        "generic-inferred-waiting",
    ] {
        // The resolver's nesting bound is above 64.
        let (w1, b1, p1) = work(shape, 32);
        let (w2, b2, p2) = work(shape, 64);
        assert!(w2 * 100 <= w1 * 210, "{shape}: work {w1} then {w2}");
        assert!(b2 * 100 <= b1 * 210, "{shape}: bytes {b1} then {b2}");
        assert!(p1 <= 1 && p2 <= 1, "{shape}: probe clones {p1} then {p2}");
    }
}

/// One program of shape `shape` at size `n`, and the work, emitted bytes, and full probe
/// clones of checking its bodies.
pub(super) fn work(shape: &str, n: usize) -> (u64, u64, usize) {
    let mut s = String::new();
    let line = |s: &mut String, l: String| {
        s.push_str(&l);
        s.push('\n');
    };
    match shape {
        // Statements of one body.
        "size" => {
            line(&mut s, "fn f(x: u64) -> u64 {\n  let mut s: u64 = 0".into());
            for i in 0..n {
                line(
                    &mut s,
                    format!("  if s > x {{ s -= x }} else {{ s += x * {i} }}"),
                );
            }
            line(&mut s, "  s\n}".into());
        }
        // Blocks nested n deep.
        "nesting" => {
            line(&mut s, "fn f(x: u32) -> u32 {\n  let mut s: u32 = 0".into());
            for d in 0..n {
                line(&mut s, format!("  while s < {d} {{ s += 1"));
            }
            for _ in 0..n {
                line(&mut s, "  }".into());
            }
            line(&mut s, "  s\n}".into());
        }
        // One call of n arguments.
        "arity" => {
            let ps: Vec<String> = (0..n).map(|i| format!("p{i}: u64")).collect();
            line(&mut s, format!("fn h({}) -> u64 {{ p0 }}", ps.join(", ")));
            let args: Vec<String> = (0..n).map(|i| format!("{i}")).collect();
            line(
                &mut s,
                format!("fn f() -> u64 {{ h({}) }}", args.join(", ")),
            );
        }
        // A left-nested operator chain whose literals wait for the expected type.
        "chain" => {
            let terms: Vec<String> = (0..n).map(|i| format!("{i}")).collect();
            line(
                &mut s,
                format!("fn f(x: u64) -> u64 {{ x + ({}) }}", terms.join(" + ")),
            );
        }
        "scoped-callback" => {
            line(&mut s, "fn scope[R: plain, A: plain](callback: scoped fn() -> R, marker: A) -> R { callback() }".into());
            line(&mut s, "fn f() -> u64 {".into());
            for i in 0..n {
                line(&mut s, format!("let v{i} = scope(scoped fn() -> u64 {{"));
            }
            line(&mut s, "7u64".into());
            for i in (0..n).rev() {
                line(&mut s, format!("}}, 0u64); v{i}"));
            }
            line(&mut s, "}".into());
        }

        "scoped-writer" => {
            line(&mut s, "type Writer { value: u64 }".into());
            line(&mut s, "type Attrs { count: u64 }".into());
            line(&mut s, "fn tag(mut w: Writer, attrs: scoped fn(mut Attrs), children: scoped fn(mut Writer)) {".into());
            line(
                &mut s,
                "let mut a = Attrs(count: 0); attrs(mut a); children(mut w) }".into(),
            );
            line(
                &mut s,
                "fn f(input: u64) -> u64 { let mut w0 = Writer(value: 0)".into(),
            );
            for i in 0..n {
                line(
                    &mut s,
                    format!(
                        "tag(mut w{i}, scoped fn(mut a) {{ a.count += input }}, scoped fn(mut w{}) {{",
                        i + 1
                    ),
                );
            }
            line(&mut s, format!("w{n}.value = input"));
            for _ in 0..n {
                line(&mut s, "})".into());
            }
            line(&mut s, "w0.value }".into());
        }
        "generic-inferred" => {
            let open = "keep(".repeat(n);
            line(&mut s, "fn keep[T: plain](x: T, y: T) -> T { x }".into());
            line(
                &mut s,
                format!(
                    "fn f(x: u32) -> u32 {{ let value = {open}x{}; value }}",
                    ", x)".repeat(n)
                ),
            );
        }
        "generic-inferred-sink" => {
            line(
                &mut s,
                "fn sink[T: plain, U: plain](x: T, y: T, z: U) -> U { z }".into(),
            );
            line(&mut s, "fn f(x: u32) -> u32 {".into());
            for i in 0..n {
                line(&mut s, format!("  let v{i}: u32 = x"));
            }
            let open = "sink(".repeat(n);
            line(
                &mut s,
                format!("  let value = {open}x{}\n  value\n}}", ", x, x)".repeat(n)),
            );
        }
        "generic-inferred-waiting" => {
            line(
                &mut s,
                "fn keep_open[A: plain, B: plain](x: Option[A], y: B) -> Option[A] { x }".into(),
            );
            line(
                &mut s,
                "fn pick[T: plain](x: Option[T], y: Option[T]) -> Option[T] { x }".into(),
            );
            line(&mut s, "fn f() -> Option[u32] {".into());
            for i in 0..n {
                line(&mut s, format!("  let v{i}: u32 = {i}u32"));
            }
            let open = "keep_open(".repeat(n);
            line(
                &mut s,
                format!(
                    "  let value = pick({open}None{}, Some(1u32))\n  value\n}}",
                    ", 1u32)".repeat(n)
                ),
            );
        }
        // Generic core operations nested n deep.
        _ => {
            let open = "int.wrapping_add(".repeat(n);
            line(
                &mut s,
                format!("fn f(x: u32) -> u32 {{ {open}x{} }}", ", 1)".repeat(n)),
            );
        }
    }
    let (index, modules) = program_inputs(&s);
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{shape}: {:?}", p.refusals);
    let mut c = Counts::default();
    let mut probe_clones = 0;
    for (f, fd) in p.fns.iter().enumerate() {
        if fd.path.0.package == package("app") {
            let mut e = Emitter::new();
            let r = p.check_lower(f, &mut e);
            assert!(r.refusals.is_empty() && r.gaps.is_empty(), "{shape}: {r:?}");
            c += r.counts;
            probe_clones += r.probe_clones;
        }
    }
    (
        c.nodes + c.uses + c.places + c.calls + c.types,
        c.bytes,
        probe_clones,
    )
}

/// Dropping an owning closure (or a container of them) while a local frame list
/// holds an active admission must emit an explicit failure edge so the frame
/// charge is refunded if the erased environment's finalizer unwinds.
#[test]
fn own_fn_drop_under_live_frame_list_emits_refund_edge() {
    let source = r#"
type Hop {
    step: own[send] fn(u64) -> u64,
}
fn run(take hops: List[Hop], n: u64) -> u64 {
    let mut scratch: List[u64] = list.new()
    list.push(mut scratch, n)
    if list.len(hops) > 0u64 {
        let total = (hops[0u64].step)(scratch[0u64])
        return total
    }
    scratch[0u64]
}
"#;
    let (index, modules) = program_inputs(source);
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    let f = p
        .fns
        .iter()
        .position(|fd| fd.path.0.package == package("app") && fd.path.0.name == "run")
        .unwrap();
    let mut emitter = Emitter::new();
    let checked = p.check_lower(f, &mut emitter);
    assert!(
        checked.refusals.is_empty() && checked.gaps.is_empty(),
        "{checked:?}"
    );
    wf::module(&emitter.module).expect("lowered module satisfies frame obligations");
}
