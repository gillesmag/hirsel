//! The rule artifacts of the hooked built-in roots
//! (`crates/hirsel-config-schema/rules`). `hirsel builtin-rules` writes them;
//! the config-schema build only checks each against its schema source.
use std::path::{Path, PathBuf};

use hirsel_config_schema::rules;
use hirsel_core_ids::{CompilerIdentity, DefPath};
use hirsel_core_layout::{BuildTarget, Target};
use hirsel_core_resolve::{CorpusManifest, ModuleSource, PackageManifest};

use crate::{CheckRequest, Driver, LibraryInput, Meter, package};

/// Every built-in image is built for one target, whatever the host: the
/// canonical evaluator runs it with a fixed logical layout.
const TARGET: BuildTarget = BuildTarget::Native(Target::X86_64Linux);

/// The artifact of every hooked built-in root, by its path under `repo`.
pub fn artifacts(
    compiler: CompilerIdentity,
    repo: &Path,
) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let crate_dir = repo.join("crates/hirsel-config-schema");
    let hooked = hirsel_config_schema::hooked_roots(&crate_dir.join("schemas"))
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for root in hooked {
        let (witness, image) = compile(compiler, repo, &root)?;
        out.push((
            crate_dir.join(format!("rules/{}.{}.witness", root.module, root.root)),
            rules::artifact(&rules::source_digest(&root.source), &witness, &image),
        ));
    }
    Ok(out)
}

/// The compiler witness and rule image of one root: its module's joined
/// schema source compiled as a package of its own against `core` and `std`.
fn compile(
    compiler: CompilerIdentity,
    repo: &Path,
    root: &hirsel_config_schema::HookedRoot,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let file = dir.path().join("schema.hirsel");
    let source = format!(
        "{}\npub fn builtin_witness() -> std.data.Witness[{}] {{ std.data.witness(\"{}\") }}\n",
        root.source, root.root, root.module
    );
    std::fs::write(&file, source).map_err(|e| e.to_string())?;
    let io = |e: std::io::Error| e.to_string();
    let request = CheckRequest {
        manifest: None,
        inputs: CorpusManifest {
            core: package("core"),
            packages: vec![
                PackageManifest {
                    namespace: None,
                    package: package("builtin"),
                    sources: vec![ModuleSource {
                        package_path: None,
                        foreign: None,
                        captured: None,
                        file,
                        modules: vec!["schema".into()],
                        signatures: false,
                    }],
                    dependencies: vec![package("core"), package("std")],
                    toolchain: false,
                },
                PackageManifest::directory(&repo.join("core/core"), package("core"), true)
                    .map_err(io)?,
                CheckRequest::source_std(&repo.join("core/std")).map_err(io)?,
            ],
        },
        store: dir.path().join("store"),
        library: LibraryInput::Sources,
        entry: None,
    };
    let product = Driver::new(compiler)
        .check(request, &mut Meter::new(false))
        .map_err(|e| format!("{}.{}: {e:?}", root.module, root.root))?;
    if let Some(d) = product.diagnostics.first() {
        return Err(format!("{}.{}: {}", root.module, root.root, d.message));
    }
    let path = DefPath::from_full("builtin@1/schema/builtin_witness").expect("a full path");
    product.witness_artifact(&path, TARGET)
}

#[cfg(test)]
mod tests {
    /// Bug: a shipped rule image the current compiler no longer builds. Its
    /// source line still matches the schema, so the config-schema build keeps
    /// it, and every host read of the root would run code a helper, std or
    /// the compiler has since changed. The oracle is the generator itself:
    /// the shipped bytes are exactly what it builds now.
    #[test]
    fn shipped_builtin_rules_are_current() {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let artifacts = super::artifacts(hirsel_compiler_id::IDENTITY, &repo).unwrap();
        for (path, bytes) in artifacts {
            let shipped = std::fs::read(&path).unwrap_or_default();
            assert!(
                shipped == bytes,
                "{} is stale; run `hirsel builtin-rules`",
                path.display()
            );
        }
    }
}
