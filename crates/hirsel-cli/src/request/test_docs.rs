use hirsel_core_driver::CheckRequest;
use hirsel_core_ids::{DefPath, ItemPath, PackageId};
use hirsel_core_resolve::{CapturedSource, ModuleSource, PackageManifest, PackageNamespace};
use hirsel_core_syntax::{DocExample, Symbols, parse_bytes};
use std::collections::{BTreeMap, BTreeSet};
use std::io;

pub(in crate::request) fn examples(
    package: &PackageManifest,
) -> io::Result<Vec<(&ModuleSource, DocExample)>> {
    let mut sources: Vec<_> = package.sources.iter().collect();
    sources.sort_by(|a, b| {
        (&a.modules, &a.package_path, &a.file).cmp(&(&b.modules, &b.package_path, &b.file))
    });
    let mut seen = BTreeSet::new();
    let mut examples = Vec::new();
    let mut symbols = Symbols::default();
    for source in sources {
        if source.captured.as_ref().is_some_and(|capture| capture.test)
            || !seen.insert(&source.modules)
        {
            continue;
        }
        let bytes = source.read()?;
        if !bytes.windows(3).any(|window| window == b"//!") {
            continue;
        }
        let parsed = parse_bytes(&bytes, source.mode(), &mut symbols);
        // The enclosing check reports invalid module docs through its ordinary
        // source diagnostics. Only valid examples get a generated test.
        if let Ok(Some(doc)) = parsed.syntax.module_doc()
            && let Some(example) = doc.example
        {
            examples.push((source, example));
        }
    }
    Ok(examples)
}

pub(super) fn add_examples(
    request: &mut CheckRequest,
    owner: &mut Option<PackageId>,
) -> io::Result<BTreeMap<DefPath, String>> {
    let subject = request
        .inputs
        .packages
        .iter()
        .find(|package| Some(&package.package) == owner.as_ref())
        .ok_or_else(|| io::Error::other("test --doc requires a package directory"))?;
    let mut name = "local/hirsel_doc_examples".to_owned();
    let id = loop {
        let id = PackageId::v1(&name);
        if !request
            .inputs
            .packages
            .iter()
            .any(|package| package.package == id)
        {
            break id;
        }
        name.push('_');
    };
    let mut aliases = BTreeMap::from([("package".into(), subject.package.clone())]);
    let std = PackageId::v1("std");
    if subject.dependencies.contains(&std) {
        aliases.insert("std".into(), std);
    }
    let mut locations = BTreeMap::new();
    let mut sources = Vec::new();
    for (source, example) in examples(subject)? {
        let modules = std::iter::once("examples".to_owned())
            .chain(source.modules.iter().cloned())
            .collect::<Vec<_>>();
        let path = DefPath::from(ItemPath {
            package: id.clone(),
            modules: modules.clone(),
            name: "example".into(),
        });
        let name = source
            .name(request.manifest.as_deref())?
            .unwrap_or_else(|| source.file.display().to_string());
        locations.insert(path, format!("{name}:{}:1", example.line));
        // Put the wrapper on the opening fence's line so the checked source
        // has the same line numbers as the author's code.
        let padding = "\n".repeat(example.line - 2);
        let text = format!(
            "{padding}@test fn example() -> Result[(), ()] waits {{\n{}\nOk(())\n}}\n",
            example.text
        );
        sources.push(ModuleSource {
            captured: Some(CapturedSource {
                bytes: text.into_bytes().into(),
                name: Some(format!("doc example in {name}")),
                on_disk: false,
                test: true,
            }),
            ..ModuleSource::disk(source.file.clone(), modules, false)
        });
    }
    request.inputs.packages.push(PackageManifest {
        package: id.clone(),
        comptime: Default::default(),
        dependencies: aliases.values().cloned().collect(),
        namespace: Some(PackageNamespace {
            aliases,
            ..Default::default()
        }),
        sources,
        toolchain: false,
    });
    *owner = Some(id);
    Ok(locations)
}
