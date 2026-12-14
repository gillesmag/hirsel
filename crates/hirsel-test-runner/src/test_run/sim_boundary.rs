use super::SEED_ENV;
use hirsel_core_driver::entry_binding::EntryDecl;
use hirsel_core_driver::native::EntryProvider;
use hirsel_core_driver::{CheckProduct, NativeStop, Reachable, native::NativeOptions};
use hirsel_core_ids::launch::{GrantKind, SIM_DIR_SLOT, SIM_FS_SLOT};
use hirsel_pkg::grant::{SimClock, SimFs, SimNet, SimRandom, SimTelemetry};

pub(crate) fn grant_parameters(decl: &EntryDecl, options: &mut NativeOptions) {
    let kind = hirsel_pkg::grant::kind_of_type;
    let named = |name: &str| hirsel_pkg::grant::kind(name).unwrap();
    let mut taken = 0u64;
    let mut directories = 0;
    let mut exec = 0;
    let mut loaders = 0;
    for parameter in &decl.parameters {
        if let Some(kind) = kind(&parameter.ty) {
            taken |= 1 << kind;
            directories += usize::from(kind == named("Dir"));
            exec += usize::from(kind == named("Exec"));
            loaders += usize::from(kind == named("Loader"));
        }
    }
    options.grant_mask &= taken;
    if taken & GrantKind::Cores.bit() == 0 {
        options.cores = None;
    }
    options.grant_mask |= taken & ((1 << named("Places")) | (1 << named("Seed")));
    options.directories.truncate(directories);
    options.limit_entry_grants(exec, loaders);
    if taken & (1 << named("Net")) == 0 {
        options.net_rules.clear();
        options.unix_roots.clear();
    }
    if taken & (1 << named("Env")) == 0 {
        options.env_patterns = None;
    }
    let mut bound = 0;
    let mut bind = |kind: &str| {
        let bit = taken & (1 << named(kind));
        bound |= bit;
        bit != 0
    };
    let sim = &mut options.sim_providers;
    sim.clock = sim.clock.filter(|_| bind("Clock"));
    sim.random = sim.random.filter(|_| bind("Random"));
    sim.telemetry = sim.telemetry.filter(|_| bind("Telemetry"));
    sim.net = sim.net.filter(|_| bind("Net"));
    sim.fs = sim.fs.filter(|_| bind("Dir"));
    options.grant_mask |= bound;
    let takes_named = |ty, name: &str| {
        decl.parameters
            .iter()
            .any(|p| kind(&p.ty) == Some(named(ty)) && p.name == name)
    };
    options
        .secret_grants
        .retain(|grant| takes_named("Secret", grant.parameter()));
    options
        .cred_grants
        .retain(|grant| takes_named("Cred", grant.parameter()));
    options.foreign_grants.retain(|interface| {
        decl.parameters
            .iter()
            .any(|param| param.foreign_interface() == Some(interface))
    });
    rebind_entry_providers(decl, options);
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct SimBoundaryCheck {
    pub host_nondeterministic: bool,
}

pub(super) fn apply_sim_world_grants(
    decl: &EntryDecl,
    options: &mut NativeOptions,
) -> Result<SimBoundaryCheck, NativeStop> {
    if !options.sim_providers.sim_world {
        return Ok(SimBoundaryCheck::default());
    }
    let allow_host_grants = options
        .sim_config
        .as_ref()
        .is_some_and(|cfg| cfg.allow_host_grants);

    let kind_of = hirsel_pkg::grant::kind_of_type;
    let mut host_grants: Vec<String> = Vec::new();

    let mut dir_index = 0usize;
    let mut promote_sim_fs = false;
    let mut bind_sim_net = false;

    for param in &decl.parameters {
        let Some(tag) = kind_of(&param.ty) else {
            continue;
        };
        let Some(kind) = GrantKind::from_tag(tag) else {
            continue;
        };
        match kind {
            GrantKind::Exec => {
                host_grants.push(format!("Exec parameter `{}`", param.name));
            }
            GrantKind::Process => {
                host_grants.push(format!("Process parameter `{}`", param.name));
            }
            GrantKind::Places | GrantKind::Hub | GrantKind::ChildCall => {
                host_grants.push(format!("{kind:?} parameter `{}`", param.name));
            }
            GrantKind::Clock => {
                let explicit_host_clock = options.grant_mask & GrantKind::Clock.bit() != 0
                    && options.sim_providers.clock.is_none();
                if explicit_host_clock {
                    host_grants.push(format!("HostClock parameter `{}`", param.name));
                } else if options.sim_providers.clock.is_none() {
                    options.sim_providers.clock = Some(SimClock::default());
                    options.grant_mask |= GrantKind::Clock.bit();
                }
            }
            GrantKind::Random => {
                let explicit_host_random = options.grant_mask & GrantKind::Random.bit() != 0
                    && options.sim_providers.random.is_none();
                if explicit_host_random {
                    host_grants.push(format!("HostRandom parameter `{}`", param.name));
                } else if options.sim_providers.random.is_none() {
                    options.sim_providers.random = Some(SimRandom);
                    options.grant_mask |= GrantKind::Random.bit();
                }
            }
            GrantKind::Telemetry => {
                let explicit_host_telemetry = options.grant_mask & GrantKind::Telemetry.bit() != 0
                    && options.sim_providers.telemetry.is_none();
                if explicit_host_telemetry {
                    host_grants.push(format!("HostTelemetry parameter `{}`", param.name));
                } else if options.sim_providers.telemetry.is_none() {
                    options.sim_providers.telemetry = Some(SimTelemetry);
                    options.grant_mask |= GrantKind::Telemetry.bit();
                }
            }
            GrantKind::Net => {
                let explicit_host_net = (!options.net_rules.is_empty()
                    || !options.unix_roots.is_empty())
                    && options.sim_providers.net.is_none();
                if explicit_host_net {
                    host_grants.push(format!("HostNet parameter `{}`", param.name));
                } else {
                    bind_sim_net = true;
                }
            }
            GrantKind::Dir => {
                let slot = options.directories.get(dir_index).map(String::as_str);
                dir_index += 1;
                match slot {
                    None | Some(SIM_DIR_SLOT) | Some(SIM_FS_SLOT) => {
                        promote_sim_fs = true;
                    }
                    Some(host_path) => {
                        host_grants.push(format!(
                            "HostDir parameter `{}` (`{}`)",
                            param.name,
                            hirsel_core_ids::launch::dir_display(host_path)
                        ));
                    }
                }
            }
            GrantKind::Env => {
                let non_seed_env = options.env_patterns.as_ref().is_some_and(|patterns| {
                    patterns
                        .text()
                        .split(',')
                        .any(|pattern| !pattern.is_empty() && pattern != SEED_ENV)
                });
                if non_seed_env {
                    host_grants.push(format!("HostEnv parameter `{}`", param.name));
                }
            }
            _ => {}
        }
    }

    if !host_grants.is_empty() && !allow_host_grants {
        return Err(NativeStop::Entry(format!(
            "SimHostGrant: `--sim` refuses non-simulated host grant(s): {}. Use simulated providers (SimClock, SimRandom, SimNet, SimFs, SimTelemetry) or pass --allow-host-grants (marks runs host-nondeterministic, uncached).",
            host_grants.join(", ")
        )));
    }

    if bind_sim_net {
        options.sim_providers.net = Some(SimNet);
        options.grant_mask |= GrantKind::Net.bit();
    }
    if promote_sim_fs {
        options.sim_providers.fs = Some(SimFs);
        // Remove synthetic SimDir/SimFs directory slots when bound as WorldSimFs so
        // OsProcess never opens or probes a host directory.
        options
            .directories
            .retain(|slot| slot != SIM_DIR_SLOT && slot != SIM_FS_SLOT);
    }

    rebind_entry_providers(decl, options);

    Ok(SimBoundaryCheck {
        host_nondeterministic: !host_grants.is_empty(),
    })
}

pub(super) fn rebind_entry_providers(decl: &EntryDecl, options: &mut NativeOptions) {
    let kind_of = hirsel_pkg::grant::kind_of_type;
    let sim = options.sim_providers;
    let mut directories = options.directories.iter();
    options.entry_providers = decl
        .parameters
        .iter()
        .map(|parameter| {
            let Some(tag) = kind_of(&parameter.ty) else {
                return EntryProvider::Host;
            };
            let Some(kind) = GrantKind::from_tag(tag) else {
                return EntryProvider::Host;
            };
            match kind {
                GrantKind::Clock => sim
                    .clock
                    .map_or(EntryProvider::Host, EntryProvider::sim_clock),
                GrantKind::Random => sim
                    .random
                    .map_or(EntryProvider::Host, |_| EntryProvider::sim_random()),
                GrantKind::Telemetry => sim
                    .telemetry
                    .map_or(EntryProvider::Host, |_| EntryProvider::sim_telemetry()),
                GrantKind::Net => sim
                    .net
                    .map_or(EntryProvider::Host, |_| EntryProvider::sim_net()),
                GrantKind::Dir => {
                    if sim.fs.is_some() {
                        EntryProvider::sim_fs()
                    } else if directories
                        .next()
                        .is_some_and(|slot| slot.as_str() == SIM_DIR_SLOT)
                    {
                        EntryProvider::sim_dir()
                    } else {
                        EntryProvider::Host
                    }
                }
                _ => EntryProvider::Host,
            }
        })
        .collect();
}

pub(super) fn check_sim_foreign(
    product: &CheckProduct,
    decl: &EntryDecl,
    reached: &Reachable<'_>,
    options: &NativeOptions,
) -> Result<(), NativeStop> {
    if !options.sim_providers.sim_world {
        return Ok(());
    }
    let mut native_foreign = Vec::new();
    for param in &decl.parameters {
        if let Some(interface) = param.foreign_interface()
            && !product.contains_foreign_module(interface)
        {
            native_foreign.push(interface.to_owned());
        }
    }
    for function in reached.native_foreign_functions(product) {
        let name = function.to_string();
        if !native_foreign.contains(&name) {
            native_foreign.push(name);
        }
    }
    if !native_foreign.is_empty() {
        return Err(NativeStop::Entry(format!(
            "SimForeign: `--sim` refuses native foreign call(s): {}. Only contained Wasm foreign modules are admitted under deterministic simulation.",
            native_foreign.join(", ")
        )));
    }
    Ok(())
}
