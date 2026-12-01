//! Whole-program laws consume the driver's checked products and reached units.
#[cfg(test)]
hirsel_guard::install!();

use hirsel_core_driver::{CheckProduct, CheckRequest, Driver, LibraryInput, Meter};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::{Containment, Corpus, CorpusManifest, ModuleSource, PackageManifest};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
pub fn package(name: &str) -> hirsel_core_ids::PackageId {
    hirsel_core_driver::package(name)
}

#[path = "../../../core/front/support/numeric_oracle.rs"]
mod numeric_oracle;

fn std_manifest() -> PackageManifest {
    let mut manifest =
        PackageManifest::directory(&repo().join("core/std"), package("std"), false).unwrap();
    manifest.dependencies.push(package("core"));
    manifest
}

fn library_manifest(name: &str) -> PackageManifest {
    let root = repo().join("core/programs").join(name);
    let path = root.join("hirsel.hcfg");
    hirsel_core_eval::validate::install();
    let manifest = hirsel_config_schema::read_file::<hirsel_config_schema::pkg_v1::Package>(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let dependencies = std::iter::once(package("core"))
        .chain(manifest.dependencies.iter().map(|(name, _)| package(name)))
        .collect();
    let foreign = manifest
        .foreign
        .unwrap_or_default()
        .into_iter()
        .map(|(module, how)| {
            let how = match how {
                hirsel_config_schema::pkg_v1::ForeignModule::Native { .. } => Containment::Native,
                hirsel_config_schema::pkg_v1::ForeignModule::Contained { .. } => Containment::Wasm,
            };
            (module, how)
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    let sources = manifest
        .sources
        .into_iter()
        .map(|(file, module)| ModuleSource {
            foreign: foreign.get(&module).copied(),
            captured: None,
            file: root.join(file),
            modules: module.split('/').map(str::to_owned).collect(),
            signatures: false,
        })
        .collect();
    PackageManifest {
        namespace: None,
        package: package(name),
        sources,
        dependencies,
        toolchain: true,
    }
}

/// Fixtures can opt in to checking against library sources.
pub(crate) fn source_manifest(
    source: &str,
    path: PathBuf,
    core: &Path,
    module: &str,
) -> CorpusManifest {
    let mut dependencies = vec![package("core")];
    let mut packages = vec![PackageManifest::directory(core, package("core"), true).unwrap()];
    let uses_runner = source.lines().any(|line| line == "// library: runner");
    let uses_std = source.lines().any(|line| line == "// library: std");
    if uses_runner || uses_std {
        packages.push(std_manifest());
    }
    if uses_runner {
        // Runner signatures name Store types, so a case calling them can name them too.
        dependencies.extend([package("store"), package("runner")]);
        packages.extend([library_manifest("store"), library_manifest("runner")]);
    }
    if uses_std {
        dependencies.push(package("std"));
    }
    packages.push(PackageManifest {
        namespace: None,
        package: package("app"),
        dependencies,
        sources: vec![ModuleSource {
            foreign: None,
            captured: None,
            file: path,
            modules: vec![module.into()],
            signatures: false,
        }],
        toolchain: false,
    });
    let mut inputs = CorpusManifest {
        core: package("core"),
        packages,
    };
    fixture_packages(source, &mut inputs);
    if source
        .lines()
        .any(|line| line == "// library: numeric-oracle")
    {
        numeric_oracle::add_dependency(&mut inputs, &repo().join("core"));
    }
    inputs
}

/// Whether `name` is the case's own package: `app`, or one a `// fixture: source`
/// section declares.
#[cfg(test)]
pub(crate) fn case_package(source: &str, name: &str) -> bool {
    name == "app"
        || source
            .lines()
            .filter_map(|l| l.strip_prefix("// fixture: source ")?.split(' ').next())
            .any(|package| package == name)
}

/// A case may hold several packages' sources. `// fixture: source PACKAGE MODULE [test]`
/// starts a section; the lines before the first are `app`'s `main`, and a section
/// whose package is not `app` is a package `app` depends on. `test` marks a
/// `tests.sources` file. `// fixture: stated_loops` sets that `hirsel.hcfg` key on `app`.
/// Each section keeps its lines' numbers in the case file, so a site is the case's
/// own `LINE:COL` whichever section holds it.
fn fixture_packages(source: &str, inputs: &mut CorpusManifest) {
    let stated_loops = source.lines().any(|l| l == "// fixture: stated_loops");
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let starts: Vec<(usize, Vec<&str>)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let words = l.trim_end().strip_prefix("// fixture: source ")?;
            Some((i, words.split(' ').collect()))
        })
        .collect();
    if starts.is_empty() && !stated_loops {
        return;
    }
    let app = inputs.packages.last_mut().unwrap();
    let main = app.sources[0].file.clone();
    let dir = main.parent().unwrap().to_path_buf();
    // Lines outside a section are blank in it, so its numbering is the case's.
    let section = |from: usize, to: usize| -> String {
        (0..lines.len())
            .map(|i| {
                if (from..to).contains(&i) {
                    lines[i]
                } else {
                    "\n"
                }
            })
            .collect()
    };
    let first = starts.first().map_or(lines.len(), |(i, _)| *i);
    std::fs::write(&main, section(0, first)).unwrap();
    app.namespace = stated_loops.then(|| hirsel_core_resolve::PackageNamespace {
        stated_loops,
        ..Default::default()
    });
    for (k, (at, words)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map_or(lines.len(), |(i, _)| *i);
        let (name, module, test) = match words.as_slice() {
            [name, module] => (*name, *module, false),
            [name, module, "test"] => (*name, *module, true),
            _ => panic!("// fixture: source PACKAGE MODULE [test], not {words:?}"),
        };
        let file = dir.join(format!("fixture-{k}.hirsel"));
        let text = section(at + 1, end);
        std::fs::write(&file, &text).unwrap();
        let row = ModuleSource {
            foreign: None,
            captured: Some(hirsel_core_resolve::CapturedSource {
                bytes: text.into_bytes().into(),
                name: None,
                on_disk: true,
                package_path: None,
                test,
            }),
            file,
            modules: vec![module.into()],
            signatures: false,
        };
        let id = package(name);
        if !inputs.packages.iter().any(|p| p.package == id) {
            let app = inputs
                .packages
                .iter_mut()
                .rfind(|p| p.package == package("app"));
            app.unwrap().dependencies.push(id.clone());
            inputs.packages.push(PackageManifest {
                namespace: None,
                package: id.clone(),
                dependencies: vec![package("core")],
                sources: vec![],
                toolchain: false,
            });
        }
        let owner = inputs.packages.iter_mut().find(|p| p.package == id);
        owner.unwrap().sources.push(row);
    }
}

/// A source request and its immutable products, keeping their private store alive.
/// Native and evaluator laws use the same request and instance collection.
pub struct Checked {
    pub product: Arc<CheckProduct>,
    pub corpus: Corpus,
    _files: tempfile::TempDir,
}
impl Checked {
    pub fn source(source: &str, entry: Option<DefPath>) -> Self {
        Self::source_with_core(source, entry, &repo().join("core/core"))
    }
    pub fn source_with_core(source: &str, entry: Option<DefPath>, core: &Path) -> Self {
        let files = tempfile::tempdir().unwrap();
        let path = files.path().join("main.hirsel");
        std::fs::write(&path, source).unwrap();
        let inputs = source_manifest(source, path, core, "main");
        Self::check(inputs, files, entry)
    }
    pub fn corpus(corpus: &Corpus) -> Self {
        let files = tempfile::tempdir().unwrap();
        let mut inputs = corpus.manifest.clone();
        // A corpus control can replace bytes without changing its declaration's
        // module. Publish those exact bytes to this request's private source files.
        for (i, source) in corpus.sources.iter().enumerate() {
            let path = files.path().join(format!("source-{i}.hirsel"));
            std::fs::write(&path, &source.text).unwrap();
            let package = inputs
                .packages
                .iter_mut()
                .find(|p| p.package == source.module.package)
                .unwrap();
            let item = package
                .sources
                .iter_mut()
                .find(|s| s.modules == source.module.modules)
                .unwrap();
            item.file = path;
        }
        Self::check(inputs, files, None)
    }
    fn check(inputs: CorpusManifest, files: tempfile::TempDir, entry: Option<DefPath>) -> Self {
        let corpus = inputs.clone().load().unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                CheckRequest {
                    manifest: None,
                    inputs,
                    store: files.path().join("store"),
                    library: LibraryInput::Sources,
                    entry,
                },
                &mut Meter::new(false),
            )
            .unwrap();
        Self {
            product,
            corpus,
            _files: files,
        }
    }
}

#[cfg(test)]
mod bytes_charge;
#[cfg(test)]
mod cases;
#[cfg(test)]
mod float_simd;
#[cfg(test)]
mod loops;

#[cfg(test)]
mod spec_tests;
#[cfg(test)]
mod std_seed;

mod source;
pub use source::{SourceProgram, combine, counted_loops, site_bindings};

#[cfg(test)]
pub(crate) fn checked_inputs(
    index: &hirsel_core_resolve::NameIndex,
    modules: &[hirsel_core_front::ModuleInput],
) -> Checked {
    use std::collections::BTreeMap;
    let files = tempfile::tempdir().unwrap();
    let core = package("core");
    let mut packages = BTreeMap::<_, PackageManifest>::new();
    for (i, module) in modules.iter().enumerate() {
        let path = index.module_path(module.id);
        let file = files.path().join(format!("source-{i:05}.hirsel"));
        std::fs::write(&file, module.syntax.text()).unwrap();
        let package = packages
            .entry(path.package.clone())
            .or_insert_with(|| PackageManifest {
                namespace: None,
                dependencies: if path.package == core {
                    vec![]
                } else {
                    vec![core.clone()]
                },
                package: path.package.clone(),
                sources: vec![],
                toolchain: false,
            });
        package.sources.push(ModuleSource {
            foreign: None,
            captured: None,
            file,
            modules: path.modules,
            signatures: path.package == core,
        });
    }
    if !packages.contains_key(&core) {
        packages.insert(
            core.clone(),
            PackageManifest::directory(&repo().join("core/core"), core.clone(), true).unwrap(),
        );
    }
    Checked::check(
        CorpusManifest {
            core,
            packages: packages.into_values().collect(),
        },
        files,
        None,
    )
}

#[cfg(test)]
mod lowering;

#[cfg(test)]
mod core_ops;

#[cfg(test)]
mod maps;

#[cfg(test)]
mod ordered;

#[cfg(test)]
mod slots;

/// The W3c socket law is shared by the evaluator and both native source suites.
pub mod wire_socket {
    include!("../tests/support/wire_socket.rs");
}
