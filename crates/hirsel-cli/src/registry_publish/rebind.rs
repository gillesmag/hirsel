use super::{Failure, auth, decimal, now, wire};
use hirsel_cli_args::{RegistryRebindOption, Request};
use hirsel_pkg::package_store::PackageStore;
use serde_json::json;

pub(crate) fn run(request: Request<RegistryRebindOption>) -> Result<(), Failure> {
    let scope = request
        .positional
        .as_deref()
        .ok_or("registry rebind requires SCOPE")?;
    let (mut subjects, mut generation, mut key, mut workload, mut token_command) =
        (None, None, None, None, None);
    for option in request.options {
        match option {
            RegistryRebindOption::RebindSubjects(value) => subjects = Some(value),
            RegistryRebindOption::RebindGeneration(value) => generation = Some(value),
            RegistryRebindOption::PublishKey(value) => key = Some(value),
            RegistryRebindOption::PublishWorkload(value) => workload = Some(value),
            RegistryRebindOption::PublishTokenCommand(value) => token_command = Some(value),
        }
    }
    let pin = auth::generation_pin(generation.as_deref(), false)?;
    let path = subjects.ok_or("registry rebind requires --subjects FILE")?;
    let subjects = auth::rebind_subjects(&path)?;
    let store = PackageStore::new(None)?;
    let client = store.registry_scope(scope)?;
    let origin = client.route().origin().to_string();
    let head = now()
        .and_then(|time| client.release_checkpoint(time))
        .map_err(|error| -> Failure { error })?;
    let current = client
        .scope_binding(&head, scope)
        .map_err(|error| -> Failure { error })?
        .map(|binding| binding.generation)
        .ok_or_else(|| -> Failure {
            format!("{scope}: scope is not enrolled in the verified release log").into()
        })?;
    let generation = auth::check_generation_pin(pin, current, scope)?;
    let authorizer = auth::Authorizer::load(key, workload, token_command)?;
    let metadata = authorizer.metadata(
        auth::Intent {
            origin: &origin,
            action: "scope-rebind",
            scope,
            generation,
            root: None,
            body: json!(subjects),
        },
        Vec::new(),
        Vec::new(),
    )?;
    let digest = auth::intent_digest(&serde_json::to_vec(&metadata[0])?);
    let receipt = wire::submit(&store, &client, None, &metadata, None)?;
    let head = receipt.covering_head(&client)?;
    let row = client
        .release_entry(&head, receipt.index)
        .map_err(|error| -> Failure { error })?;
    let intent = &metadata[0];
    let included = matches!(
        row.as_array().map(Vec::as_slice),
        Some([tag, logged_scope, old_generation, new_subjects, time, evidence])
            if *tag == intent[2] && *logged_scope == intent[3] && *old_generation == intent[4]
                && *new_subjects == intent[6] && time.as_str().and_then(decimal).is_some()
                && matches!(
                    evidence.as_array().map(Vec::as_slice),
                    Some([subject, intent_digest, _, _])
                        if *subject == authorizer.subject && *intent_digest == digest
                )
    );
    if !included {
        return Err(format!(
            "{origin}: registry receipt does not include the requested scope rebind"
        )
        .into());
    }
    println!("{}", receipt.json());
    Ok(())
}
