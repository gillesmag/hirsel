use super::{MODES, Outcome, Shape, run_nans};
use hirsel_core_ir::FuncId;

pub(super) fn source(shape: Shape) -> String {
    let Shape { width, lanes } = shape;
    let packet = shape.packet('f');
    let mask = shape.packet('u');
    let extent = lanes + 1;
    let backing = lanes + 3;
    let indices = (0..lanes)
        .map(|i| ((i + lanes - 1) % lanes).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let selectors = (0..lanes)
        .map(|i| {
            if i % 2 == 0 {
                (1u64 << (width - 1)).to_string()
            } else {
                "1".to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let scalar_words = (1..=lanes)
        .map(|i| format!("float.to_bits{width}(stored[{i}])"))
        .collect::<Vec<_>>()
        .join(", ");
    let extracted = (0..lanes)
        .map(|i| format!("float.to_bits{width}(simd.extract(loaded, {i}))"))
        .collect::<Vec<_>>()
        .join(", ");
    let input = (0..extent)
        .map(|i| format!("float.from_bits{width}(raw + {i}u{width})"))
        .collect::<Vec<_>>()
        .join(", ");
    let nan = if width == 32 {
        0xff80_0007
    } else {
        0xfff0_0000_0000_0007u64
    };
    format!(
        r#"
fn pass(lo: u64, a: {packet}, mask: {mask}, b: {packet}, hi: u64) -> {packet} {{
    if lo == 11 && hi == 22 {{
        let picked = simd.select(mask, a, b)
        simd.shuffle(picked, picked, [{indices}])
    }} else {{
        b
    }}
}}

fn transport(raw: u{width}, turns: u64) -> {mask} {{
    let input: Inline[f{width}, {extent}] = [{input}]
    let mut packet: {packet} = inline.lanes(input, 1)
    let mask: {mask} = simd.from([{selectors}])
    let other: {packet} = simd.splat(-0.0f{width})
    for _ in 0 .. turns {{
        packet = pass(11, packet, mask, other, 22)
    }}
    let mut stored: Inline[f{width}, {extent}] = [1.0f{width}; {extent}]
    inline.set_lanes(mut stored, 1, packet)
    let loaded: {packet} = inline.lanes(stored, 1)
    let scalars: {mask} = simd.from([{scalar_words}])
    let extracts: {mask} = simd.from([{extracted}])
    let words = simd.to_bits(loaded)
    if !simd.any(scalars ^ words) && !simd.any(extracts ^ words) &&
        float.to_bits{width}(stored[0]) == float.to_bits{width}(1.0f{width}) {{
        words
    }} else {{
        simd.splat(0)
    }}
}}

fn return_packet(raw: u{width}) -> {packet} {{
    let input: Inline[f{width}, {extent}] = [{input}]
    inline.lanes(input, 1)
}}

fn tail_read(len: u64, at: u64) -> {mask} {{
    let mut xs: List[f{width}] = list.with_capacity({backing})
    for i in 0 .. {backing}u64 {{
        let word: u{width} = int.truncate(i + 100u64)
        list.push(mut xs, float.from_bits{width}(word))
    }}
    let slice = list.slice(xs, 1, 1 + len)
    let loaded: {packet} = list.lanes(slice, at)
    simd.to_bits(loaded)
}}

fn tail_write(at: u64) -> {mask} {{
    let mut xs: Inline[f{width}, {extent}] = [0.0f{width}; {extent}]
    let v: {packet} = simd.splat(float.from_bits{width}({nan}u{width}))
    inline.set_lanes(mut xs, at, v)
    let loaded: {packet} = inline.lanes(xs, at)
    simd.to_bits(loaded)
}}

fn prefix(k: u64, index: u64) -> u{width} {{
    let mut xs: List[f{width}] = list.with_capacity({extent})
    list.push(mut xs, float.from_bits{width}(17u{width}))
    let v: {packet} = simd.splat(float.from_bits{width}({nan}u{width}))
    list.put_lanes(mut xs, v, k)
    float.to_bits{width}(xs[index])
}}
"#
    )
}

pub(super) fn check(
    module: &crate::SourceProgram,
    names: &std::collections::HashMap<String, FuncId>,
    shape: Shape,
) -> usize {
    let Shape { width, lanes } = shape;
    let n = lanes as u64;
    let (raw, canonical, negative_zero) = if width == 32 {
        (0xff80_0042, 0x7fc0_0000, 0x8000_0000)
    } else {
        (
            0xfff0_0000_0000_0042,
            0x7ff8_0000_0000_0000,
            0x8000_0000_0000_0000,
        )
    };
    let ret = |lanes: &[u64]| Outcome::Returned(shape.pack_words(lanes));
    let bounds = || Outcome::Failed(vec!["Bounds".to_owned()]);
    let mut executed = 0;
    for mode in MODES {
        let mut check = |name: &str, args: &[u64], want| {
            let (report, _) = run_nans(module, names[name], args, 4096, mode);
            assert_eq!(
                report.outcome, want,
                "f{width}x{lanes} {name}{args:?}, {mode:?}"
            );
            executed += 1;
        };
        check("return_packet", &[raw], ret(&vec![canonical; lanes]));
        check("transport", &[raw, 0], ret(&vec![canonical; lanes]));
        let rotated: Vec<_> = (0..lanes)
            .map(|i| if i % 2 == 0 { negative_zero } else { canonical })
            .collect();
        check("transport", &[raw, 1], ret(&rotated));
        check("transport", &[raw, 2], ret(&vec![negative_zero; lanes]));
        let tagged: Vec<_> = (0..n)
            .map(|i| if i % 2 == 0 { negative_zero } else { 100 + i })
            .collect();
        check("transport", &[100, 1], ret(&tagged));

        for len in [0, n - 1, n, n + 1] {
            for at in [0, 1, 2, u64::MAX] {
                let want = if at <= len && n <= len - at {
                    let words: Vec<_> = (0..n).map(|i| 101 + at + i).collect();
                    ret(&words)
                } else {
                    bounds()
                };
                check("tail_read", &[len, at], want);
            }
        }
        for at in [0, 1, 2, u64::MAX] {
            let want = if at <= 1 {
                ret(&vec![canonical; lanes])
            } else {
                bounds()
            };
            check("tail_write", &[at], want);
        }
        check("prefix", &[0, 0], Outcome::Returned(vec![17]));
        check("prefix", &[0, 1], bounds());
        check("prefix", &[1, 1], Outcome::Returned(vec![canonical]));
        check("prefix", &[n, n], Outcome::Returned(vec![canonical]));
        check("prefix", &[n + 1, 0], bounds());
    }
    executed
}
