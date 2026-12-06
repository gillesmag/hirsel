//! Effective admission and operator bounds published for local clients.
use crate::launch_settings::{self as settings, Assignments, HostPolicy, Number};
use hirsel_config_schema::host_v1::AdmissionSettings;
use hirsel_core_driver::code_admission::{AdmissionLimits, limits::DECODER_NESTING};
use std::io::{self, Write};
use std::path::Path;

pub(super) const ENVELOPE_FILE: &str = "admission";

pub(crate) fn launcher_envelope(
    cli: &mut Assignments,
    file: Option<&AdmissionSettings>,
) -> Result<AdmissionLimits, String> {
    let mut number = |field: Number, value| {
        let n = settings::merge(field.key, cli.number(field)?, value)?
            .unwrap_or_else(|| field.default.expect("admission default"));
        field.check(n)
    };
    let closure_objects = number(
        settings::ADMISSION_CLOSURE,
        file.and_then(|f| f.closure_objects),
    )? as usize;
    Ok(AdmissionLimits {
        recipe_bytes: number(
            settings::ADMISSION_RECIPE,
            file.and_then(|f| f.recipe_bytes),
        )? as usize,
        closure_objects,
        object_bytes: number(
            settings::ADMISSION_OBJECT,
            file.and_then(|f| f.object_bytes),
        )?,
        decoded_bytes: number(
            settings::ADMISSION_DECODED,
            file.and_then(|f| f.decoded_bytes),
        )? as usize,
        members: number(settings::ADMISSION_MEMBERS, file.and_then(|f| f.members))? as usize,
        edges: number(settings::ADMISSION_EDGES, file.and_then(|f| f.edges))? as usize,
        nesting: DECODER_NESTING,
        outstanding: closure_objects,
        timeout: None,
    })
}

// Publishers read precisely these effective settings from the launcher's atomic
// publication. Missing or extra fields refuse a damaged or unsupported file.
const FIELDS: [Number; 9] = [
    settings::ADMISSION_RECIPE,
    settings::ADMISSION_CLOSURE,
    settings::ADMISSION_OBJECT,
    settings::ADMISSION_DECODED,
    settings::ADMISSION_MEMBERS,
    settings::ADMISSION_EDGES,
    settings::SOURCE_BYTES,
    settings::MANIFEST_BYTES,
    settings::REPLY_BYTES,
];

pub(crate) fn write_envelope(
    state: &Path,
    limits: &AdmissionLimits,
    policy: HostPolicy,
) -> io::Result<()> {
    let values = [
        limits.recipe_bytes as u64,
        limits.closure_objects as u64,
        limits.object_bytes,
        limits.decoded_bytes as u64,
        limits.members as u64,
        limits.edges as u64,
        policy.source_bytes,
        policy.manifest_bytes,
        policy.reply_bytes,
    ];
    let mut file = tempfile::NamedTempFile::new_in(state)?;
    for (field, n) in FIELDS.iter().zip(values) {
        writeln!(file, "{}={n}", field.key)?;
    }
    let (_, staged) = file.into_parts();
    hirsel_host_tools::durable_publish(&staged, &state.join(ENVELOPE_FILE))?;
    staged.keep()?;
    Ok(())
}

pub(crate) fn read_envelope(state: &Path) -> io::Result<(AdmissionLimits, HostPolicy)> {
    crate::operator::check_state(state)?;
    let document = std::fs::read_to_string(state.join(ENVELOPE_FILE))?;
    let read = || -> Result<_, String> {
        let mut settings = Assignments::default();
        let mut lines = document.lines();
        for field in FIELDS {
            let line = lines
                .next()
                .ok_or_else(|| format!("missing {}", field.key))?;
            if line.split_once('=').map(|(key, _)| key) != Some(field.key) {
                return Err(format!("expected {}", field.key));
            }
            settings.insert(line)?;
        }
        if lines.next().is_some() {
            return Err("unsupported published admission envelope".into());
        }
        let limits = launcher_envelope(&mut settings, None)?;
        let policy = HostPolicy::resolve(&mut settings, None)?;
        Ok((limits, policy))
    };
    read().map_err(|why| io::Error::new(io::ErrorKind::InvalidData, why))
}
