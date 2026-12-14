use super::*;
use hirsel_core_resolve::CorpusManifest;
use hirsel_pkg::package_dir::MANIFEST;

fn id_text(id: &PackageId) -> String {
    format!("{}@{}", id.name, id.version)
}

/// Never use a workspace directory, diagnostic label, incoming row order or store
/// pathname as a source identity. The same staged bytes can be built in two places.
pub(super) fn graph(
    tree: &Submission<'_>,
    resolved: &Resolution,
    inputs: &CorpusManifest,
    installed: &hirsel_pkg::installed::PackageCache,
    tests: bool,
) -> io::Result<Graph> {
    let ws = &resolved.workspace;
    if tree.file(MANIFEST) != Some(ws.root_manifest()?) {
        return Err(io::Error::other(
            "staged workspace manifest differs from frozen resolution",
        ));
    }
    let members: BTreeMap<_, _> = ws
        .members
        .iter()
        .map(|(id, m)| (id.compiler_id(), m))
        .collect();
    let mut graph = Graph::default();
    for pkg in &inputs.packages {
        let member = members.get(&pkg.package).copied().filter(|m| !m.supplied());
        let mut stamp = Sha256::new();
        let mut field = |bytes: &[u8]| {
            stamp.update((bytes.len() as u64).to_le_bytes());
            stamp.update(bytes)
        };
        if let Some(m) = member {
            let manifest = ws
                .member_manifest(m)
                .ok_or_else(|| io::Error::other("missing retained member manifest"))?;
            if tree.file(m.directory.join(MANIFEST).to_str().unwrap_or("")) != Some(manifest) {
                return Err(io::Error::other(
                    "staged member manifest differs from resolution",
                ));
            }
            for module in m.content.foreign.values() {
                for file in module
                    .archives()
                    .into_iter()
                    .flat_map(|rows| rows.values())
                    .chain(module.wasm())
                {
                    if tree.file(m.directory.join(&file.path).to_str().unwrap_or(""))
                        != Some(file.bytes.as_ref())
                    {
                        return Err(io::Error::other(
                            "staged foreign input differs from frozen capture",
                        ));
                    }
                }
            }
            field(manifest);
        }
        for s in &pkg.sources {
            let capture = s
                .captured
                .as_ref()
                .ok_or_else(|| io::Error::other("uncaptured publication source"))?;
            let path = s
                .package_path
                .as_deref()
                .or(capture.name.as_deref())
                .unwrap_or("");
            if let Some(m) = member
                && tree.file(m.directory.join(path).to_str().unwrap_or(""))
                    != Some(capture.bytes.as_ref())
            {
                return Err(io::Error::other(
                    "staged member source differs from frozen capture",
                ));
            }
            field(&crate::encode(&(
                path,
                &s.modules,
                s.signatures,
                s.foreign,
                capture.test,
            ))?);
            field(&capture.bytes);
        }
        let namespace = pkg.namespace.as_ref();
        if let Some(ns) = namespace {
            field(&ns.foreign.0);
        }
        let mut aliases = namespace.map(|n| n.aliases.clone()).unwrap_or_default();
        for dep in &pkg.dependencies {
            if !aliases.values().any(|bound| bound == dep)
                && aliases
                    .insert(dep.name.rsplit('/').next().unwrap().to_owned(), dep.clone())
                    .is_some()
            {
                return Err(io::Error::other("ambiguous implicit publication alias"));
            }
        }
        let edges = aliases.into_iter().map(|(alias, dep)| {
            let mask = member.map_or(0, |m| ws.alias_allowance(m, &alias, tests));
            (alias, id_text(&dep), mask)
        });
        let identity = if pkg.package == inputs.core {
            crate::PackageProduct::bundled_digest().0
        } else if namespace.is_none() && pkg.package == PackageId::v1("std") {
            crate::PackageProduct::bundled_std_digest().0
        } else if pkg.toolchain {
            resolved
                .toolchain
                .iter()
                .find(|id| id.compiler_id() == pkg.package)
                .and_then(|id| installed.stamp(id))
                .ok_or_else(|| io::Error::other("toolchain input has no installed archive stamp"))?
        } else if let Some(root) = namespace.and_then(|n| n.root) {
            root.0
        } else if member.is_some() {
            stamp.finalize().into()
        } else {
            return Err(io::Error::other("missing checked source identity"));
        };
        graph
            .insert(id_text(&pkg.package), identity, edges)
            .map_err(io::Error::other)?;
    }
    Ok(graph)
}
