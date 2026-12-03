//! Build the core prelude and one named package for frontend tests.
use super::*;

pub(crate) fn inputs_for_package(
    source: &str,
    dir: &Path,
    module: &str,
    name: &str,
    toolchain: bool,
) -> (NameIndex, Vec<ModuleInput>) {
    let core = PackageManifest::directory(dir, package("core"), true).unwrap();
    inputs_with_libraries(source, module, name, toolchain, vec![core])
}

pub(crate) fn inputs_with_std(source: &str, module: &str) -> (NameIndex, Vec<ModuleInput>) {
    let dir = core_dir();
    let core = PackageManifest::directory(&dir, package("core"), true).unwrap();
    let std = standard_library(&dir.with_file_name("std"));
    inputs_with_libraries(source, module, "app", false, vec![core, std])
}

pub(super) fn standard_library(root: &Path) -> PackageManifest {
    PackageManifest::mapped(
        root,
        package("std"),
        hirsel_config_schema::std_sources(root).unwrap(),
        true,
        vec![package("core")],
    )
}

fn inputs_with_libraries(
    source: &str,
    module: &str,
    name: &str,
    toolchain: bool,
    mut libraries: Vec<PackageManifest>,
) -> (NameIndex, Vec<ModuleInput>) {
    let mut symbols = Symbols::default();
    let app = PackageManifest {
        namespace: None,
        package: package(name),
        sources: vec![ModuleSource {
            package_path: None,
            foreign: None,
            captured: None,
            file: PathBuf::from("input.hirsel"),
            modules: vec![module.into()],
            signatures: false,
        }],
        dependencies: libraries.iter().map(|p| p.package.clone()).collect(),
        toolchain,
    };
    let has_std = libraries
        .iter()
        .any(|lib| lib.package.package_is("std", "1"));
    for lib in &libraries {
        lib.intern(&mut symbols);
    }
    app.intern(&mut symbols);
    let mut syntax = libraries
        .iter()
        .flat_map(|lib| lib.read(&mut symbols, has_std).unwrap())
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
    libraries.push(app);
    let mut index = NameIndex::new(std::sync::Arc::new(symbols));
    let ids = index.add_manifests(&libraries).unwrap();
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

pub(super) fn m1_mechanical_acceptance(
    parsed: &hirsel_core_resolve::ParsedCorpus,
    report: &hirsel_core_resolve::CorpusReport,
) -> bool {
    assert!(
        parsed
            .files
            .iter()
            .any(|p| !p.syntax.generated_origins.is_empty()),
        "M1 must exercise codec expansion"
    );
    assert!(
        !report.files.is_empty(),
        "M1 manifest must contain source bodies"
    );
    let mechanical_ok = report
        .files
        .iter()
        .all(|f| f.parsed && f.resolved && f.roundtrip && !f.resource_refusal);
    for file in &report.files {
        if !file.roundtrip {
            println!("M1 mechanical round-trip mismatch {}", file.file.display());
        }
        for diagnostic in &file.diagnostics {
            println!(
                "M1 mechanical refusal {}:{}:{} {}: {}",
                file.file.display(),
                diagnostic.line,
                diagnostic.column,
                diagnostic.refusal.rule,
                diagnostic.refusal.message
            );
        }
    }
    mechanical_ok
}
