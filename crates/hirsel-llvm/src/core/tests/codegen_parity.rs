#[test]
fn lazy_component_preserves_exact_core_objects() {
    use object::{Object as _, ObjectSection as _, ObjectSymbol as _};

    let packed = text::parse(include_str!(
        "../../../tests/core_runtime/packed-switch.core"
    ))
    .unwrap();
    wf::module(&packed).unwrap();
    let packed = emit_object_module_for_target(
        &packed,
        Target::X86_64Linux,
        Optimization::Speed,
        false,
        false,
    )
    .unwrap();
    let packed = object::File::parse(packed.as_slice()).unwrap();
    // PACK-2 places read-only data and code independently. A PC32 jump-table
    // entry would store a fixed displacement across those bands.
    for section in packed
        .sections()
        .filter(|section| section.kind() == object::SectionKind::ReadOnlyData)
    {
        for (_, relocation) in section.relocations() {
            if relocation.flags()
                != (object::RelocationFlags::Elf {
                    r_type: object::elf::R_X86_64_PC32,
                })
            {
                continue;
            }
            let target = match relocation.target() {
                object::RelocationTarget::Section(index) => Some(index),
                object::RelocationTarget::Symbol(index) => {
                    packed.symbol_by_index(index).unwrap().section_index()
                }
                _ => None,
            };
            if let Some(target) = target {
                assert_ne!(
                    packed.section_by_index(target).unwrap().kind(),
                    object::SectionKind::Text,
                    "PACK-2 cannot place a PC32 jump-table entry across data and text"
                );
            }
        }
    }

    for source in [
        include_str!("../../../../hirsel-core-ir/samples/arith.core"),
        include_str!("../../../../hirsel-core-ir/samples/strings.core"),
        include_str!("../../../../hirsel-core-ir/samples/custody.core"),
        include_str!("../../../../hirsel-core-ir/samples/control.core"),
        include_str!("../../../../hirsel-core-ir/samples/steps.core"),
    ] {
        let module = text::parse(source).unwrap();
        for speed in [false, true] {
            let direct = emit_object(
                &module,
                if speed {
                    Optimization::Speed
                } else {
                    Optimization::None
                },
            )
            .unwrap();
            let lazy = hirsel_llvm_lazy::compile_ir(&emit_ir(&module).unwrap(), speed).unwrap();
            assert_eq!(lazy, direct, "identical LLVM objects, speed={speed}");
        }
    }
}
