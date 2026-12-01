use hirsel_pkg::package_resolve::Resolution;
use hirsel_pkg::{
    origin::Origin,
    package_content::{Id, Library, Root},
    package_manifest::SourceLocation,
    package_workspace::Workspace,
    registry_select::{Finding, Registry, require_active},
};
use std::collections::{BTreeMap, BTreeSet};
type Failure = Box<dyn std::error::Error>;
pub(crate) fn check_add(
    registry: &mut Registry,
    trial: &Resolution,
    id: &Id,
    root: Option<Root>,
    locator: Option<&SourceLocation>,
    shared: Option<&hirsel_pkg::package_manifest::Workspace>,
    alias: &str,
) -> Result<(BTreeMap<String, Finding>, crate::package_audit::Checked), Failure> {
    use hirsel_pkg::package_manifest::Dependency;
    let mut findings = registry.graph(trial, None)?;
    require_active(&findings)?;
    let mut checked = crate::package_audit::check(trial, None)?;
    if let (Some(SourceLocation::Registry(origin)), Some(root)) = (locator, root)
        && shared.is_some()
        && !trial.workspace.members.values().any(|m| {
            matches!(
                m.package.dependencies.get(alias),
                Some(Dependency::Inherited)
            )
        })
    {
        let ceiling = match shared.as_ref().and_then(|w| w.dependencies.get(alias)) {
            Some(Dependency::Published(_, _, _, mask)) => *mask,
            _ => 0,
        };
        let (unused, authority) = unbound(registry, id, root, origin, ceiling, None)?;
        findings.extend(unused);
        checked.authority.extend(authority);
    }
    let report = findings
        .into_iter()
        .map(|(id, f)| (id.to_string(), f))
        .collect();
    Ok((report, checked))
}

pub(crate) fn unbound(
    registry: &mut Registry,
    id: &Id,
    root: Root,
    origin: &Origin,
    ceiling: u32,
    trial: Option<Library>,
) -> Result<(BTreeMap<Id, Finding>, Vec<String>), Failure> {
    // The workspace lock omits unused shared rows. Resolve this declaration with
    // the same carrier walk and compiler checks as a member inheriting the row.
    let dir = tempfile::tempdir()?;
    let kinds = hirsel_core_driver::reachability::authority::card::names(ceiling);
    let manifest = format!(
        "pkg_v1.Package(name: \"local/consumer\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"subject\", Published(package: {}, major: {}, root: \"{root}\", locator: Registry(\"{origin}\"), authority: [{}]))])",
        hirsel_config_schema::quote(&id.name),
        id.major,
        kinds.join(", ")
    );
    std::fs::write(dir.path().join(hirsel_pkg::package_dir::MANIFEST), manifest)?;
    std::fs::write(
        dir.path().join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )?;
    let workspace =
        Workspace::discover_for(dir.path(), true)?.ok_or("missing declaration check workspace")?;
    let cached = trial.into_iter().map(|lib| (root, lib)).collect();
    let res = Resolution::resolve_cached(
        workspace,
        registry.store().clone(),
        false,
        cached,
        &mut BTreeSet::new(),
    )?;
    let findings = registry.graph(&res, None)?;
    require_active(&findings)?;
    let checked = crate::package_audit::check(&res, None)?;
    Ok((findings, checked.authority))
}

pub(crate) fn report(finding: &Finding, id: impl std::fmt::Display) {
    print!("{id}: {}", finding.status.replace('-', " "));
    if let (Some(reason), Some(message)) = (&finding.reason, &finding.message) {
        print!(" ({reason}: {message})");
    }
    if let Some(trust) = finding.trust {
        print!("; {trust}");
    }
    println!();
    for (osv, doc) in &finding.advisories {
        println!(
            "{id}: {osv} (severity {}, aliases {}, modified {})",
            doc["severity"], doc["aliases"], doc["modified"]
        );
    }
}
