//! The launch section a build writes; `hirsel-launch` reads it.
use super::*;
use hirsel_core_layout::ObjectFormat;
use hirsel_launch::{ELF_SECTION, MACHO_SEGMENT_SECTION, Services};

impl Plan<'_> {
    /// Only these capability kinds use the standalone output-stream startup.
    /// Both grants and requirements matter: an unbound requirement must still
    /// take the normal launcher-service refusal path.
    pub(super) fn output_streams_only(&self) -> bool {
        use hirsel_core_ids::launch::GrantKind::{Args, Stderr, Stdout};
        self.net_rules.is_empty()
            && self.unix_roots.is_empty()
            && self
                .parameters
                .iter()
                .all(|param| matches!(param.kind(), Args | Stdout | Stderr))
    }

    pub(super) fn designates_compiler(&self) -> bool {
        self.replay.is_none() && designates_compiler(self.parameters)
    }
}

/// What a launch of `plan` needs from its launcher, as a linked image's launch section
/// records it.
pub fn services(plan: &hirsel_core_net::LaunchPlan) -> Services {
    Services {
        resolver: super::resolver::from_grants(&plan.net_rules, plan.cred_grants().flatten()),
        compiler: designates_compiler(&plan.parameters),
        places: places(&plan.parameters),
    }
}

/// Only the direct service build can claim the reload input. Grant labels and
/// a program argument alone must never change another image's HUP disposition.
pub(super) fn front_reload_stdin(
    identity: &str,
    launch: &hirsel_core_net::LaunchPlan,
    options: &NativeOptions,
) -> bool {
    use hirsel_core_ids::launch::GrantKind;
    use hirsel_core_net::{GrantRule, UnixDirection};
    if identity != "hirsel.ai/front@1/main/main"
        || !options.standalone
        || options.output_kind != hirsel_core_layout::OutputKind::Executable
        || options.replay.is_some()
        || !targets_linux(&options.target)
    {
        return false;
    }
    let granted = |kind: GrantKind, name: Option<&str>| {
        launch
            .parameters
            .iter()
            .any(|p| p.kind() == kind && p.is_granted() && name.is_none_or(|name| p.name == name))
    };
    granted(GrantKind::Stdin, Some("reload_wake")) && granted(GrantKind::Process, None) && granted(GrantKind::Net, None)
        && launch.net_rules.iter().any(|rule| matches!(rule, GrantRule::Unix(rule)
            if rule.direction == UnixDirection::Listen && rule.endpoint() == Some(("control", "reload.sock"))))
}

/// The reload input follows the target table, never a host `cfg`.
fn targets_linux(triple: &str) -> bool {
    match Target::from_triple(triple) {
        Some(target) => match target.os() {
            hirsel_core_layout::Os::Linux => true,
            hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => false,
        },
        None => false,
    }
}

fn designates_compiler(parameters: &[hirsel_core_net::LaunchParameter]) -> bool {
    use hirsel_core_ids::launch::GrantKind;
    parameters
        .iter()
        .any(|requirement| requirement.kind() == GrantKind::Compiler && requirement.is_granted())
}

/// With a `Places` or `places.Seed` parameter, which the `places` stream serves, each
/// `Places` parameter's position and name.
fn places(parameters: &[hirsel_core_net::LaunchParameter]) -> Option<hirsel_launch::PlacesService> {
    use hirsel_core_ids::launch::GrantKind;
    parameters
        .iter()
        .any(|requirement| matches!(requirement.kind(), GrantKind::Places | GrantKind::Seed))
        .then(|| hirsel_launch::PlacesService {
            seed: parameters
                .iter()
                .any(|p| p.kind() == GrantKind::Seed && p.is_granted()),
            called: (0u64..)
                .zip(parameters)
                .filter(|(_, param)| {
                    matches!(
                        param.binding,
                        hirsel_core_net::LaunchBinding::DelegatedPlaces(_)
                    )
                })
                .map(|(position, param)| (position, param.name.clone()))
                .collect(),
            params: (0u64..)
                .zip(parameters)
                .filter(|(_, requirement)| {
                    matches!(requirement.binding, hirsel_core_net::LaunchBinding::Places)
                })
                .map(|(position, requirement)| (position, requirement.name.clone()))
                .collect(),
        })
}

pub(super) fn emit(
    object: &mut ObjectModule,
    format: ObjectFormat,
    plan: &Plan<'_>,
) -> Result<DataId> {
    let word = object.declare_anonymous_data(false, false).map_err(error)?;
    let mut data = DataDescription::new();
    let word_value = if plan.place {
        match plan.place_allowance {
            Some(bytes) => bytes
                .checked_add(1)
                .ok_or_else(|| error("place.n_place overflows the launch word"))?,
            None => 1,
        }
    } else {
        0
    };
    let mut bytes = word_value.to_le_bytes().to_vec();
    if plan.replay.is_none() {
        let ceiling = crate::native_entry::resolver::from_grants(
            plan.net_rules,
            hirsel_core_net::bound_cred_grants(plan.parameters).flatten(),
        );
        let services = Services {
            resolver: ceiling,
            compiler: plan.designates_compiler(),
            places: places(plan.parameters),
        };
        if services.compiler || services.needs_places() || services.resolver.needed() {
            serde_json::to_writer(&mut bytes, &services).map_err(error)?;
        }
    }
    data.define(bytes.into_boxed_slice());
    data.set_align(8);
    data.set_custom_section(match format {
        ObjectFormat::Elf => ELF_SECTION,
        ObjectFormat::MachO => MACHO_SEGMENT_SECTION,
    });
    object.define_data(word, &data).map_err(error)?;
    Ok(word)
}
