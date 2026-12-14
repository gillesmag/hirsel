//! The authority a recipe's grants give, as lines two recipes can be diffed by,
//! and the refusals of an entry's grants that do not match its parameters.
use super::selection;
use super::{EntryParameter, NativeOptions, NativeStop};
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ir::release_recipe::{GrantBinding, Recipe};
use hirsel_pkg::grant::{GRANT_NAMES, kind};
use std::collections::BTreeSet;

/// The authority bound to one named parameter of a recipe's Serve entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryBinding {
    pub kind: GrantKind,
    pub slot: u32,
    pub param: String,
    pub values: Vec<String>,
    pub policy: Option<ContentHash>,
    pub hub: Option<hirsel_core_ir::normal::HubSchemas>,
}

pub(super) fn entry_bindings(
    recipe: &Recipe,
    parameters: &[EntryParameter],
) -> Result<Vec<EntryBinding>, String> {
    let grants = &recipe.launch.grants;
    if parameters.len() != grants.len() {
        return Err("grant bindings do not match Serve parameters".into());
    }
    let mut bindings = Vec::new();
    for (slot, (grant, parameter)) in grants.iter().zip(parameters).enumerate() {
        let kind = if parameter.foreign_interface().is_some() {
            Some(GrantKind::Foreign as u8)
        } else {
            hirsel_pkg::grant::kind_of_type(&parameter.ty)
        };
        if grant.ordinal as usize != slot || kind != Some(grant.kind as u8) {
            return Err(format!(
                "invalid recipe binding for parameter {}",
                parameter.name
            ));
        }
        if grant.kind == GrantKind::ChildCall
            && (!matches!(grant.values.as_slice(), [class,entry] if !class.is_empty() && hirsel_core_ids::launch::valid_hub_entry(entry))
                || parameter.hub.is_none()
                || grant.policy.is_some()
                || grant.archive.is_some())
        {
            return Err(format!(
                "invalid ChildCall binding for parameter {}",
                parameter.name
            ));
        }
        if grant.kind == GrantKind::Hub
            && (!matches!(grant.values.as_slice(), [] | [_])
                || grant
                    .values
                    .first()
                    .is_some_and(|s| !hirsel_core_ids::launch::valid_hub_entry(s))
                || parameter.hub.is_none()
                || grant.policy.is_some()
                || grant.archive.is_some())
        {
            return Err(format!(
                "invalid Hub binding for parameter {}",
                parameter.name
            ));
        }
        // Host-installed Places and Seed parameters have no recipe values. Catalog
        // still needs their exact slots to authorize a child's request.
        if matches!(grant.kind, GrantKind::Places | GrantKind::Seed)
            || (grant.kind != GrantKind::Args && !grant.values.is_empty())
        {
            bindings.push(EntryBinding {
                kind: grant.kind,
                slot: grant.ordinal,
                param: parameter.name.clone(),
                values: grant.values.clone(),
                policy: grant.policy,
                hub: parameter.hub.clone(),
            });
        }
    }
    Ok(bindings)
}

pub(super) fn grant_name(kind: GrantKind) -> &'static str {
    GRANT_NAMES[kind as usize]
}

pub(super) fn directory_grant(slot: &str) -> String {
    use hirsel_core_ids::launch::{dir_display, read_only_grant_display};
    match read_only_grant_display(slot) {
        Some(grant) => grant,
        None if slot == hirsel_core_ids::launch::SIM_DIR_SLOT => "SimDir".to_owned(),
        None if slot == hirsel_core_ids::launch::SIM_FS_SLOT => "SimFs".to_owned(),
        None => format!("Dir={}", dir_display(slot)),
    }
}

/// One line per authority a recipe's grants give (launch.md "Publish and assemble"): each
/// value of a Dir, Net, Env or Foreign grant, a whole Exec, Secret or Cred binding with
/// its policy, and each other capability by name. Two recipes give the same authority
/// exactly when their sets are equal.
pub fn grant_units(recipe: &Recipe) -> BTreeSet<String> {
    let mut units = BTreeSet::new();
    for grant in &recipe.launch.grants {
        let name = grant_name(grant.kind);
        match grant.kind {
            GrantKind::Exec | GrantKind::Secret | GrantKind::Cred => {
                if grant.values.is_empty() {
                    continue;
                }
                let mut line = format!("{name}={}", grant.values.join(" "));
                if let Some(policy) = grant.policy {
                    line.push_str(&format!(" policy=sha256:{}", selection(policy)));
                }
                if grant.kind == GrantKind::Cred
                    && let [source, _] = grant.values.as_slice()
                    && let Ok(hirsel_core_net::CredSource::Sts(sts)) =
                        hirsel_core_net::CredSource::parse(source)
                    && sts.host.parse::<std::net::IpAddr>().is_err()
                {
                    line.push_str(&format!(" resolves={}", sts.host));
                }
                units.insert(line);
            }
            GrantKind::Dir => units.extend(grant.values.iter().map(|v| directory_grant(v))),
            GrantKind::Net | GrantKind::Env | GrantKind::Foreign | GrantKind::Loader => {
                units.extend(grant.values.iter().map(|v| format!("{name}={v}")));
            }
            GrantKind::ChildCall => {
                if let [class, entry] = grant.values.as_slice() {
                    units.insert(format!("ChildCall[{}]={class}/{entry}", grant.ordinal));
                }
            }
            GrantKind::Hub => units.extend(
                grant
                    .values
                    .iter()
                    .map(|entry| format!("Hub[{}]={entry}", grant.ordinal)),
            ),
            GrantKind::Cores => {
                units.extend(grant.values.iter().map(|v| format!("{name}={v}")));
            }
            // The program's own arguments, which every release reads.
            GrantKind::Args => {}
            _ => units.extend(grant.values.iter().cloned()),
        }
    }
    units
}

/// Drop the package grants that no parameter of an entry other than the package's own asks
/// for: each capability kind the entry never names, and each named grant whose parameter it
/// lacks. Exec and Foreign grants, which the invocation may add, are kept for
/// `refuse_unmatched_grants`, as are directory and Loader grants while the entry takes any.
pub fn keep_entry_grants(parameters: &[EntryParameter], options: &mut NativeOptions) {
    let mut counts = [0usize; GRANT_NAMES.len()];
    for tag in parameters
        .iter()
        .filter_map(|p| hirsel_pkg::grant::kind_of_type(&p.ty))
    {
        counts[usize::from(tag)] += 1;
    }
    let named = |name: &str, ty: &str| parameters.iter().any(|p| p.name == name && p.ty == ty);
    for (tag, count) in counts.iter().enumerate() {
        if *count == 0 {
            options.grant_mask &= !(1 << tag);
        }
    }
    let none = |kind: GrantKind| counts[kind as usize] == 0;
    if none(GrantKind::Dir) {
        options.directories.clear();
    }
    if none(GrantKind::Loader) {
        options.loader_pools.clear();
    }
    if none(GrantKind::Net) {
        options.net_rules.clear();
        options.unix_roots.clear();
    }
    if none(GrantKind::Env) {
        options.env_patterns = None;
    }
    if none(GrantKind::Cores) {
        options.cores = None;
    }
    options
        .hub_entries
        .retain(|name, _| named(name, "core@1/places/Hub"));
    options
        .delegated_places
        .retain(|name, _| named(name, "core@1/places/Places"));
    options
        .child_calls
        .retain(|slot, _| named(slot, "core@1/places/ChildCall"));
    options
        .secret_grants
        .retain(|grant| named(grant.parameter(), "core@1/core/Secret"));
    options
        .cred_grants
        .retain(|grant| named(grant.parameter(), "core@1/core/Cred"));
}

/// CAP-4: a grant with no matching parameter of the entry.
pub(crate) fn refuse_unmatched_grants(
    entry: &str,
    parameters: &[EntryParameter],
    options: &NativeOptions,
) -> Result<(), NativeStop> {
    if !options.child_calls.is_empty()
        || parameters.iter().any(|p| p.ty == "core@1/places/ChildCall")
    {
        let mut by_name = std::collections::BTreeMap::new();
        for param in parameters {
            if param.name.is_empty() || by_name.insert(&param.name, param).is_some() {
                return Err(NativeStop::Entry(format!(
                    "empty or duplicate parameter on {entry}"
                )));
            }
            if param.ty == "core@1/places/ChildCall"
                && !options.child_calls.contains_key(&param.name)
            {
                return Err(NativeStop::Entry(format!(
                    "ChildCall:{} requires a valued grant",
                    param.name
                )));
            }
        }
        for (slot, (class, entry_name)) in &options.child_calls {
            if !hirsel_core_ids::launch::valid_hub_entry(entry_name)
                || !by_name
                    .get(slot)
                    .is_some_and(|p| p.ty == "core@1/places/ChildCall" && p.hub.is_some())
                || !by_name
                    .get(class)
                    .is_some_and(|p| p.ty == "core@1/places/Places")
                || options.delegated_places.contains_key(class)
            {
                return Err(NativeStop::Entry(format!(
                    "ChildCall:{slot} requires a typed slot and manager Places parameter {class} on {entry}"
                )));
            }
        }
    }
    if options.grant_mask & (GrantKind::ChildCall.bit() | GrantKind::Hub.bit()) != 0 {
        return Err(NativeStop::Entry(
            "call slots cannot be granted by mask".into(),
        ));
    }
    let mut counts = [0usize; GRANT_NAMES.len()];
    for tag in parameters
        .iter()
        .filter_map(|p| hirsel_pkg::grant::kind_of_type(&p.ty))
    {
        counts[usize::from(tag)] += 1;
    }
    let unmatched = GRANT_NAMES
        .iter()
        .enumerate()
        .find(|&(tag, _)| options.grant_mask & (1 << tag) != 0 && counts[tag] == 0)
        .map(|(_, name)| format!("--grant {name}"));
    let unmatched = unmatched
        .or_else(|| {
            options
                .loader_pools
                .get(counts[GrantKind::Loader as usize])
                .map(|pool| format!("--grant Loader={pool}"))
        })
        .or_else(|| {
            options
                .directories
                .get(counts[GrantKind::Dir as usize])
                .map(|dir| {
                    use hirsel_core_ids::launch::{dir_display, read_only_dir_path};
                    match read_only_dir_path(dir) {
                        _ if dir == hirsel_core_ids::launch::SIM_DIR_SLOT => {
                            "--grant SimDir".to_owned()
                        }
                        _ if dir == hirsel_core_ids::launch::SIM_FS_SLOT => {
                            "--grant SimFs".to_owned()
                        }
                        Some(_) => format!("--grant {:?}", directory_grant(dir)),
                        None => format!("--dir {:?}", dir_display(dir)),
                    }
                })
        })
        .or_else(|| {
            options
                .exec_grants
                .get(counts[GrantKind::Exec as usize])
                .map(|grant| format!("--grant {}", grant.grant()))
        })
        .or_else(|| {
            options
                .foreign_grants
                .iter()
                .find(|interface| {
                    !parameters
                        .iter()
                        .any(|param| param.foreign_interface() == Some(interface.as_str()))
                })
                .map(|interface| format!("--grant Foreign={interface}"))
        })
        .or_else(|| {
            ((!options.net_rules.is_empty() || !options.unix_roots.is_empty())
                && counts[GrantKind::Net as usize] == 0)
                .then(|| "--grant Net".to_owned())
        })
        .or_else(|| {
            (options.env_patterns.is_some() && counts[GrantKind::Env as usize] == 0)
                .then(|| "--grant Env".to_owned())
        })
        .or_else(|| {
            (options.sim_providers.clock.is_some() && counts[GrantKind::Clock as usize] == 0)
                .then(|| "--grant SimClock".to_owned())
        })
        .or_else(|| {
            (options.sim_providers.random.is_some() && counts[GrantKind::Random as usize] == 0)
                .then(|| "--grant SimRandom".to_owned())
        })
        .or_else(|| {
            (options.sim_providers.telemetry.is_some()
                && counts[GrantKind::Telemetry as usize] == 0)
                .then(|| "--grant SimTelemetry".to_owned())
        })
        .or_else(|| {
            (options.sim_providers.net.is_some() && counts[GrantKind::Net as usize] == 0)
                .then(|| "--grant SimNet".to_owned())
        })
        .or_else(|| {
            (options.sim_providers.fs.is_some() && counts[GrantKind::Dir as usize] == 0)
                .then(|| "--grant SimFs".to_owned())
        })
        .or_else(|| {
            options
                .hub_entries
                .keys()
                .find(|name| {
                    parameters
                        .iter()
                        .filter(|p| {
                            p.name == **name && p.ty == "core@1/places/Hub" && p.hub.is_some()
                        })
                        .count()
                        != 1
                })
                .map(|name| format!("--grant Hub:{name}"))
        })
        .or_else(|| {
            options
                .delegated_places
                .keys()
                .find(|name| {
                    parameters
                        .iter()
                        .filter(|p| p.name == **name && p.ty == "core@1/places/Places")
                        .count()
                        != 1
                })
                .map(|name| format!("--grant Places:{name}"))
        })
        .or_else(|| {
            options
                .secret_grants
                .iter()
                .find(|grant| {
                    !parameters
                        .iter()
                        .any(|p| p.name == grant.parameter() && p.ty == "core@1/core/Secret")
                })
                .map(|grant| format!("--grant Secret:{}", grant.parameter()))
        })
        .or_else(|| {
            options
                .cred_grants
                .iter()
                .find(|grant| {
                    !parameters
                        .iter()
                        .any(|p| p.name == grant.parameter() && p.ty == "core@1/core/Cred")
                })
                .map(|grant| format!("--grant Cred:{}", grant.parameter()))
        });
    if let Some(grant) = unmatched {
        return Err(NativeStop::Entry(format!(
            "{grant} has no matching parameter of {entry}"
        )));
    }
    Ok(())
}

/// FFI-4: every `Foreign[I]` parameter whose interface the options do not
/// grant, one `not granted: Foreign[D]` line each, in parameter order; the
/// caller refuses the entry with them.
pub(crate) fn refuse_ungranted_foreign(
    parameters: &[EntryParameter],
    options: &NativeOptions,
) -> Result<(), NativeStop> {
    if options.replay.is_some() {
        return Ok(());
    }
    let mut lines: Vec<String> = Vec::new();
    for interface in parameters
        .iter()
        .filter_map(EntryParameter::foreign_interface)
    {
        let line = format!("not granted: Foreign[{interface}]");
        if !options.foreign_grants.contains(interface) && !lines.contains(&line) {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        Ok(())
    } else {
        Err(NativeStop::Entry(lines.join("\n")))
    }
}

/// A `Tls` or `TlsClient` launch grant rule as `hirsel` prints it.
fn tls_rule(kind: &str, rule: &hirsel_core_net::TlsRule) -> String {
    use hirsel_core_net::TlsTrust;
    let (first, last) = rule.ports();
    let trust = match rule.trust() {
        TlsTrust::System => "System".to_owned(),
        TlsTrust::Roots(hash) => format!(
            "Roots=sha256:{}",
            selection(hirsel_core_ids::ContentHash(hash))
        ),
        TlsTrust::Any => "Any".to_owned(),
    };
    format!("{kind} {} {first}-{last} {trust}", rule.pattern_text())
}

/// A launch grant rule as `hirsel` prints it.
pub fn net_rule(rule: &hirsel_core_net::GrantRule) -> String {
    use hirsel_core_net::{AddressFamily, GrantRule, Reach, RuleRow};
    match rule {
        GrantRule::Address(rule) => {
            let direction = rule.direction().word();
            let rule = RuleRow::from(*rule);
            let ip = if rule.family == AddressFamily::V4 as u8 {
                std::net::IpAddr::V4(std::net::Ipv4Addr::from(rule.lo as u32))
            } else {
                std::net::IpAddr::V6(std::net::Ipv6Addr::from(
                    (u128::from(rule.hi) << 64) | u128::from(rule.lo),
                ))
            };
            let reach = if rule.reach == Reach::Public as u8 {
                " public"
            } else {
                ""
            };
            format!(
                "{direction} {ip}/{} {}-{}{reach}",
                rule.bits, rule.first, rule.last
            )
        }
        GrantRule::Tls(rule) => tls_rule("Tls", rule),
        GrantRule::TlsClient(rule) => tls_rule("TlsClient", rule),
        GrantRule::Resolve(rule) => format!("Resolve {}", rule.pattern_text()),
        GrantRule::Unix(rule) => {
            let (root, path) = rule
                .endpoint()
                .expect("launch rule has a concrete endpoint");
            format!("{} {root} {path}", rule.direction.word())
        }
    }
}

/// An executable build must grant every entry parameter. Bindings follow
/// parameter order. `Args` is always present (CAP-4).
pub(super) fn refuse_ungranted(
    bindings: &[GrantBinding],
    parameters: &[EntryParameter],
) -> Result<(), NativeStop> {
    let mut lines = bindings
        .iter()
        .filter(|binding| binding.kind != GrantKind::Args && binding.values.is_empty())
        .map(|binding| {
            format!(
                "not granted: `{}`",
                parameters[binding.ordinal as usize].name
            )
        })
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return Ok(());
    }
    lines.push("Declare grants in hirsel.hcfg [program]. If the package declares no program grants, use --dir or --grant for grants available on the command line.".into());
    Err(NativeStop::Entry(lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::admission::Fixture;

    #[test]
    fn host_places_keep_their_serve_slots_without_recipe_values() {
        let mut fixture = Fixture::new("serve");
        let fields = [
            (GrantKind::Args, "core@1/core/Args", "args"),
            (GrantKind::Places, "core@1/places/Places", "items"),
            (GrantKind::Env, "core@1/core/Env", "env"),
            (GrantKind::Places, "core@1/places/Places", "sessions"),
            (GrantKind::Seed, "core@1/places/Seed", "tenant_seed"),
        ];
        fixture.recipe.launch.grants = fields
            .iter()
            .enumerate()
            .map(|(slot, &(kind, _, _))| GrantBinding {
                ordinal: slot as u32,
                kind,
                values: Vec::new(),
                archive: None,
                policy: None,
            })
            .collect();
        let parameters = fields.map(|(_, ty, name)| EntryParameter {
            hub: None,
            ty: ty.into(),
            name: name.into(),
        });
        let bindings = entry_bindings(&fixture.recipe, &parameters).unwrap();
        let named_slots: Vec<_> = bindings
            .iter()
            .map(|b| (b.kind, b.slot, b.param.as_str(), b.values.as_slice()))
            .collect();
        assert_eq!(
            named_slots,
            [
                (GrantKind::Places, 1, "items", [].as_slice()),
                (GrantKind::Places, 3, "sessions", [].as_slice()),
                (GrantKind::Seed, 4, "tenant_seed", [].as_slice()),
            ]
        );
    }
}
