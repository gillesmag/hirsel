//! The launch section a build writes; `hirsel-launch` reads it.
use super::*;
use hirsel_core_layout::ObjectFormat;
use hirsel_launch::{ELF_SECTION, MACHO_SEGMENT_SECTION, Services};

impl Plan<'_> {
    pub(super) fn designates_compiler(&self) -> bool {
        let compiler_kind = grant_kind("Compiler").unwrap();
        self.replay.is_none()
            && self.grant_mask & (1 << compiler_kind) != 0
            && self
                .parameters
                .iter()
                .any(|requirement| requirement.kind == compiler_kind)
    }

    /// With a `Places` or `places.Seed` parameter, which the `places` stream serves, each
    /// `Places` parameter's position and name.
    pub(super) fn places(&self) -> Option<Vec<(u64, String)>> {
        let places = grant_kind("Places").unwrap();
        let kinds = [places, grant_kind("Seed").unwrap()];
        self.parameters
            .iter()
            .any(|requirement| kinds.contains(&requirement.kind))
            .then(|| {
                (0u64..)
                    .zip(self.parameters)
                    .filter(|(_, requirement)| requirement.kind == places)
                    .map(|(position, requirement)| (position, requirement.name.clone()))
                    .collect()
            })
    }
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
            plan.cred_grants.iter().flatten(),
        );
        let services = Services {
            resolver: ceiling,
            compiler: plan.designates_compiler(),
            places: plan.places(),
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
