//! The host-declared admission envelope (launch.md "Starting the host").
use hirsel_core_driver::code_admission::AdmissionLimits;
use hirsel_core_driver::code_admission::limits::{DECODER_NESTING, control_limits};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The state file in which a running launcher publishes its admission envelope for
/// attested publishers.
pub(super) const ENVELOPE_FILE: &str = "admission";

use crate::launch_settings::HostPolicy;
use hirsel_config_schema::host_v1::Host;

fn parse_envelope(text: &str) -> Result<(AdmissionLimits, Option<Host>), String> {
    use hirsel_config_schema::{Config, host_v1::Admission};
    let v = Admission::read(text.as_bytes(), Default::default()).map_err(|e| e.to_string())?;
    use hirsel_config_schema::launch::{
        ADMISSION_CLOSURE, ADMISSION_DECODED, ADMISSION_EDGES, ADMISSION_MEMBERS, ADMISSION_OBJECT,
        ADMISSION_RECIPE, Number,
    };
    let size = |setting: Number, value: u64| {
        let n = setting.check(value)?;
        usize::try_from(n).map_err(|_| format!("{}: {n} is not addressable", setting.key))
    };
    let closure_objects = size(ADMISSION_CLOSURE, v.closure_objects)?;
    Ok((
        AdmissionLimits {
            recipe_bytes: size(ADMISSION_RECIPE, v.recipe_bytes)?,
            closure_objects,
            object_bytes: ADMISSION_OBJECT.check(v.object_bytes)?,
            decoded_bytes: size(ADMISSION_DECODED, v.decoded_bytes)?,
            members: size(ADMISSION_MEMBERS, v.members)?,
            edges: size(ADMISSION_EDGES, v.edges)?,
            nesting: DECODER_NESTING,
            outstanding: closure_objects,
            timeout: None,
        },
        v.host,
    ))
}

pub(crate) fn envelope_text(limits: &AdmissionLimits, policy: HostPolicy) -> String {
    format!(
        "host_v1.Admission(recipe_bytes: {}, closure_objects: {}, object_bytes: {}, decoded_bytes: {}, members: {}, edges: {}, host: Some(Host(operator: Some(OperatorSettings(source_bytes: Some({}), manifest_bytes: Some({}), reply_bytes: Some({}))))))\n",
        limits.recipe_bytes,
        limits.closure_objects,
        limits.object_bytes,
        limits.decoded_bytes,
        limits.members,
        limits.edges,
        policy.source_bytes,
        policy.manifest_bytes,
        policy.reply_bytes
    )
}

pub(crate) fn write_envelope(
    state: &Path,
    limits: &AdmissionLimits,
    policy: HostPolicy,
) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(state)?;
    file.write_all(envelope_text(limits, policy).as_bytes())?;
    file.persist(state.join(ENVELOPE_FILE))?;
    Ok(())
}

pub(crate) fn read_envelope(state: &Path) -> io::Result<(AdmissionLimits, HostPolicy)> {
    crate::operator::check_state(state)?;
    let path = state.join(ENVELOPE_FILE);
    let text = fs::read_to_string(&path)?;
    parse_envelope(&text)
        .and_then(|(limits, file)| {
            let policy = HostPolicy::resolve(&mut Default::default(), file.as_ref())?;
            Ok((limits, policy))
        })
        .map_err(|why| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {why}", path.display()),
            )
        })
}

/// The envelope for this launcher invocation. A launcher with the platform host requires
/// the operator's explicit file. A control-only launcher keeps the fixture bounds.
pub(crate) fn launcher_envelope(
    production: bool,
    file: Option<PathBuf>,
) -> Result<(AdmissionLimits, Option<Host>), Box<dyn std::error::Error>> {
    if !production {
        if file.is_some() {
            return Err("--admission requires --operator-listen".into());
        }
        return Ok((control_limits(), None));
    }
    let file = file.ok_or("--admission FILE is required with a platform host")?;
    let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    parse_envelope(&text).map_err(|why| format!("{}: {why}", file.display()).into())
}
