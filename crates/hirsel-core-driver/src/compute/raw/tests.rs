//! Law: a linked compute module whose C stack can outgrow the stack wasm-ld
//! places first is refused. Below address zero the stack pointer wraps to the top
//! of a 65536-page memory, so without the proof an overflow writes over the heap
//! instead of trapping. The modules are hand-encoded because Hirsel source no
//! longer produces such frames; each expected byte count is the hand sum.
use hirsel_core_contained::compile::{C_STACK_BYTES, StackRefusal, check_compute};

const PAGES: u32 = 65536;

/// One `() -> ()` function: its frame, its direct callees, and whether it calls
/// table slot 0 indirectly.
struct Function<'a> {
    frame: Option<i32>,
    calls: &'a [u32],
    indirect: bool,
}

fn leb(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        out.push(byte | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

fn sleb(out: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        let done = (value == 0 && byte & 0x40 == 0) || (value == -1 && byte & 0x40 != 0);
        out.push(byte | if done { 0 } else { 0x80 });
        if done {
            break;
        }
    }
}

fn section(module: &mut Vec<u8>, id: u8, body: &[u8]) {
    module.push(id);
    leb(module, body.len() as u64);
    module.extend_from_slice(body);
}

fn vector(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    leb(&mut out, items.len() as u64);
    items.iter().for_each(|item| out.extend_from_slice(item));
    out
}

/// A raw-call module: function 0 is `raw_call`; `table` fills table slot 0.
fn module(functions: &[Function], table: u32, body: impl Fn(&Function) -> Vec<u8>) -> Vec<u8> {
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    section(&mut m, 1, &vector(&[vec![0x60, 0, 0]]));
    section(&mut m, 3, &vector(&vec![vec![0]; functions.len()]));
    section(&mut m, 4, &vector(&[vec![0x70, 0x01, 1, 1]]));
    let mut memory = vec![0x01];
    leb(&mut memory, u64::from(PAGES));
    leb(&mut memory, u64::from(PAGES));
    section(&mut m, 5, &vector(&[memory]));
    let global = |mutable: u8, value: i64| {
        let mut g = vec![0x7f, mutable, 0x41];
        sleb(&mut g, value);
        g.push(0x0b);
        g
    };
    section(
        &mut m,
        6,
        &vector(&[global(1, i64::from(C_STACK_BYTES)), global(0, 0)]),
    );
    let export = |name: &str, kind: u8| {
        let mut e = vec![name.len() as u8];
        e.extend_from_slice(name.as_bytes());
        e.extend([kind, if kind == 0x03 { 1 } else { 0 }]);
        e
    };
    section(
        &mut m,
        7,
        &vector(&[
            export("memory", 0x02),
            export("raw_call", 0x00),
            export("raw_words", 0x03),
        ]),
    );
    let mut elements = vec![0x00, 0x41, 0x00, 0x0b, 1];
    leb(&mut elements, u64::from(table));
    section(&mut m, 9, &vector(&[elements]));
    let bodies: Vec<_> = functions
        .iter()
        .map(|function| {
            let code = body(function);
            let mut sized = Vec::new();
            leb(&mut sized, code.len() as u64);
            sized.extend(code);
            sized
        })
        .collect();
    section(&mut m, 10, &vector(&bodies));
    m
}

/// The prologue and epilogue LLVM emits around a frame of `frame` bytes.
fn framed(function: &Function) -> Vec<u8> {
    let mut code = vec![1, 1, 0x7f];
    let frame = function.frame.unwrap_or(0);
    let constant = |code: &mut Vec<u8>| {
        code.push(0x41);
        sleb(code, i64::from(frame));
    };
    code.extend([0x23, 0]);
    constant(&mut code);
    code.extend([0x6b, 0x22, 0, 0x24, 0]);
    for &callee in function.calls {
        code.push(0x10);
        leb(&mut code, u64::from(callee));
    }
    if function.indirect {
        code.extend([0x41, 0, 0x11, 0, 0]);
    }
    code.extend([0x20, 0]);
    constant(&mut code);
    code.extend([0x6a, 0x24, 0, 0x0b]);
    code
}

fn deepest(bytes: &[u8]) -> StackRefusal {
    let graph = check_compute(bytes, PAGES).unwrap();
    match graph.deepest(|_| None) {
        Ok((bytes, _)) => panic!("a {bytes}-byte path was admitted"),
        Err(refusal) => refusal,
    }
}

#[test]
fn c_stack_paths_past_the_placed_stack_are_refused() {
    let f = |frame, calls, indirect| Function {
        frame: Some(frame),
        calls,
        indirect,
    };
    // Neither frame alone reaches the stack; the chain does, directly and through
    // the table the dispatcher calls step functions through.
    for (functions, table, expected) in [
        (
            vec![f(40_000, &[1], false), f(40_000, &[], false)],
            1,
            80_000,
        ),
        (vec![f(1_024, &[], true), f(65_000, &[], false)], 1, 66_024),
    ] {
        match deepest(&module(&functions, table, framed)) {
            StackRefusal::Deep { bytes, path } => {
                assert_eq!(bytes, expected);
                let functions: Vec<_> = path.iter().map(|step| step.functions.clone()).collect();
                assert_eq!(functions, [vec![0], vec![1]]);
            }
            refusal => panic!("unexpected {refusal:?}"),
        }
    }
    // Recursion through the table has no bound unless it is declared, and none
    // on the engine stack (S2): no call in it is a tail call.
    let cycle = module(&[f(16, &[], true), f(16, &[0], false)], 1, framed);
    assert!(matches!(deepest(&cycle), StackRefusal::Cycle(members) if members == [0, 1]));
    let engine = check_compute(&cycle, PAGES).unwrap().engine(|_| None);
    assert!(matches!(engine, Err(StackRefusal::Cycle(members)) if members == [0, 1]));
    // S2 charges every activation even with no C stack frame: `framed` has one
    // local and an operand height of two, so 672 + 16 * 3 = 720 bytes each, and
    // 129 fit the 93,184-byte budget where 130 do not.
    let next: Vec<[u32; 1]> = (1..130).map(|i| [i]).collect();
    let chain = |n: usize| {
        let functions: Vec<_> = (0..n)
            .map(|i| f(0, if i + 1 < n { &next[i][..] } else { &[] }, false))
            .collect();
        check_compute(&module(&functions, 0, framed), PAGES)
            .unwrap()
            .engine(|_| None)
            .map(|engine| engine.bytes)
    };
    assert_eq!(chain(129).unwrap(), 129 * 720);
    match chain(130) {
        Err(StackRefusal::Engine { bytes, path }) => {
            assert_eq!(bytes, 130 * 720);
            assert_eq!(path.len(), 130);
        }
        other => panic!("unexpected {:?}", other.map_err(|r| format!("{r:?}"))),
    }
    // A red-zone leaf keeps the pointer in a local and never writes it back; its
    // frame still counts, and any other use of the kept pointer is refused.
    let red_zone = |rest: &'static [u8]| {
        move |_: &Function| {
            let mut code = vec![1, 1, 0x7f, 0x23, 0, 0x21, 0, 0x20, 0];
            code.extend_from_slice(rest);
            code
        }
    };
    let leaf = [f(0, &[], false)];
    let frame = module(
        &leaf,
        0,
        red_zone(&[0x41, 0xf0, 0xa2, 0x04, 0x6b, 0x1a, 0x0b]),
    );
    assert!(matches!(
        deepest(&frame),
        StackRefusal::Deep { bytes: 70_000, .. }
    ));
    let escaped = module(&leaf, 0, red_zone(&[0x1a, 0x0b]));
    assert!(check_compute(&escaped, PAGES).is_err());
    // A frame sized at run time cannot be summed.
    let dynamic = module(&[f(0, &[], false)], 0, |_| {
        vec![1, 1, 0x7f, 0x23, 0, 0x20, 0, 0x6b, 0x24, 0, 0x0b]
    });
    assert!(check_compute(&dynamic, PAGES).is_err());
    // The pointer goes back only to the base the prologue kept plus the frame it
    // took. Each body below is the admitted 16-byte `framed` body with one change,
    // and each would leave the pointer somewhere no frame sum accounts for.
    let prologue = [0x23, 0, 0x41, 16, 0x6b, 0x22, 0, 0x24, 0];
    let restore = |local: u8, bytes: u8| [0x20, local, 0x41, bytes, 0x6a, 0x24, 0];
    let body = |locals: u8, parts: &[&[u8]]| {
        let mut code = vec![1, locals, 0x7f];
        code.extend(parts.concat());
        code.push(0x0b);
        code
    };
    let twin = body(2, &[&prologue, &restore(0, 16)]);
    let check = |code: &Vec<u8>| {
        let code = code.clone();
        check_compute(&module(&leaf, 0, move |_| code.clone()), PAGES).map(|_| ())
    };
    check(&twin).expect("the prologue and its own restore are admitted");
    for (case, code) in [
        ("another local", body(2, &[&prologue, &restore(1, 16)])),
        ("another constant", body(2, &[&prologue, &restore(0, 32)])),
        ("no prologue", body(2, &[&restore(0, 16)])),
        (
            "an overwritten base",
            body(2, &[&prologue, &[0x41, 0, 0x21, 0], &restore(0, 16)]),
        ),
        (
            "a prologue in a loop",
            body(2, &[&[0x03, 0x40], &prologue, &[0x0b], &restore(0, 16)]),
        ),
    ] {
        let refusal = check(&code).expect_err(case);
        assert!(
            refusal.starts_with("compute function 0: "),
            "{case}: {refusal}"
        );
    }
}

/// Law: the compute link exports only the ABI it names. `--export-dynamic` or
/// `--export-all` would export every hidden guest symbol, and with it the means to
/// call guest code past the boundary's checks. The link runs `/bin/true`, so
/// without the check every spelling below is admitted.
#[test]
fn export_widening_link_flags_are_refused() {
    let link = |extra: &[&str]| {
        let program = std::path::Path::new("/bin/true");
        let mut command = std::process::Command::new(program);
        command
            .args(["-flavor", "wasm"])
            .args(super::LINK_PROFILE)
            .args(
                super::emit::ABI_FUNCTIONS
                    .iter()
                    .map(|name| format!("--export={name}")),
            )
            .args(["--export=hc_fixture_grants", "--initial-memory=65536"])
            .args(extra);
        super::execute_link(program, &mut command)
    };
    link(&[]).expect("the profile and its named exports link");
    for flag in [
        "--export-dynamic",
        "-export-dynamic",
        "--export-all",
        "-E",
        "--export-table",
        "--export-if-defined=raw_call",
        "--export=",
        "@flags.rsp",
    ] {
        assert!(link(&[flag]).is_err(), "{flag} was admitted");
    }
    assert!(
        link(&["--export", "guest"]).is_err(),
        "a split --export was admitted"
    );
}
