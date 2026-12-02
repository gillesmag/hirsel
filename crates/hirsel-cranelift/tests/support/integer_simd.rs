/// SEM-11 permits a long chain of register operations inside an ordinary
/// frame. Spilling both operands and each result into permanent frame slots
/// made this legal function exceed FAIL-17's native frame ceiling.
#[test]
fn integer_simd_chains_preserve_lanes_within_the_native_frame() {
    let locals = hirsel_core_layout::stack::FRAME_CEILING - 512;
    let mut source = format!(
        "core v1\n\
         type t0 = own \"PacketBytes\" {{ words: array {locals} u8 }}\n\
         sig g0 = (u8, u8) -> (u64, u8, u8)\n\
         inst n0 = p@0/m/integer_chain [] []\n\
         fn f0 = n0 g0 {{\n\
           slot s0 = t0\n\
           addr a0 = s0 field 0 element v2 : u8\n\
           addr a1 = s0 field 0 element v3 : u8\n\
         b0(v0: u8, v1: u8):\n\
           v2: u64 = const 0\n\
           v3: u64 = const 15\n\
           v4: u64 = const 16\n\
           v5: u8 = const 255\n\
           v6: v16xu8 = simd splat v0\n\
           v7: v16xu8 = simd splat v1\n\
           v8: v16xu8 = simd splat v5\n",
    );
    let mut value = 8;
    let mut prior = 6;
    for _ in 0..25 {
        let added = value + 1;
        value += 2;
        writeln!(
            source,
            "  v{added}: v16xu8 = simd wrapping_add v{prior}, v7\n\
               v{value}: v16xu8 = simd bit_and v{added}, v8"
        )
        .unwrap();
        prior = value;
    }
    writeln!(
        source,
        "  live s0\n  address a0\n  address a1\n  put_lanes a0, v{value}, v4\n\
           v{mask}: u64 = simd bitmask v{value}\n\
           v{first}: u8 = read a0\n  v{last}: u8 = read a1\n\
           dead s0\n  return v{mask}, v{first}, v{last}\n}}",
        mask = value + 1,
        first = value + 2,
        last = value + 3,
    )
    .unwrap();

    let module = text::parse(&source).unwrap();
    wf::module(&module).unwrap();
    let cases = [
        ([1, 1], [0, 26, 26]),
        ([103, 1], [0xffff, 128, 128]),
        ([255, 2], [0, 49, 49]),
    ];
    let runs = cases.map(|(args, expected)| {
        assert_eq!(
            eval::run(&module, FuncId(0), &args, 1024).outcome,
            Outcome::Returned(expected.to_vec())
        );
        (FuncId(0), args.to_vec())
    });
    execute(&module, &runs, false);
}
