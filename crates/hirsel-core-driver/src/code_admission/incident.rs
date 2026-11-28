//! A retained incident has the recipe's exact closure and the three pinned recording objects.
use super::bundle::{
    bundle_key, frame_limit, publication_entries, read_members, verify_recipe_members,
};
use super::{
    AdmissionError, AdmissionLimits, Limit, NativeSemantics, ObjectKind, OwnerPublications,
};
use crate::launcher::objects::Records;
use crate::operator_cli::recording_assembly;
use crate::publication_closure::Key;
use crate::{AssemblyRecord, ContentHash};
use hirsel_tape_format::{Index, KIND_RUN, ReadError, Stop};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

const INCIDENT: u8 = 7;
const ASSEMBLY: u8 = 8;
const IMAGE: u8 = 9;
const TAPE: u8 = 10;
const INCIDENT_MEMBERS: usize = 4;

type Error = Box<dyn std::error::Error>;

/// An incident root and its opaque Store reference. The reference grants no access by itself.
#[derive(Clone, Debug)]
pub struct RetainedIncident {
    pub incident: ContentHash,
    pub hold: Vec<u8>,
}

fn key(kind: u8, hash: ContentHash) -> Key {
    Key {
        kind,
        digest: hash.0,
    }
}

fn identity(root: &[u8]) -> ContentHash {
    ContentHash::of_parts("hirsel.retained-incident.v1", [root])
}

fn sha256(bytes: &[u8]) -> ContentHash {
    ContentHash(crate::package_content::archive_digest(bytes))
}

fn recipe_limits(
    limits: &AdmissionLimits,
    bytes: impl IntoIterator<Item = usize>,
) -> Result<AdmissionLimits, AdmissionError> {
    let object_bytes = bytes
        .into_iter()
        .try_fold(limits.object_bytes, |remaining, len| {
            remaining.checked_sub(len as u64)
        })
        .ok_or(AdmissionError::Limit(Limit::ObjectBytes))?;
    Ok(AdmissionLimits {
        object_bytes,
        ..*limits
    })
}

fn take_file(mut file: File, room: u64) -> Result<Vec<u8>, Error> {
    let len = usize::try_from(file.metadata()?.len())
        .ok()
        .filter(|&len| len as u64 <= room)
        .ok_or(AdmissionError::Limit(Limit::ObjectBytes))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| AdmissionError::Limit(Limit::ObjectBytes))?;
    bytes.resize(len, 0);
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(AdmissionError::Malformed("incident file changed while reading").into());
    }
    Ok(bytes)
}

fn recording(
    tape: &[u8],
    decoded: &hirsel_core_ir::decode::Debit<'_>,
) -> Result<([u8; 16], ContentHash), AdmissionError> {
    // Each positioned read can add at most one index row and its parent-walk bookkeeping.
    // The tape reader keeps one block buffer during the scan.
    let scratch = decoded.scratch();
    super::charge_rows::<u8>(
        &scratch,
        tape.len().min(hirsel_tape_format::MAX_LEN)
            + hirsel_tape_format::BLOCK_HEAD
            + hirsel_tape_format::BLOCK_CHECK,
    )?;
    let (index, header) = Index::open(|offset, out: &mut [u8]| {
        let bytes = tape.get(offset as usize..).unwrap_or_default();
        if !bytes.is_empty() {
            super::charge_rows::<usize>(&scratch, 32)?;
        }
        let len = out.len().min(bytes.len());
        out[..len].copy_from_slice(&bytes[..len]);
        Ok(len)
    })
    .map_err(|error| match error {
        ReadError::Source(error) => error,
        ReadError::Format(Stop::UnsupportedFormat(_)) => {
            AdmissionError::Unsupported("incident tape format")
        }
        ReadError::Format(_) => AdmissionError::Malformed("incident tape"),
    })?;
    if header.kind != KIND_RUN || !index.is_complete() {
        return Err(AdmissionError::Malformed(
            "incident requires a complete Run tape",
        ));
    }
    let (launch, _, _) = hirsel_tape_format::launch::read_launch(&header.arg, header.revision)
        .map_err(|_| AdmissionError::Malformed("incident launch snapshot"))?;
    let image = launch
        .digest()
        .try_into()
        .map(ContentHash)
        .map_err(|_| AdmissionError::Binding("tape has no pinned image"))?;
    Ok((header.tape_id, image))
}

fn check_record(
    record: &AssemblyRecord,
    recorded_image: ContentHash,
    image: &[u8],
) -> Result<(), AdmissionError> {
    if !record.recording {
        return Err(AdmissionError::Binding(
            "incident requires a recording assembly",
        ));
    }
    if recorded_image != record.digest {
        return Err(AdmissionError::Binding("recording build differs"));
    }
    super::check_hash(sha256(image), record.digest)
}

impl OwnerPublications {
    /// Retain a completed recording while its launcher pin can still be resolved.
    /// The caller supplies the tape from that explicit start and its host state.
    pub fn retain_incident(
        &self,
        state: &Path,
        tape: &Path,
        limits: &AdmissionLimits,
        create_store: bool,
    ) -> Result<RetainedIncident, Error> {
        let mut initial = recipe_limits(limits, [64, 97])?;
        initial.closure_objects = initial
            .closure_objects
            .checked_sub(INCIDENT_MEMBERS)
            .ok_or(AdmissionError::Limit(Limit::ClosureObjects))?;
        let tape = take_file(File::open(tape)?, initial.object_bytes)?;
        let budget = super::budget(limits, None);
        let (tape_id, recorded_image) = recording(&tape, &budget.debit())?;
        let assembly = recording_assembly(state, tape_id)?;
        let objects = Records::read_only(&state.join("objects"))?;
        let record = objects.assembly(assembly)?;
        let remaining = recipe_limits(&initial, [tape.len()])?;
        let image = take_file(
            File::open(objects.image_path(record.digest))?,
            remaining.object_bytes,
        )?;
        check_record(&record, recorded_image, &image)?;
        let limits = recipe_limits(&remaining, [image.len()])?;
        let code = crate::code_store::CodeStore::new(state.join("code"));
        let mut entries = publication_entries(&code, record.recipe, &limits, &NativeSemantics)?;
        let tape_hash = sha256(&tape);
        let mut root = Vec::from(record.identity.0);
        root.extend_from_slice(&tape_hash.0);
        let incident = identity(&root);
        let root_key = key(INCIDENT, incident);
        entries.extend([
            (root_key, root),
            (key(ASSEMBLY, record.identity), record.encode().to_vec()),
            (key(IMAGE, record.digest), image),
            (key(TAPE, tape_hash), tape),
        ]);
        let hold = self.retain(root_key, entries.len(), entries, create_store)?;
        Ok(RetainedIncident { incident, hold })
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
        create_store: bool,
        authorize_image: impl FnOnce(&AssemblyRecord) -> bool,
    ) -> Result<RetainedIncident, Error> {
        let verified = verify(incident, bundle, limits)?;
        authorize(&verified.assembly, authorize_image)?;
        let hold = self.retain(
            key(INCIDENT, incident),
            verified.entries.len(),
            verified.entries,
            create_store,
        )?;
        Ok(RetainedIncident { incident, hold })
    }

    /// Replay from an acquired hold. The receiving owner authorizes this image to run.
    /// On success the exact recording reader sealed the run.
    pub fn replay_incident(
        &self,
        held: &RetainedIncident,
        limits: &AdmissionLimits,
        authorize_image: impl FnOnce(&AssemblyRecord) -> bool,
        outputs: Option<&Path>,
    ) -> Result<(), Error> {
        let bundle = self.export_incident(held, limits)?;
        let verified = verify(held.incident, &bundle, limits)?;
        authorize(&verified.assembly, authorize_image)?;
        let stage = tempfile::tempdir()?;
        let image = stage.path().join("recording-image");
        let tape = stage.path().join("incident.tape");
        fs::write(&image, verified.image)?;
        fs::set_permissions(&image, fs::Permissions::from_mode(0o500))?;
        fs::write(&tape, verified.tape)?;
        let status = crate::tape_cli::outputs::execute(
            Command::new(&image)
                .args(["--hirsel-replay-recording", "same"])
                .arg(&tape)
                .current_dir(stage.path())
                .env_clear()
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

struct VerifiedIncident<'a> {
    assembly: AssemblyRecord,
    image: &'a [u8],
    tape: &'a [u8],
    entries: std::collections::BTreeMap<Key, &'a [u8]>,
}

fn verify<'a>(
    incident: ContentHash,
    bundle: &'a [u8],
    limits: &AdmissionLimits,
) -> Result<VerifiedIncident<'a>, AdmissionError> {
    let budget = super::budget(limits, None);
    let held = budget.debit();
    let root_key = key(INCIDENT, incident);
    let (root, mut entries) = read_members(
        bundle,
        root_key,
        limits,
        |kind| ObjectKind::from_code(kind).is_some() || (INCIDENT..=TAPE).contains(&kind),
        &held,
    )?;
    let [assembly_key, tape_key]: [[u8; 32]; 2] = root
        .as_chunks()
        .0
        .try_into()
        .ok()
        .filter(|_| root.len() == 64)
        .ok_or(AdmissionError::Malformed("incident root length"))?;
    super::check_hash(identity(root), incident)?;
    let assembly_key = key(ASSEMBLY, ContentHash(assembly_key));
    let tape_key = key(TAPE, ContentHash(tape_key));
    let mut take = |key: Key| {
        entries
            .remove(&key)
            .ok_or(AdmissionError::Missing(ContentHash(key.digest)))
    };
    let assembly_bytes = take(assembly_key)?;
    let assembly = AssemblyRecord::decode(
        ContentHash(assembly_key.digest),
        assembly_bytes
            .try_into()
            .map_err(|_| AdmissionError::Malformed("incident assembly length"))?,
    )
    .ok_or(AdmissionError::Malformed("incident assembly"))?;
    let image_key = key(IMAGE, assembly.digest);
    let image = take(image_key)?;
    let tape = take(tape_key)?;
    let recipe_key = bundle_key(ObjectKind::Recipe, assembly.recipe);
    let recipe = take(recipe_key)?;
    let limits = recipe_limits(
        limits,
        [root.len(), assembly_bytes.len(), image.len(), tape.len()],
    )?;
    super::check_hash(sha256(tape), ContentHash(tape_key.digest))?;
    let (_, recorded_image) = recording(tape, &held)?;
    check_record(&assembly, recorded_image, image)?;
    // Keep one inventory for the Store. Recipe verification can borrow it after the incident
    // rows have been removed.
    let verified = verify_recipe_members(
        assembly.recipe,
        recipe,
        &entries,
        &limits,
        &NativeSemantics,
        &held,
    )?;
    if verified.recipe().launch.target != crate::host::HOST_TARGET.triple() {
        return Err(AdmissionError::Unsupported("incident image target"));
    }
    if let Some(reason) = crate::reachability::foreign_recording_refusal(verified.recipe()) {
        return Err(AdmissionError::RecordingForeign(reason));
    }
    entries.extend([
        (root_key, root),
        (assembly_key, assembly_bytes),
        (image_key, image),
        (tape_key, tape),
        (recipe_key, recipe),
    ]);
    Ok(VerifiedIncident {
        assembly,
        image,
        tape,
        entries,
    })
}
