//! Exact, bounded publication frames accepted by the Store receiver and the host.
use super::*;
use hirsel_pkg::package_content::{PackageArchive, Root};
use hirsel_pkg::publication_closure::{BundleReader, Key, LIBRARY};
use limits::budget;
use listing::{Listing, listed_objects};
use std::{collections::BTreeMap, io::BufRead, ops::Range};

pub mod layout;
pub mod protocol;

pub fn bundle_key(kind: ObjectKind, hash: ContentHash) -> Key {
    Key {
        kind: kind.code(),
        digest: hash.0,
    }
}

pub fn frame_limit(limits: &AdmissionLimits) -> Result<usize, AdmissionError> {
    let too_large = || {
        AdmissionError::limit_with(
            Limit::ObjectBytes,
            LimitContext {
                limit: Some(limits.object_bytes),
                ..LimitContext::default()
            },
        )
    };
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
        AdmissionError::limit(Limit::ObjectBytes)
    } else {
        AdmissionError::Malformed("closure bundle framing")
    }
}

/// The expected typed root and exactly the bytes admitted for that root.
pub struct AdmittedPublication {
    root: Key,
    rows: CanonicalRows,
}

enum CanonicalRows {
    Recipe(Vec<u8>, Vec<(Key, Range<usize>)>),
    Library(BTreeMap<Root, hirsel_pkg::package_content::Library>),
}

impl AdmittedPublication {
    pub fn root(&self) -> Key {
        self.root
    }

    pub fn len(&self) -> usize {
        match &self.rows {
            CanonicalRows::Recipe(_, rows) => rows.len(),
            CanonicalRows::Library(rows) => rows.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn visit<E>(&self, mut row: impl FnMut(Key, &[u8]) -> Result<(), E>) -> Result<(), E> {
        match &self.rows {
            CanonicalRows::Recipe(bytes, rows) => {
                for (key, range) in rows {
                    row(*key, &bytes[range.clone()])?;
                }
            }
            CanonicalRows::Library(rows) => {
                for (root, library) in rows {
                    row(
                        Key {
                            kind: LIBRARY,
                            digest: root.0,
                        },
                        &library.encoded,
                    )?;
                }
            }
        }
        Ok(())
    }
}

pub fn admit_publication(
    mut input: impl BufRead,
    root: Key,
    limits: &AdmissionLimits,
    resolve_prepared: impl FnOnce(
        &Recipe,
        &Debit<'_>,
    ) -> Result<Vec<prepared::PreparedIndex>, AdmissionError>,
    compile_contained: impl FnMut(
        &hirsel_core_ir::release_recipe::ForeignLeaf,
        ContentHash,
        &[u8],
        &str,
    ) -> Result<Vec<u8>, AdmissionError>,
) -> Result<AdmittedPublication, AdmissionError> {
    let rows = match root.kind {
        LIBRARY => {
            let (archive, _) = PackageArchive::read_bounded(
                input,
                false,
                usize::try_from(limits.object_bytes).unwrap_or(usize::MAX),
                limits.closure_objects.saturating_add(1),
            )
            .map_err(AdmissionError::Refused)?;
            check_hash(ContentHash(archive.head.0), ContentHash(root.digest))?;
            CanonicalRows::Library(archive.entries)
        }
        kind if kind == ObjectKind::Recipe.code() => {
            let limit = frame_limit(limits)?;
            let mut bytes = Vec::new();
            loop {
                let chunk = input.fill_buf()?;
                let len = chunk.len();
                if len == 0 {
                    break;
                }
                let needed = bytes
                    .len()
                    .checked_add(len)
                    .filter(|&needed| needed <= limit)
                    .ok_or_else(|| {
                        AdmissionError::limit_with(
                            Limit::ObjectBytes,
                            LimitContext {
                                recipe: Some(ContentHash(root.digest)),
                                used: Some(bytes.len().saturating_add(len) as u64),
                                limit: Some(limit as u64),
                                ..LimitContext::default()
                            },
                        )
                    })?;
                if needed > bytes.capacity() {
                    let capacity = needed.max(bytes.capacity().saturating_mul(2)).min(limit);
                    bytes
                        .try_reserve_exact(capacity - bytes.len())
                        .map_err(|_| {
                            AdmissionError::limit_with(
                                Limit::ObjectBytes,
                                LimitContext {
                                    recipe: Some(ContentHash(root.digest)),
                                    used: Some(capacity as u64),
                                    limit: Some(limit as u64),
                                    ..LimitContext::default()
                                },
                            )
                        })?;
                }
                bytes.extend_from_slice(chunk);
                input.consume(len);
            }
            let budget = budget(limits, None);
            let held = budget.debit();
            let (recipe_bytes, mut admitted) = read_members(
                &bytes,
                root,
                limits,
                |kind| ObjectKind::from_code(kind).is_some(),
                &held,
            )?;
            let hash = ContentHash(root.digest);
            let recipe = decode_bundle_recipe(hash, recipe_bytes, limits, &held)?;
            let prepared = if recipe.prepared.is_empty() {
                Vec::new()
            } else {
                let result = resolve_prepared(&recipe, &held).and_then(|indexes| {
                    prepared::check_used(&recipe, &indexes, &held)?;
                    Ok(indexes)
                });
                result.map_err(|error| error.with_limit_context(Some(hash), None, None))?
            };
            let listing = check_bundle_inventory(hash, &recipe, &admitted, limits, &held)?;
            verify_release(
                hash,
                &recipe,
                listing.keys().copied(),
                &held,
                &NativeSemantics,
                VerifyCore::Admission,
                (!prepared.is_empty()).then_some(PreparedEvidence(&prepared)),
                |kind, object, _| load_member(&admitted, kind, object),
                |budget, load| verify_archives(hash, &recipe, budget, compile_contained, load),
            )?;
            admitted.insert(root, recipe_bytes);
            charge_rows::<(Key, Range<usize>)>(&held, admitted.len())?;
            let mut ranges = Vec::new();
            ranges.try_reserve_exact(admitted.len()).map_err(|_| {
                AdmissionError::limit_with(
                    Limit::DecodeBytes,
                    LimitContext {
                        recipe: Some(ContentHash(root.digest)),
                        used: Some(held.used_bytes() as u64),
                        limit: Some(held.limit_bytes() as u64),
                        ..LimitContext::default()
                    },
                )
            })?;
            for (key, row) in admitted {
                // Both pointers address the same frozen input allocation.
                let start = row.as_ptr() as usize - bytes.as_ptr() as usize;
                ranges.push((key, start..start + row.len()));
            }
            CanonicalRows::Recipe(bytes, ranges)
        }
        _ => return Err(AdmissionError::Unsupported("Store retain root kind")),
    };
    Ok(AdmittedPublication { root, rows })
}

pub fn read_members<'a>(
    input: &'a [u8],
    root: Key,
    limits: &AdmissionLimits,
    allowed_kind: impl Fn(u8) -> bool,
    held: &Debit,
) -> Result<(&'a [u8], BTreeMap<Key, &'a [u8]>), AdmissionError> {
    let limit = frame_limit(limits)?;
    if input.len() > limit {
        return Err(AdmissionError::limit_with(
            Limit::ObjectBytes,
            LimitContext {
                recipe: Some(ContentHash(root.digest)),
                used: Some(input.len() as u64),
                limit: Some(limit as u64),
                ..LimitContext::default()
            },
        ));
    }
    let mut bundle = BundleReader::open(input, limit).map_err(framing)?;
    let root_key = bundle.key(|kind| kind == root.kind).map_err(framing)?;
    check_hash(ContentHash(root_key.digest), ContentHash(root.digest))?;
    let count = bundle.number().map_err(framing)?;
    if count == 0 || count - 1 > limits.closure_objects {
        return Err(AdmissionError::limit_with(
            Limit::ClosureObjects,
            LimitContext {
                recipe: Some(ContentHash(root.digest)),
                used: Some(count.saturating_sub(1) as u64),
                limit: Some(limits.closure_objects as u64),
                ..LimitContext::default()
            },
        ));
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

pub fn copy(bytes: &[u8]) -> Result<Vec<u8>, AdmissionError> {
    let mut owned = Vec::new();
    owned.try_reserve_exact(bytes.len()).map_err(|_| {
        AdmissionError::limit_with(
            Limit::ObjectBytes,
            LimitContext {
                used: Some(bytes.len() as u64),
                ..LimitContext::default()
            },
        )
    })?;
    owned.extend_from_slice(bytes);
    Ok(owned)
}

pub fn decode_bundle_recipe(
    root: ContentHash,
    recipe_bytes: &[u8],
    limits: &AdmissionLimits,
    held: &Debit<'_>,
) -> Result<Recipe, AdmissionError> {
    if recipe_bytes.len() > limits.recipe_bytes {
        return Err(AdmissionError::limit_with(
            Limit::RecipeBytes,
            LimitContext {
                recipe: Some(root),
                object_kind: Some(ObjectKind::Recipe),
                hash: Some(root),
                used: Some(recipe_bytes.len() as u64),
                limit: Some(limits.recipe_bytes as u64),
            },
        ));
    }
    check_recipe_hash(recipe_bytes, root)?;
    Recipe::decode(recipe_bytes, held).map_err(|e| {
        AdmissionError::from(e).with_limit_context(Some(root), Some(ObjectKind::Recipe), Some(root))
    })
}

pub fn check_bundle_inventory(
    root: ContentHash,
    recipe: &Recipe,
    entries: &BTreeMap<Key, &[u8]>,
    limits: &AdmissionLimits,
    held: &Debit<'_>,
) -> Result<Listing, AdmissionError> {
    let listing = listed_objects(root, recipe, limits, held)?;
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
    Ok(listing)
}

pub fn load_member(
    entries: &BTreeMap<Key, &[u8]>,
    kind: ObjectKind,
    object: &ObjectRef,
) -> Result<Vec<u8>, AdmissionError> {
    let bytes = entries
        .get(&bundle_key(kind, object.hash))
        .ok_or(AdmissionError::Missing(object.hash))?;
    if bytes.len() as u64 != object.len {
        return Err(AdmissionError::Hash(object.hash));
    }
    check_hash(kind.hash(bytes), object.hash)?;
    copy(bytes)
}
