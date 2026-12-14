//! Compiler receipts for an open class publication. Resolution and both compiler
//! variants must use the launcher's sealed admission view; no store is searched here.
use crate::{CheckProduct, CheckRequest, DefPath, Driver, Meter};
use hirsel_core_ids::{ContentHash, PackageId};
use hirsel_pkg::package_content::{Id, Root};
use hirsel_pkg::package_lock::{self, LockSource, RowKind};
use hirsel_pkg::root_evidence::{Graph, Hash, Inputs, PinRow, PinUse, RootEvidence, Submission};
use hirsel_pkg_registry::package_resolve::Resolution;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::{io, path::Path, sync::Arc};

mod boundary;
mod capture;
mod purity;
use purity::{Condition, Failure, Proof};
#[cfg(test)]
mod tests;
pub(super) use boundary::proven as boundaries;
pub(super) type PinProofs = BTreeMap<PackageId, Proof>;

/// The same product that may now be published or tested, with the evidence from its
/// declarations and bodies. A cached top-level verdict cannot construct this type.
pub struct Variant {
    pub(crate) product: Arc<CheckProduct>,
    pub(crate) evidence: VariantEvidence,
}

/// The receipt inputs of a checked variant, independent of its compiler product.
pub struct VariantEvidence {
    pub(crate) compiler: hirsel_core_ids::CompilerIdentity,
    pub(crate) entry: DefPath,
    pub(crate) tree: Hash,
    pub(crate) tests: bool,
    pub(crate) graph: Graph,
    pins: BTreeMap<(String, Root), Proof>,
}

impl Driver {
    /// Compare the frozen resolution's *derived* lock, then compile the exact captures
    /// whose graph is hashed. For the gate, also check its separately selected test lock.
    pub fn check_publication_variant(
        &mut self,
        tree: &Submission<'_>,
        resolution: &Resolution,
        selected: &Id,
        tests: bool,
        store: &Path,
        meter: &mut Meter,
    ) -> io::Result<Variant> {
        let workspace = &resolution.workspace;
        let member = workspace
            .members
            .get(selected)
            .ok_or_else(|| io::Error::other("publication selects no program member"))?;
        // An open publication uses the executing compiler's installed packages. A
        // build-tree --libraries override must never turn workspace source into runner.
        if workspace.library_root().is_some()
            || workspace
                .members
                .values()
                .any(|m| m.is_toolchain() || m.supplied())
            || workspace.incomplete
            || Path::new(tree.package)
                != (if member.directory.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    member.directory.as_path()
                })
        {
            return Err(io::Error::other(
                "publication selection differs from frozen program",
            ));
        }
        let test_edges = tests && workspace.declares_test_dependencies();
        if workspace.includes_test_dependencies() != test_edges {
            return Err(io::Error::other(
                "publication checked wrong dependency variant",
            ));
        }
        let lock_name = hirsel_pkg_registry::package_lock::Lock::workspace_name(workspace, tests);
        let lock = tree
            .file(lock_name)
            .ok_or_else(|| io::Error::other("missing frozen publication lock"))?;
        let rows = hirsel_pkg_registry::package_lock::make_rows(resolution);
        if package_lock::encode_named(&rows, lock_name).as_bytes() != lock {
            return Err(io::Error::other(
                "publication lock differs from frozen resolution",
            ));
        }
        let mut installed = hirsel_pkg::installed::PackageCache::default();
        let app = resolution.package_dir_cached(
            selected,
            tests,
            crate::install_info::installed_packages,
            Some(&mut installed),
        )?;
        let entry = app.entry.clone();
        let mut request = CheckRequest::from_app(app, None, store)?;
        request.capture_sources()?;
        request.inputs.normalise(request.manifest.as_deref());
        let graph = capture::graph(tree, resolution, &request.inputs, &installed, tests)?;
        let inputs = request.inputs.clone();
        let mut proven = PinProofs::new();
        let product = self
            .check_inner::<false>(
                request,
                meter,
                None,
                crate::AuthorityReport::Packages,
                &[],
                None,
                crate::checked::CheckReuse::Publication(&mut proven),
            )?
            .product()?;
        if let Some(why) = product.authority_refusal() {
            return Err(io::Error::other(why.to_owned()));
        }
        let manifest = workspace
            .member_manifest(member)
            .ok_or_else(|| io::Error::other("program has no captured manifest"))?;
        if !product.accepted() {
            return Err(io::Error::other(format!(
                "publication check refused: {:?} {:?} {:?}",
                product.diagnostics, product.incomplete, product.resources
            )));
        }
        if product
            .manifest_file
            .as_ref()
            .map(|(_, bytes)| bytes.as_ref())
            != Some(manifest)
        {
            return Err(io::Error::other(
                "checked program manifest differs from frozen capture",
            ));
        }
        if !crate::reachability::authority::enforce(product.authority_facts(), &inputs)? {
            return Err(io::Error::other(
                "publication lacks dependency authority facts",
            ));
        }
        let checked: BTreeMap<_, _> = inputs
            .packages
            .iter()
            .map(|pkg| (&pkg.package, pkg))
            .collect();
        let executable: BTreeMap<_, _> = workspace
            .members
            .values()
            .filter_map(|m| {
                let pkg = &m.package;
                let feature = if pkg.program.is_some() {
                    "program"
                } else if !pkg.guest_archives.is_empty() {
                    "guest archives"
                } else if !pkg.compute_exports.is_empty() {
                    "compute exports"
                } else if !pkg.exports.is_empty() {
                    "exports"
                } else if !pkg.schemas.is_empty() {
                    "schemas"
                } else {
                    return None;
                };
                Some((pkg.id.compiler_id(), feature))
            })
            .collect();
        let closure_checked = |root: &PackageId| -> Proof {
            let mut seen = BTreeSet::new();
            let mut todo = vec![root.clone()];
            while let Some(id) = todo.pop() {
                if !seen.insert(id.clone()) {
                    continue;
                }
                let Some(pkg) = checked.get(&id) else {
                    return Err(Failure::package(
                        Condition::UncheckedPackage,
                        &id,
                        "package is outside the checked dependency closure",
                    ));
                };
                // The bundled core/std have no dependency authority card. The
                // graph binds their compiler-fixed identities, and any body
                // actually reached across this boundary still needs proof.
                if pkg.namespace.is_some() {
                    if let Some(feature) = executable.get(&id) {
                        return Err(Failure::package(
                            Condition::ExecutableMember,
                            &id,
                            format!("workspace member declares {feature}"),
                        ));
                    }
                    match product.authority_facts().get(&id) {
                        Some(Ok(_)) => (),
                        Some(Err(why)) => {
                            return Err(Failure::package(
                                Condition::AuthorityFacts,
                                &id,
                                why.clone(),
                            ));
                        }
                        None => {
                            return Err(Failure::package(
                                Condition::AuthorityFacts,
                                &id,
                                "missing checked dependency authority facts",
                            ));
                        }
                    }
                }
                todo.extend(pkg.dependencies.iter().cloned());
            }
            Ok(())
        };
        let mut pins = BTreeMap::new();
        for (id, row) in rows {
            let Some(root) = row.root() else { continue };
            let p = id.compiler_id();
            let supplied = match &row.kind {
                RowKind::Published {
                    source: LockSource::Git { .. },
                    ..
                } => Err("Git pins require a verified fetch"),
                RowKind::Published { .. } => tree
                    .supplies(root)
                    .then_some(())
                    .ok_or("missing staged package root"),
                RowKind::Member { .. } => (resolution.checked_member_root(&id) == Some(root))
                    .then_some(())
                    .ok_or("checked workspace member does not match the pinned root"),
                RowKind::Toolchain => Err("toolchain package is installed"),
            };
            let proof = supplied
                .map_err(|why| Failure::package(Condition::Source, &p, why))
                .and_then(|()| {
                    proven.remove(&p).unwrap_or_else(|| {
                        let why = if p == entry.0.package {
                            "selected program cannot prove a library boundary"
                        } else {
                            "no checked library boundary for this exact pin"
                        };
                        Err(Failure::package(Condition::UncheckedPackage, &p, why))
                    })
                })
                .and_then(|()| closure_checked(&p))
                .and_then(|()| purity::authority(&p, product.authority_cards().get(&p)))
                .and_then(|()| match product.authority_facts().get(&p) {
                    Some(Ok(facts)) if facts.is_empty() => Ok(()),
                    Some(Ok(facts)) => Err(Failure::package(
                        Condition::AuthorityFacts,
                        &p,
                        format!(
                            "reaches authority through {}",
                            facts.values().next().expect("nonempty facts")
                        ),
                    )),
                    Some(Err(why)) => {
                        Err(Failure::package(Condition::AuthorityFacts, &p, why.clone()))
                    }
                    None => Err(Failure::package(
                        Condition::AuthorityFacts,
                        &p,
                        "missing checked authority facts",
                    )),
                });
            pins.insert((id.to_string(), root), proof);
        }
        Ok(Variant {
            evidence: VariantEvidence {
                compiler: product.compiler,
                entry,
                tree: tree.tree(),
                tests,
                graph,
                pins,
            },
            product,
        })
    }
}

impl Variant {
    pub fn product(&self) -> &CheckProduct {
        &self.product
    }

    /// Keep a gate's receipt inputs and release its checked declarations and bodies.
    pub fn into_evidence(self) -> VariantEvidence {
        self.evidence
    }
}

impl VariantEvidence {
    pub(crate) fn pin_rows(&self, gate: &Self, approved: &[[u8; 32]]) -> io::Result<Vec<PinRow>> {
        use std::fmt::Write as _;
        let mut failures = String::new();
        let mut report = |key: &(String, Root), variant, why: &Failure| {
            let Failure {
                condition,
                member,
                detail,
            } = why;
            let (id, root) = key;
            let _ = writeln!(
                failures,
                "SuppliedPure {condition:?} for {id} {root} ({variant}, {member}): {detail}"
            );
        };
        for key in gate.pins.keys().filter(|key| !self.pins.contains_key(*key)) {
            report(
                key,
                "gate",
                &Failure::new(
                    Condition::GateOnlyPin,
                    &key.0,
                    "exact pin is absent from the production lock",
                ),
            );
        }
        let mut rows = Vec::new();
        for (key, proof) in &self.pins {
            let gate_proof = gate.pins.get(key);
            let usage = if proof.is_ok() && gate_proof.is_some_and(Result::is_ok) {
                PinUse::SuppliedPure
            } else if approved.contains(&key.1.0) {
                PinUse::NeedsApproval
            } else {
                if let Err(why) = proof {
                    report(key, "production", why);
                } else {
                    let missing = Failure::new(
                        Condition::MissingGatePin,
                        &key.0,
                        "exact pin is absent from the gate lock",
                    );
                    match gate_proof {
                        Some(Err(why)) => report(key, "gate", why),
                        None => report(key, "gate", &missing),
                        Some(Ok(())) => unreachable!("both proofs passed"),
                    }
                }
                continue;
            };
            rows.push(PinRow {
                id: key.0.clone(),
                root: key.1,
                usage,
            });
        }
        if failures.is_empty() {
            Ok(rows)
        } else {
            Err(io::Error::other(failures.trim_end().to_owned()))
        }
    }
}
