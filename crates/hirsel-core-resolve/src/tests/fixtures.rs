use super::*;
use hirsel_core_ids::PackageId;
use hirsel_core_syntax::SyntaxFile;
use std::sync::Arc;

pub(super) fn package(name: &str) -> PackageId {
    PackageId {
        name: name.into(),
        version: "1".into(),
    }
}
pub(super) type Files = Vec<(ModuleId, SyntaxFile, SourceId)>;
pub(super) fn fixture(sources: &[(&str, &str)]) -> (NameIndex, Files) {
    packages(
        &sources
            .iter()
            .map(|&(m, s)| ("app", m, s))
            .collect::<Vec<_>>(),
        Symbols::default(),
    )
}
pub(super) fn packages(sources: &[(&str, &str, &str)], mut symbols: Symbols) -> (NameIndex, Files) {
    let prelude = "pub type Option[T] = None | Some(T)\npub type Result[T,E] = Ok(T) | Error(E)";
    let all = std::iter::once(("core", "core", prelude))
        .chain(sources.iter().copied())
        .collect::<Vec<_>>();
    let mut manifests = vec![];
    for &(pkg, _, _) in &all {
        if !manifests
            .iter()
            .any(|m: &PackageManifest| m.package.name == pkg)
        {
            manifests.push(PackageManifest {
                namespace: None,
                package: package(pkg),
                sources: vec![],
                dependencies: vec![],
                toolchain: false,
            });
        }
    }
    let deps = manifests
        .iter()
        .filter(|m| m.package.name != "app")
        .map(|m| m.package.clone())
        .collect::<Vec<_>>();
    for &(pkg, m, _) in &all {
        let manifest = manifests
            .iter_mut()
            .find(|p| p.package.name == pkg)
            .unwrap();
        manifest
            .sources
            .push(ModuleSource::disk(m.into(), vec![m.into()], false));
    }
    for m in &mut manifests {
        if m.package.name == "app" {
            m.dependencies = deps.clone();
        }
        m.intern(&mut symbols);
    }
    let parsed = all
        .iter()
        .map(|&(_, _, s)| {
            let p = parse(s, ParseMode::Signatures, &mut symbols);
            assert!(p.diagnostics.is_empty(), "{s}: {:?}", p.diagnostics);
            p.syntax
        })
        .collect::<Vec<_>>();
    let mut index = NameIndex::new(Arc::new(symbols));
    index.add_manifests(&manifests).unwrap();
    let mut files = vec![];
    for ((pkg, m, _), syntax) in all.into_iter().zip(parsed) {
        let module = index
            .module(&ModulePath {
                package: package(pkg),
                modules: vec![m.into()],
            })
            .unwrap();
        let source = index.add_source();
        for (i, item) in syntax.items().enumerate() {
            index.index_item(module, source, i as u32, item);
        }
        files.push((module, syntax, source));
    }
    let core = index
        .package(
            index.symbols.find("core").unwrap(),
            index.symbols.find("1").unwrap(),
        )
        .unwrap();
    index.configure_core(core);
    files.remove(0);
    (index, files)
}
pub(super) fn run(index: &NameIndex, files: &Files, f: usize, i: usize) -> Resolution {
    resolve(index, files[f].0, files[f].2, i as u32, files[f].1.item(i))
}
pub(super) fn sym(index: &NameIndex, s: &str) -> hirsel_core_syntax::Symbol {
    index.symbols.find(s).unwrap()
}
pub(super) fn def(index: &NameIndex, m: ModuleId, s: &str) -> DefinitionId {
    index.definition(m, sym(index, s)).unwrap()
}
