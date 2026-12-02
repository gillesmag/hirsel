//! The host's admission envelope, advertised after operator and catalog authentication.
use crate::launch_settings::{self as settings, HostPolicy};
use crate::operator::Bounds;
use hirsel_core_driver::code_admission::{AdmissionLimits, limits::DECODER_NESTING};
use std::{io, path::Path};

pub(crate) fn to_wire(
    limits: &AdmissionLimits,
    policy: HostPolicy,
    state: &Path,
) -> io::Result<Bounds> {
    let state = state
        .to_str()
        .ok_or_else(|| io::Error::other("non-UTF-8 host state path"))?;
    Ok(Bounds {
        recipe_bytes: limits.recipe_bytes as u64,
        closure_objects: limits.closure_objects as u64,
        object_bytes: limits.object_bytes,
        decoded_bytes: limits.decoded_bytes as u64,
        members: limits.members as u64,
        edges: limits.edges as u64,
        source_bytes: policy.source_bytes,
        manifest_bytes: policy.manifest_bytes,
        reply_bytes: policy.reply_bytes,
        state: state.into(),
        target: hirsel_core_driver::host::HOST_TARGET.triple().into(),
    })
}

impl Bounds {
    pub(crate) fn validate(&self) -> Result<(), String> {
        settings::REPLY_BYTES.check(self.reply_bytes)?;
        settings::SOURCE_BYTES.check(self.source_bytes)?;
        settings::MANIFEST_BYTES.check(self.manifest_bytes)?;
        if !Path::new(&self.state).is_absolute()
            || self.state.contains('\0')
            || self.target.is_empty()
        {
            return Err("invalid host deployment coordinates".into());
        }
        if self.source_bytes + self.manifest_bytes > crate::operator::MAX_FRAME as u64 {
            return Err("source and manifest bounds exceed the operator frame".into());
        }
        self.admission()?;
        Ok(())
    }

    pub(crate) fn admission(&self) -> Result<AdmissionLimits, String> {
        let size = |setting: settings::Number, value| {
            usize::try_from(setting.check(value)?)
                .map_err(|_| format!("{} exceeds address space", setting.key))
        };
        let closure_objects = size(settings::ADMISSION_CLOSURE, self.closure_objects)?;
        Ok(AdmissionLimits {
            recipe_bytes: size(settings::ADMISSION_RECIPE, self.recipe_bytes)?,
            closure_objects,
            object_bytes: settings::ADMISSION_OBJECT.check(self.object_bytes)?,
            decoded_bytes: size(settings::ADMISSION_DECODED, self.decoded_bytes)?,
            members: size(settings::ADMISSION_MEMBERS, self.members)?,
            edges: size(settings::ADMISSION_EDGES, self.edges)?,
            nesting: DECODER_NESTING,
            outstanding: closure_objects,
            timeout: None,
        })
    }
}
