use super::*;
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_layout::{Fixed, Layout, Recipe};
use object::{Object as _, ObjectSection as _, ObjectSymbol as _};

fn emitted_reloc_names(bytes: &[u8]) -> std::collections::BTreeSet<String> {
    let file = object::File::parse(bytes).unwrap();
    let mut names = std::collections::BTreeSet::new();
    for section in file.sections() {
        for (_, reloc) in section.relocations() {
            if let object::RelocationTarget::Symbol(idx) = reloc.target()
                && let Ok(sym) = file.symbol_by_index(idx)
                && let Ok(name) = sym.name()
            {
                names.insert(name.trim_start_matches('_').to_owned());
            }
        }
    }
    names
}

#[test]
fn omit_digest_entry_selection_for_standalone_and_digest_readers() {
    let dir = tempfile::tempdir().unwrap();
    let target = crate::host::HOST_TARGET.triple();
    let options = NativeOptions::development(
        CompilerIdentity::new(ContentHash([0; 32])),
        target.to_owned(),
        std::path::PathBuf::new(),
        crate::native::Link::Driver(std::path::PathBuf::new()),
        dir.path().join("entry.o"),
        dir.path().join("cas"),
    );
    let binding = EntryAbi {
        parameters: vec![],
        recipe: Recipe {
            layout: Layout::Fixed(Fixed {
                size: 0,
                align: 1,
                tag: None,
                offsets: vec![vec![]],
                niche: None,
            }),
            logical_size: Some(0),
            plain: true,
            has_buffer: false,
            drop: None,
        },
        exit_offset: None,
        error_text: None,
    };
    let launch = launch_plan("main", &[], &options).unwrap();
    let sources = SourceMap::default();
    let emit_relocs = |plan: &Plan<'_>, uses: RuntimeUses| {
        let bytes = plan
            .emit(
                target,
                &sources,
                ContentHash([0; 32]),
                &[0; 32],
                &[0; 32],
                &[],
                (false, uses, (&[], &[])),
            )
            .unwrap();
        emitted_reloc_names(&bytes)
    };

    let no_digest_uses = RuntimeUses {
        no_launch_digest: true,
        ..RuntimeUses::default()
    };
    let digest_reader_uses = RuntimeUses {
        no_launch_digest: false,
        ..RuntimeUses::default()
    };
    let units_no_digest = RuntimeUses {
        spawns_units: true,
        no_launch_digest: true,
        ..RuntimeUses::default()
    };
    let units_digest_reader = RuntimeUses {
        spawns_units: true,
        no_launch_digest: false,
        ..RuntimeUses::default()
    };

    let static_unused = Plan::new(
        "h_entry".into(),
        "app@1/main/main".into(),
        &binding,
        None,
        true,
        &launch,
        &options,
    )
    .unwrap()
    .with_closed_image(true);
    assert!(static_unused.omit_digest(digest_reader_uses));
    assert!(static_unused.omit_digest(units_digest_reader));
    let relocs = emit_relocs(&static_unused, digest_reader_uses);
    assert!(relocs.contains("hirsel_core_os_run_output_streams"));
    assert!(!relocs.contains("hirsel_core_os_run_with_sources"));

    let post_llvm_dead = Plan::new(
        "h_entry".into(),
        "app@1/main/main".into(),
        &binding,
        None,
        false,
        &launch,
        &options,
    )
    .unwrap()
    .with_closed_image(true);
    assert!(post_llvm_dead.omit_digest(no_digest_uses));
    assert!(post_llvm_dead.omit_digest(units_no_digest));
    let relocs = emit_relocs(&post_llvm_dead, no_digest_uses);
    assert!(relocs.contains("hirsel_core_os_run_output_streams"));
    assert!(!relocs.contains("hirsel_core_os_run_with_sources"));

    assert!(!post_llvm_dead.omit_digest(digest_reader_uses));
    assert!(!post_llvm_dead.omit_digest(units_digest_reader));
    let relocs = emit_relocs(&post_llvm_dead, digest_reader_uses);
    assert!(relocs.contains("hirsel_core_os_run_with_sources"));
    assert!(!relocs.contains("hirsel_core_os_run_without_digest"));
    assert!(!relocs.contains("hirsel_core_os_run_output_streams"));

    let place_plan = Plan::new(
        "h_entry".into(),
        "app@1/main/main".into(),
        &binding,
        None,
        true,
        &launch,
        &options,
    )
    .unwrap()
    .with_closed_image(true)
    .with_place((true, None), &options)
    .unwrap();
    assert!(!place_plan.omit_digest(no_digest_uses));
    let relocs = emit_relocs(&place_plan, no_digest_uses);
    assert!(relocs.contains("hirsel_core_os_run_with_sources"));

    let open_plan = Plan::new(
        "h_entry".into(),
        "app@1/main/main".into(),
        &binding,
        None,
        false,
        &launch,
        &options,
    )
    .unwrap();
    assert!(!open_plan.omit_digest(no_digest_uses));

    let cleanup_plan = Plan::new(
        "h_entry".into(),
        "app@1/main/main".into(),
        &binding,
        Some("h_cleanup".into()),
        true,
        &launch,
        &options,
    )
    .unwrap()
    .with_closed_image(true);
    assert!(!cleanup_plan.omit_digest(no_digest_uses));
}
