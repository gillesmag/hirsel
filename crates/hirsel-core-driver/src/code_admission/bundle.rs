use super::*;
use crate::publication_closure::{BundleReader, Key, write_header, write_number};
use std::collections::BTreeMap;

pub(super) fn bundle_key(kind: ObjectKind, hash: ContentHash) -> Key {
    Key {
        kind: kind.code(),
        digest: hash.0,
    }
}

pub(crate) fn frame_limit(limits: &AdmissionLimits) -> Result<usize, AdmissionError> {
    let too_large = || AdmissionError::Limit(Limit::ObjectBytes);
    limits
        .closure_objects
        .checked_add(1)
        .and_then(|count| count.checked_mul(43))
        .and_then(|bytes| bytes.checked_add(52))
        .and_then(|bytes| bytes.checked_add(limits.recipe_bytes))
        .and_then(|bytes| bytes.checked_add(usize::try_from(limits.object_bytes).ok()?))
        .ok_or_else(too_large)
}

fn framing(error: String) -> AdmissionError {
    if error.starts_with("Unsupported(") {
        AdmissionError::Unsupported("closure bundle framing")
    } else if error.starts_with("over the limit") {
        AdmissionError::Limit(Limit::ObjectBytes)
    } else {
        AdmissionError::Malformed("closure bundle framing")
    }
}

/// Admit an exact recipe closure with no source of objects other than the bundle.
pub fn admit_bundle(
    input: &[u8],
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
) -> Result<VerifiedRelease, AdmissionError> {
    let budget = budget(limits, None);
    let held = budget.debit();
    let (recipe_bytes, entries) = read_members(
        input,
        bundle_key(ObjectKind::Recipe, root),
        limits,
        |kind| ObjectKind::from_code(kind).is_some(),
        &held,
    )?;
    verify_recipe_members(root, recipe_bytes, &entries, limits, semantics, &held)
}

pub(super) fn read_members<'a>(
    input: &'a [u8],
    root: Key,
    limits: &AdmissionLimits,
    allowed_kind: impl Fn(u8) -> bool,
    held: &Debit,
) -> Result<(&'a [u8], BTreeMap<Key, &'a [u8]>), AdmissionError> {
    let limit = frame_limit(limits)?;
    if input.len() > limit {
        return Err(AdmissionError::Limit(Limit::ObjectBytes));
    }
    let mut bundle = BundleReader::open(input, limit).map_err(framing)?;
    let root_key = bundle.key(|kind| kind == root.kind).map_err(framing)?;
    check_hash(ContentHash(root_key.digest), ContentHash(root.digest))?;
    let count = bundle.number().map_err(framing)?;
    if count == 0 || count - 1 > limits.closure_objects {
        return Err(AdmissionError::Limit(Limit::ClosureObjects));
    }
    charge_rows::<(Key, &[u8])>(held, count.saturating_mul(4))?;
    let mut entries = BTreeMap::new();
    let mut root_bytes = None;
    for _ in 0..count {
        let (key, len, payload) = bundle.entry(&allowed_kind).map_err(framing)?;
        let rest = payload.into_inner();
        let (bytes, after) = rest
            .split_at_checked(len)
            .ok_or(AdmissionError::Malformed("short closure member"))?;
        *rest = after;
        if key == root {
            root_bytes = Some(bytes);
        } else {
            entries.insert(key, bytes);
        }
    }
    bundle.end().map_err(framing)?;
    let root_bytes = root_bytes.ok_or(AdmissionError::Missing(ContentHash(root.digest)))?;
    Ok((root_bytes, entries))
}

pub(super) fn verify_recipe_members(
    root: ContentHash,
    recipe_bytes: &[u8],
    entries: &BTreeMap<Key, &[u8]>,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
    held: &Debit,
) -> Result<VerifiedRelease, AdmissionError> {
    if recipe_bytes.len() > limits.recipe_bytes {
        return Err(AdmissionError::Limit(Limit::RecipeBytes));
    }
    check_recipe_hash(recipe_bytes, root)?;
    let recipe = Recipe::decode(recipe_bytes, held)?;
    let listing = listed_objects(&recipe, limits, held)?;
    for key in entries.keys() {
        let kind = ObjectKind::from_code(key.kind)
            .ok_or(AdmissionError::Unsupported("recipe closure kind"))?;
        let hash = ContentHash(key.digest);
        if !listing.contains_key(&ObjectKey { kind, hash }) {
            return Err(AdmissionError::Extra(hash));
        }
    }
    for key in listing.keys() {
        if !entries.contains_key(&bundle_key(key.kind, key.hash)) {
            return Err(AdmissionError::Missing(key.hash));
        }
    }
    verify_release(
        root,
        copy(recipe_bytes)?,
        recipe,
        &listing,
        held,
        semantics,
        hirsel_core_ir::wf::metering_with_budget,
        |kind, object, _| {
            let bytes = entries[&bundle_key(kind, object.hash)];
            if bytes.len() as u64 != object.len {
                return Err(AdmissionError::Hash(object.hash));
            }
            check_hash(kind.hash(bytes), object.hash)?;
            copy(bytes)
        },
    )
}

fn copy(bytes: &[u8]) -> Result<Vec<u8>, AdmissionError> {
    let mut owned = Vec::new();
    owned
        .try_reserve_exact(bytes.len())
        .map_err(|_| AdmissionError::Limit(Limit::ObjectBytes))?;
    owned.extend_from_slice(bytes);
    Ok(owned)
}

/// Verify a local recipe and collect its checked bytes for the retaining Store.
pub fn export_bundle(
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
) -> Result<Vec<u8>, AdmissionError> {
    let entries = publication_entries(store, root, limits, semantics)?;
    let root_key = bundle_key(ObjectKind::Recipe, root);
    let length = entries
        .values()
        .try_fold(52usize, |total, bytes| {
            total.checked_add(43)?.checked_add(bytes.len())
        })
        .ok_or(AdmissionError::Limit(Limit::ObjectBytes))?;
    if length > frame_limit(limits)? {
        return Err(AdmissionError::Limit(Limit::ObjectBytes));
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(length)
        .map_err(|_| AdmissionError::Limit(Limit::ObjectBytes))?;
    write_header(root_key, entries.len(), |bytes| {
        output.extend_from_slice(bytes)
    });
    for (key, bytes) in entries {
        key.write(|bytes| output.extend_from_slice(bytes));
        write_number(bytes.len(), |bytes| output.extend_from_slice(bytes));
        output.extend_from_slice(&bytes);
    }
    Ok(output)
}

pub(crate) fn publication_entries(
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
) -> Result<BTreeMap<Key, Vec<u8>>, AdmissionError> {
    let budget = budget(limits, None);
    let held = budget.debit();
    let bytes = read_recipe(store, root, limits.recipe_bytes, &held)?;
    let recipe = Recipe::decode(&bytes, &held)?;
    let listing = listed_objects(&recipe, limits, &held)?;
    let root_key = bundle_key(ObjectKind::Recipe, root);
    let mut entries: BTreeMap<Key, Vec<u8>> = BTreeMap::new();
    let verified = verify_release(
        root,
        bytes,
        recipe,
        &listing,
        &held,
        semantics,
        hirsel_core_ir::wf::metering_with_budget,
        |kind, object, budget| {
            let key = bundle_key(kind, object.hash);
            if let Some(bytes) = entries.get(&key) {
                return copy(bytes);
            }
            let bytes =
                read_verified(open_object(store, kind, object.hash)?, kind, object, budget)?;
            entries.insert(key, copy(&bytes)?);
            Ok(bytes)
        },
    )?;
    entries.insert(root_key, verified.recipe_bytes);
    Ok(entries)
}
