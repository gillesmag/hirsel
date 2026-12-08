use crate::{
    launcher::objects::Records, operator_cli::recording_assembly,
    owner_publications::OwnerPublications,
};
use hirsel_cli_args::ReplayExport;
use hirsel_core_driver::AssemblyRecord;
use hirsel_core_driver::code_admission::{
    AdmissionError, AdmissionLimits, Limit,
    incident::{check_record, recipe_limits, recording_image, recording_limits, verify},
    publication_bundle_limit as frame_limit,
};
use hirsel_core_ids::ContentHash;
use std::{
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Stdio,
};
type Error = Box<dyn std::error::Error>;
/// An incident root and its opaque Store reference. The reference grants no access by itself.
#[derive(Clone, Debug)]
pub struct RetainedIncident {
    pub incident: ContentHash,
    pub hold: Vec<u8>,
}

fn take_file(mut file: File, room: u64) -> Result<Vec<u8>, Error> {
    let raw_len = file.metadata()?.len();
    let len = usize::try_from(raw_len)
        .ok()
        .filter(|&len| len as u64 <= room)
        .ok_or_else(|| {
            AdmissionError::limit_with(
                Limit::ObjectBytes,
                hirsel_core_driver::code_admission::LimitContext {
                    used: Some(raw_len),
                    limit: Some(room),
                    ..Default::default()
                },
            )
        })?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| {
        AdmissionError::limit_with(
            Limit::ObjectBytes,
            hirsel_core_driver::code_admission::LimitContext {
                used: Some(raw_len),
                limit: Some(room),
                ..Default::default()
            },
        )
    })?;
    bytes.resize(len, 0);
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(AdmissionError::Malformed("incident file changed while reading").into());
    }
    Ok(bytes)
}

impl OwnerPublications {
    /// Retain a completed recording while its launcher pin can still be resolved.
    /// The caller supplies the tape from that explicit start and its host state.
    pub fn retain_incident(
        &self,
        state: &Path,
        tape: &Path,
        limits: &AdmissionLimits,
        _create_store: bool,
    ) -> Result<RetainedIncident, Error> {
        let initial = recording_limits(limits)?;
        let tape = take_file(File::open(tape)?, initial.object_bytes)?;
        let (tape_id, recorded_image) = recording_image(&tape, limits)?;
        let assembly = recording_assembly(state, tape_id)?;
        let objects = Records::read_only(&state.join("objects"))?;
        let record = objects.assembly(assembly)?;
        let remaining = recipe_limits(&initial, [tape.len()])?;
        let image = take_file(
            File::open(objects.image_path(record.digest))?,
            remaining.object_bytes,
        )?;
        check_record(&record, recorded_image, &image)?;
        Err(AdmissionError::Unsupported("incident retention").into())
    }

    /// Acquire the complete incident under its Store hold for transfer to an authorized host.
    pub fn export_incident(
        &self,
        held: &RetainedIncident,
        limits: &AdmissionLimits,
    ) -> Result<Vec<u8>, Error> {
        self.export_hold(&held.hold, frame_limit(limits)?)
    }

    /// Validate and retain an incident in this Store. The receiving owner approves the
    /// recording assembly under local native trust before the Store can acknowledge it.
    pub fn import_incident(
        &self,
        incident: ContentHash,
        bundle: &[u8],
        limits: &AdmissionLimits,
        _create_store: bool,
        authorize_image: impl FnOnce(&AssemblyRecord) -> bool,
    ) -> Result<RetainedIncident, Error> {
        let verified = verify(self.compiler, incident, bundle, limits)?;
        authorize(&verified.assembly, authorize_image)?;
        Err(AdmissionError::Unsupported("incident retention").into())
    }

    /// Replay from an acquired hold. The receiving owner authorizes this image to run.
    /// On success the exact recording reader sealed the run.
    pub fn replay_incident(
        &self,
        held: &RetainedIncident,
        limits: &AdmissionLimits,
        authorize_image: impl FnOnce(&AssemblyRecord) -> bool,
        outputs: Option<&ReplayExport>,
    ) -> Result<(), Error> {
        let bundle = self.export_incident(held, limits)?;
        let verified = verify(self.compiler, held.incident, &bundle, limits)?;
        authorize(&verified.assembly, authorize_image)?;
        let stage = tempfile::tempdir()?;
        let image = stage.path().join("recording-image");
        let tape = stage.path().join("incident.tape");
        fs::write(&image, verified.image)?;
        fs::set_permissions(&image, fs::Permissions::from_mode(0o500))?;
        fs::write(&tape, verified.tape)?;
        let status = crate::tape_cli::outputs::execute(
            crate::child_env::command(&image, crate::child_env::Kind::Inspection)
                .args(["--hirsel-replay-recording", "same"])
                .arg(&tape)
                .current_dir(stage.path())
                .stdin(Stdio::null()),
            outputs,
        )?;
        if !status.success() {
            return Err(io::Error::other(format!("incident replay refused ({status})")).into());
        }
        Ok(())
    }

    pub fn release_incident(&self, held: &RetainedIncident) -> Result<(), Error> {
        self.release_hold(&held.hold)
    }
}

fn authorize(
    assembly: &AssemblyRecord,
    authorize_image: impl FnOnce(&AssemblyRecord) -> bool,
) -> io::Result<()> {
    if !authorize_image(assembly) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "recording image authority denied",
        ));
    }
    Ok(())
}
