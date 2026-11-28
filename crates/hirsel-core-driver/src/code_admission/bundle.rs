use super::*;
use crate::publication_closure::{BundleReader, Key, write_header, write_number};
use std::collections::BTreeMap;

fn bundle_key(kind: ObjectKind, hash: ContentHash) -> Key {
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
    let limit = frame_limit(limits)?;
    if input.len() > limit {
        return Err(AdmissionError::Limit(Limit::ObjectBytes));
    }
    let budget = budget(limits, None);
    let held = budget.debit();
    let inventory = held.scratch();
    let mut bundle = BundleReader::open(input, limit).map_err(framing)?;
    let root_key = bundle
        .key(|kind| kind == ObjectKind::Recipe.code())
        .map_err(framing)?;
    check_hash(ContentHash(root_key.digest), root)?;
    let count = bundle.number().map_err(framing)?;
    if count == 0 || count - 1 > limits.closure_objects {
        return Err(AdmissionError::Limit(Limit::ClosureObjects));
    }
    charge_rows::<(ObjectKey, &[u8])>(&inventory, count.saturating_mul(4))?;
    let mut entries = BTreeMap::new();
    let mut recipe_bytes = None;
    for _ in 0..count {
        let (key, len, payload) = bundle
            .entry(|kind| ObjectKind::from_code(kind).is_some())
            .map_err(framing)?;
        let rest = payload.into_inner();
        let (bytes, after) = rest
            .split_at_checked(len)
            .ok_or(AdmissionError::Malformed("short closure member"))?;
        *rest = after;
        let kind = ObjectKind::from_code(key.kind).unwrap();
        let hash = ContentHash(key.digest);
        if kind == ObjectKind::Recipe {
            check_hash(hash, root)?;
            if len > limits.recipe_bytes {
                return Err(AdmissionError::Limit(Limit::RecipeBytes));
            }
            check_recipe_hash(bytes, root)?;
            recipe_bytes = Some(bytes);
        } else {
            entries.insert(ObjectKey { kind, hash }, bytes);
        }
    }
    bundle.end().map_err(framing)?;
    let recipe_bytes = recipe_bytes.ok_or(AdmissionError::Missing(root))?;
    let recipe = Recipe::decode(recipe_bytes, &held)?;
    let listing = listed_objects(&recipe, limits, &held)?;
    for key in entries.keys() {
        if !listing.contains_key(key) {
            return Err(AdmissionError::Extra(key.hash));
        }
    }
    for key in listing.keys() {
        if !entries.contains_key(key) {
            return Err(AdmissionError::Missing(key.hash));
        }
    }
    verify_release(
        root,
        copy(recipe_bytes)?,
        recipe,
        &listing,
        &held,
        semantics,
        hirsel_core_ir::wf::metering_with_budget,
        |kind, object, _| {
            let bytes = entries[&ObjectKey {
                kind,
                hash: object.hash,
            }];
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
