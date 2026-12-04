use super::*;

#[test]
fn failed_qualified_names_explain_shadowed_dependency_aliases() {
    for alias in ["scenes", "imported"] {
        for local in ["scenes", "imported"] {
            let source = format!(
                "fn imported_type(x: {alias}.Scene) {{}}\n\
                 fn imported_value() -> u64 {{ {alias}.nested.value() }}\n\
                 fn common(x: {alias}.Common) {{}}\n\
                 fn local_type(x: {local}.Common) {{}}\n\
                 fn missing_type(x: {local}.Missing) {{}}\n"
            );
            let mut symbols = Symbols::default();
            let alias_symbol = symbols.intern(alias);
            let (mut index, files) = packages(
                &[
                    (
                        "fixture.test/world",
                        "world",
                        "pub type Scene {}\npub type Common {}",
                    ),
                    (
                        "fixture.test/world",
                        "nested",
                        "pub fn value() -> u64 { 2u64 }",
                    ),
                    ("app", local, "pub type Common {}"),
                    ("app", "caller", &source),
                ],
                symbols,
            );
            index.set_dependencies(
                index.module_package(files[3].0),
                [(alias_symbol, index.module_package(files[0].0))],
            );

            let imported = [
                def(&index, files[0].0, "Scene"),
                def(&index, files[1].0, "value"),
            ];
            let expected = [
                (alias != local).then_some(imported[0]),
                (alias != local).then_some(imported[1]),
                Some(def(
                    &index,
                    files[if alias == local { 2 } else { 0 }].0,
                    "Common",
                )),
                Some(def(&index, files[2].0, "Common")),
                None,
            ];
            for (ordinal, target) in expected.into_iter().enumerate() {
                let result = run(&index, &files, 3, ordinal);
                if let Some(target) = target {
                    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
                    assert!(
                        result
                            .names
                            .iter()
                            .any(|name| name.target == Target::Definition(target))
                    );
                    continue;
                }
                let [diagnostic] = result.diagnostics.as_slice() else {
                    panic!("expected one refusal, got {:?}", result.diagnostics);
                };
                assert_eq!(diagnostic.rule, "LANG-7");
                assert_eq!(
                    diagnostic.message.contains("shadows the dependency alias"),
                    alias == local
                );
                if alias == local {
                    let item = files[3].1.item(ordinal);
                    let span = diagnostic.primary.span;
                    assert_eq!(
                        &item.text[(item.file_offset + span.start) as usize
                            ..(item.file_offset + span.end) as usize],
                        alias
                    );
                }
            }
        }
    }
}
