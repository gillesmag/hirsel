//! A retained incident has the recipe's exact closure and the three pinned recording objects.
use super::bundle::{bundle_key, read_members, verify_recipe_members};
use super::{AdmissionError, AdmissionLimits, Limit, LimitContext, NativeSemantics, ObjectKind};
use crate::{AssemblyRecord, ContentHash};
use hirsel_core_ids::CompilerIdentity;
use hirsel_pkg::publication_closure::Key;
use hirsel_tape_format::{Index, ReadError, Stop, TapeKind};

const INCIDENT: u8 = 7;
const ASSEMBLY: u8 = 8;
const IMAGE: u8 = 9;
const TAPE: u8 = 10;
const INCIDENT_MEMBERS: usize = 4;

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
    ContentHash(hirsel_pkg::package_content::archive_digest(bytes))
}

pub fn recipe_limits(
    limits: &AdmissionLimits,
    bytes: impl IntoIterator<Item = usize>,
) -> Result<AdmissionLimits, AdmissionError> {
    let mut used = 0u64;
    let object_bytes = bytes
        .into_iter()
        .try_fold(limits.object_bytes, |remaining, len| {
            used = used.saturating_add(len as u64);
            remaining.checked_sub(len as u64)
        })
        .ok_or_else(|| {
            AdmissionError::limit_with(
                Limit::ObjectBytes,
                LimitContext {
                    used: Some(used),
                    limit: Some(limits.object_bytes),
                    ..LimitContext::default()
                },
            )
        })?;
    Ok(AdmissionLimits {
        object_bytes,
        ..*limits
    })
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
    if !matches!(header.kind, TapeKind::Run(_)) || !index.is_complete() {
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

pub fn check_record(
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

pub struct VerifiedIncident<'a> {
    pub assembly: AssemblyRecord,
    pub image: &'a [u8],
    pub tape: &'a [u8],
}

pub fn verify<'a>(
    compiler: CompilerIdentity,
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
    // The record names R with its admitted length; a bundle's recipe member of any
    // other length is not the recipe that assembly was built from.
    if recipe.len() as u64 != assembly.recipe_len {
        return Err(AdmissionError::Malformed("incident recipe length"));
    }
    let limits = recipe_limits(
        limits,
        [root.len(), assembly_bytes.len(), image.len(), tape.len()],
    )?;
    super::check_hash(sha256(tape), ContentHash(tape_key.digest))?;
    let (_, recorded_image) = recording(tape, &held)?;
    check_record(&assembly, recorded_image, image)?;
    let verified = verify_recipe_members(
        compiler,
        assembly.recipe,
        recipe,
        &entries,
        &limits,
        &NativeSemantics,
        &held,
        false,
    )?;
    if verified.recipe().launch.target != crate::host::HOST_TARGET.triple() {
        return Err(AdmissionError::Unsupported("incident image target"));
    }
    if let Some(reason) = crate::reachability::foreign_recording_refusal(verified.recipe()) {
        return Err(AdmissionError::RecordingForeign(reason));
    }
    Ok(VerifiedIncident {
        assembly,
        image,
        tape,
    })
}

pub fn recording_image(
    tape: &[u8],
    limits: &AdmissionLimits,
) -> Result<([u8; 16], ContentHash), AdmissionError> {
    let budget = super::budget(limits, None);
    recording(tape, &budget.debit())
}

pub fn recording_limits(limits: &AdmissionLimits) -> Result<AdmissionLimits, AdmissionError> {
    // The incident root (two hashes) and its assembly record.
    let mut initial = recipe_limits(limits, [64, AssemblyRecord::LEN])?;
    initial.closure_objects = initial
        .closure_objects
        .checked_sub(INCIDENT_MEMBERS)
        .ok_or_else(|| {
            AdmissionError::limit_with(
                Limit::ClosureObjects,
                LimitContext {
                    used: Some(INCIDENT_MEMBERS as u64),
                    limit: Some(limits.closure_objects as u64),
                    ..LimitContext::default()
                },
            )
        })?;
    Ok(initial)
}
