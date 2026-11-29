//! Build the core prelude and one named package for frontend tests.
use super::*;

pub(crate) fn inputs_for_package(
    source: &str,
    dir: &Path,
    module: &str,
    name: &str,
    toolchain: bool,
) -> (NameIndex, Vec<ModuleInput>) {
    let mut symbols = Symbols::default();
    let core = PackageManifest::directory(dir, package("core"), true).unwrap();
    let app = PackageManifest {
        namespace: None,
        package: package(name),
        sources: vec![ModuleSource {
            foreign: None,
            captured: None,
            file: PathBuf::from("input.hirsel"),
            modules: vec![module.into()],
            signatures: false,
        }],
        dependencies: vec![package("core")],
        toolchain,
    };
    core.intern(&mut symbols);
    app.intern(&mut symbols);
    let mut syntax = core
        .read(&mut symbols, false)
        .unwrap()
        .into_iter()
        .map(|m| {
            assert!(
                m.parsed.diagnostics.is_empty(),
                "{:?}",
                m.parsed.diagnostics
            );
            m.parsed.syntax
        })
        .collect::<Vec<_>>();
    let parsed = parse(source, ParseMode::Source, &mut symbols);
    let diagnostics = parsed.diagnostics;
    syntax.push(parsed.syntax);
    let mut index = NameIndex::new(std::sync::Arc::new(symbols));
    let ids = index.add_manifests(&[core, app]).unwrap();
    let modules = ids
        .into_iter()
        .zip(syntax)
        .map(|(id, syntax)| ModuleInput {
            id,
            source: index.add_source(),
            syntax: syntax.into(),
        })
        .collect::<Vec<_>>();
    for d in &diagnostics {
        index.diagnostics.push(Refusal::syntax(
            modules.last().unwrap().id,
            modules.last().unwrap().source,
            d,
        ));
    }
    for m in &modules {
        for (i, item) in m.syntax.items().enumerate() {
            index.index_item(m.id, m.source, i as u32, item);
        }
    }
    let core = index
        .package(
            index.symbols.find("core").unwrap(),
            index.symbols.find("1").unwrap(),
        )
        .unwrap();
    index.configure_core(core);
    (index, modules)
}
