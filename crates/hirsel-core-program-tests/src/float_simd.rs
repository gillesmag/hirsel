#[test]
fn float_simd_frontend() {
    let positive = include_str!("../../../core/front/fixtures/float-simd/frontend.hirsel");
    let transport = include_str!("../../../core/front/fixtures/float-simd/transport.hirsel");
    let (module, names) = crate::SourceProgram::lower(&format!("{positive}\n{transport}"), None);
    for name in [
        "float_lanes",
        "arithmetic",
        "widths",
        "convert",
        "memory",
        "rotate",
        "transported",
    ] {
        assert!(module.functions[names[name].index()].versioned, "{name}");
    }
    let printed = hirsel_core_ir::text::print(&module);
    let parsed = hirsel_core_ir::text::parse(&printed).unwrap();
    hirsel_core_ir::wf::module(&parsed).unwrap();
    assert_eq!(hirsel_core_ir::text::print(&parsed), printed);
    // transport's runs hold the hand-derived rotation words.
    for name in ["refusals", "transport"] {
        let failures = crate::cases::run_case(
            &crate::repo()
                .join("core/front/fixtures/float-simd")
                .join(format!("{name}.hirsel")),
        );
        assert!(failures.is_empty(), "{name}: {failures:#?}");
    }
}

mod replay;
