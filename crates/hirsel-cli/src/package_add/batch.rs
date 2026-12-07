use super::*;

pub(super) fn add(
    compiler: hirsel_core_ids::CompilerIdentity,
    options: &Options,
    cwd: &Path,
    scope: &File,
    workspace: &Workspace,
    registry: &mut registry_select::Registry,
    checkpoint: &mut dyn FnMut(Checkpoint),
    receipt: &mut EditReceipt,
) -> Result<Attempt, Failure> {
    let old_lock = Lock::capture(workspace)?;
    let old_rows = old_lock
        .as_ref()
        .map(|lock| parse_rows(&lock.bytes))
        .transpose()?;
    let mut overlay = None;
    let mut writes: BTreeMap<PathBuf, ManifestWrite> = BTreeMap::new();
    let mut bindings = Vec::new();
    let mut aliases = BTreeSet::new();
    let mut entries = BTreeMap::new();
    let mut fetched = BTreeSet::new();
    let mut named = Vec::new();
    for source in &options.sources {
        let current = overlay.as_ref().unwrap_or(workspace);
        let mut prepared =
            prepare::binding(source, options, cwd, scope, current, registry, checkpoint)?;
        if !aliases.insert(prepared.report.alias.clone()) {
            return Err(
                format!("more than one SOURCE binds alias {}", prepared.report.alias).into(),
            );
        }
        let edits = prepared
            .writes
            .iter()
            .filter(|write| write.changes())
            .map(|write| (&write.directory, &write.proposed))
            .collect::<Vec<_>>();
        overlay = Some(
            current
                .with_manifests_for(cwd, &edits, prepared.needs_package, options.workspace)?
                .ok_or("the workspace changed while hirsel add ran")?,
        );
        for write in prepared.writes.drain(..) {
            match writes.entry(write.path()) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(write);
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    slot.get_mut().proposed = write.proposed;
                }
            }
        }
        entries.append(&mut prepared.entries);
        fetched.extend(prepared.report.fetched.iter().cloned());
        if let Source::Registry(_) = source {
            named.extend(prepared.root);
        }
        bindings.push((source, prepared));
    }
    let trial = registry.resolve_add(
        entries,
        named,
        overlay.expect("batch has sources"),
        &mut fetched,
    )?;
    let lock = if trial.workspace.incomplete {
        Lock::unchanged(old_lock.as_ref())
    } else {
        Lock::compare_captured(&trial, Mode::UPDATE, old_lock.as_ref())?
    };
    let baseline = (!workspace.incomplete)
        .then(|| workspace.with_manifests(cwd, &[], false))
        .transpose()?
        .flatten()
        .and_then(|before| {
            Resolution::resolve_cached(
                before,
                trial.store.clone(),
                true,
                Default::default(),
                &mut BTreeSet::new(),
            )
            .ok()
        });
    let mut plan = Plan::new(
        workspace,
        &trial,
        writes
            .iter()
            .map(|(path, write)| (path.clone(), &write.before, &write.proposed)),
        old_lock.as_ref().zip(old_rows.as_ref()),
        &lock,
        baseline.as_ref(),
    )?;
    let mut checked = None;
    for (source, binding) in &mut bindings {
        if let (Source::Registry(query), Some(SourceLocation::Registry(origin)), Some(root)) =
            (source, &binding.locator, binding.root)
        {
            let (findings, audit) = crate::package_audit::registry::check_add(
                compiler,
                registry,
                &trial,
                &binding.id,
                root,
                origin,
                options.workspace.then_some(options.allow),
                &binding.report.alias,
            )?;
            binding.report.registry = findings;
            if !audit.authority.is_empty() {
                let error = consent::refusal(
                    &binding.id,
                    audit.cards.get(&binding.id.compiler_id()),
                    options.allow,
                    &audit.authority,
                    &audit.authority_violations,
                    cwd,
                );
                if query.exact.is_none() {
                    return Ok(Attempt::Denied(root, error));
                }
                return Err(error);
            }
            checked = Some(audit);
        }
    }
    if !trial.workspace.incomplete
        && checked.is_none()
        && (plan.checks_authority
            || bindings.iter().any(|(_, binding)| {
                binding.report.result != "unchanged" && binding.ceiling.is_some()
            }))
    {
        checked = Some(
            crate::package_audit::check(compiler, &trial, None).map_err(|error| {
                match error.downcast::<crate::package_audit::PackageCheckError>() {
                    Ok(pkg_err) => {
                        let refusal = hirsel_envelope::Refusal::new(
                            hirsel_envelope::RefusalCode::PackageCheckFailed,
                            hirsel_envelope::ExitClass::Negative,
                            pkg_err.to_string(),
                            hirsel_envelope::RetryPolicy::None,
                            None,
                        );
                        EditFailure::with_diagnostics(refusal, pkg_err.diagnostics)
                    }
                    Err(error) => EditFailure::negative(
                        hirsel_envelope::RefusalCode::PackageCheckFailed,
                        &error.to_string(),
                    ),
                }
            })?,
        );
    }
    if let Some(checked) = checked {
        let prior = baseline
            .as_ref()
            .and_then(|old| crate::package_audit::check(compiler, old, None).ok());
        plan.authority(prior.as_ref().map(|old| &old.cards), &checked.cards);
        if !checked.authority.is_empty() {
            let binding = &bindings[0].1;
            return Err(consent::refusal(
                &binding.id,
                checked.cards.get(&binding.id.compiler_id()),
                options.allow,
                &checked.authority,
                &checked.authority_violations,
                cwd,
            ));
        }
    }
    plan.registry = crate::package_update::plan::registry_heads(registry);
    let unchanged = writes.values().all(|write| !write.changes());
    let result = if unchanged { "unchanged" } else { "added" };
    let reports = bindings
        .iter()
        .map(|(_, binding)| &binding.report)
        .collect::<Vec<_>>();
    receipt.describe(
        result,
        &plan,
        serde_json::json!({"bindings": reports, "fetched": fetched}),
    )?;
    let manifest = writes.keys().next().expect("batch has a manifest");
    receipt.summary(
        reports
            .iter()
            .map(|report| report.summary(options, manifest))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    if options.plan {
        return Ok(Attempt::Complete);
    }
    let paths = plan.paths().map(Path::to_path_buf).collect::<Vec<_>>();
    if let Some(failure) = crate::package_update::transaction::commit(
        "add",
        cwd,
        scope,
        workspace,
        writes
            .values()
            .filter(|write| write.changes())
            .map(|write| (&write.directory, &write.before, &write.proposed)),
        old_lock.as_ref(),
        &lock,
    )? {
        receipt.apply(&failure.committed, &failure.pending);
        return Err(EditFailure::negative(
            hirsel_envelope::RefusalCode::PartialPublication,
            &failure.detail,
        )
        .into());
    }
    receipt.apply(&paths, &[]);
    Ok(Attempt::Complete)
}
