use hirsel_pkg::{
    origin::Origin,
    package_content::{Id, Library, Root},
    package_workspace::Workspace,
};
use hirsel_pkg_registry::{
    package_resolve::Resolution,
    registry_select::{Finding, Registry, require_active},
};
use std::collections::{BTreeMap, BTreeSet};
type Failure = Box<dyn std::error::Error>;

pub(super) const REPLACEMENT_HINT: &str = "From the package directory, run `hirsel update --plan` to check for a replacement. Updates without an exact version honor the registry cooldown.";

pub(super) fn audit_failure(error: Failure) -> Failure {
    use hirsel_cli_output::{ExitClass, RefusalCode, RetryPolicy};
    use hirsel_pkg_registry::registry_verify::Error;
    let mut cause = Some(error.as_ref());
    while let Some(current) = cause {
        if matches!(
            current.downcast_ref::<Error>(),
            Some(Error::Conflict { .. })
        ) {
            return hirsel_cli_output::Failure::new(
                RefusalCode::RegistryTrust,
                ExitClass::Invalid,
                format!(
                    "{error}\n\nhint: Keep the local checkpoint and contact the registry operator."
                ),
                RetryPolicy::None,
                None,
            )
            .into();
        }
        cause = current.source();
    }
    error
}

pub(crate) fn check_add(
    compiler: hirsel_core_ids::CompilerIdentity,
    registry: &mut Registry,
    trial: &Resolution,
    id: &Id,
    root: Root,
    origin: &Origin,
    shared: Option<u32>,
    alias: &str,
) -> Result<(BTreeMap<String, Finding>, crate::package_audit::Checked), Failure> {
    use hirsel_pkg::package_manifest::Dependency;
    // Rows the add does not change keep the evidence they were bound with. `shared` is
    // the ceiling the add writes on a workspace row.
    if trial.workspace.incomplete {
        let (findings, checked) = unbound(
            compiler,
            registry,
            id,
            (root, None),
            origin,
            shared.unwrap_or(0),
            trial.workspace.library_root(),
        )?;
        let report = findings
            .into_iter()
            .map(|(id, f)| (id.to_string(), f))
            .collect();
        return Ok((report, checked));
    }
    let mut findings = registry.graph_of(trial, id, origin)?;
    require_active(&findings)?;
    let mut checked = crate::package_audit::check(compiler, trial, None)?;
    if let Some(ceiling) = shared
        && !trial.workspace.members.values().any(|m| {
            matches!(
                m.package.dependencies.get(alias),
                Some(Dependency::Inherited)
            )
        })
    {
        // No member inherits the row, so the lock omits it; its card comes from the
        // declaration check.
        let (unused, unbound) = unbound(
            compiler,
            registry,
            id,
            (root, None),
            origin,
            ceiling,
            trial.workspace.library_root(),
        )?;
        findings.extend(unused);
        checked.authority.extend(unbound.authority);
        checked
            .authority_violations
            .extend(unbound.authority_violations);
        let subject = id.compiler_id();
        if let Some(card) = unbound.cards.get(&subject) {
            checked.cards.entry(subject).or_insert_with(|| card.clone());
        }
    }
    let report = findings
        .into_iter()
        .map(|(id, f)| (id.to_string(), f))
        .collect();
    Ok((report, checked))
}

pub(crate) fn unbound(
    compiler: hirsel_core_ids::CompilerIdentity,
    registry: &mut Registry,
    id: &Id,
    (root, trial): (Root, Option<Library>),
    origin: &Origin,
    ceiling: u32,
    libraries: Option<&std::path::Path>,
) -> Result<(BTreeMap<Id, Finding>, crate::package_audit::Checked), Failure> {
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
    let workspace = Workspace::discover_for(dir.path(), true)?
        .ok_or("missing declaration check workspace")?
        .with_library_root(libraries);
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
    let checked = crate::package_audit::check(compiler, &res, None)?;
    Ok((findings, checked))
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
