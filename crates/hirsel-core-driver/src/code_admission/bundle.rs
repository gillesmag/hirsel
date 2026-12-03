use super::*;
use hirsel_pkg::package_content::{PackageArchive, Root};
use hirsel_pkg::publication_closure::{
    BundleReader, Key, LIBRARY, write_bundle_prefix, write_member_prefix,
};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::ops::Range;

pub(super) fn bundle_key(kind: ObjectKind, hash: ContentHash) -> Key {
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

/// Admit an exact recipe closure with no source of objects other than the bundle.
pub fn admit_bundle(
    compiler: CompilerIdentity,
    input: &[u8],
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
) -> Result<VerifiedRelease, AdmissionError> {
    let budget = budget(limits, None);
    admit_recipe_bundle(
        compiler,
        input,
        root,
        limits,
        semantics,
        &budget.debit(),
        true,
    )
    .map(|(release, _)| release)
}

fn admit_recipe_bundle<'a>(
    compiler: CompilerIdentity,
    input: &'a [u8],
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
    held: &Debit<'_>,
    retain_source: bool,
) -> Result<(VerifiedRelease, BTreeMap<Key, &'a [u8]>), AdmissionError> {
    let (recipe_bytes, entries) = read_members(
        input,
        bundle_key(ObjectKind::Recipe, root),
        limits,
        |kind| ObjectKind::from_code(kind).is_some(),
        held,
    )?;
    let release = verify_recipe_members(
        compiler,
        root,
        recipe_bytes,
        &entries,
        limits,
        semantics,
        held,
        retain_source,
    )?;
    let mut entries = entries;
    entries.insert(bundle_key(ObjectKind::Recipe, root), recipe_bytes);
    Ok((release, entries))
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
    pub(crate) fn root(&self) -> Key {
        self.root
    }

    pub(crate) fn len(&self) -> usize {
        match &self.rows {
            CanonicalRows::Recipe(_, rows) => rows.len(),
            CanonicalRows::Library(rows) => rows.len(),
        }
    }

    pub(crate) fn visit<E>(
        &self,
        mut row: impl FnMut(Key, &[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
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
    compiler: CompilerIdentity,
    mut input: impl BufRead,
    root: Key,
    limits: &AdmissionLimits,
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
            let (_, admitted) = admit_recipe_bundle(
                compiler,
                &bytes,
                ContentHash(root.digest),
                limits,
                &NativeSemantics,
                &held,
                false,
            )?;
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

pub(super) fn read_members<'a>(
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

#[allow(clippy::too_many_arguments)]
pub(super) fn verify_recipe_members(
    compiler: CompilerIdentity,
    root: ContentHash,
    recipe_bytes: &[u8],
    entries: &BTreeMap<Key, &[u8]>,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
    held: &Debit,
    retain_source: bool,
) -> Result<VerifiedRelease, AdmissionError> {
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
    let recipe = Recipe::decode(recipe_bytes, held).map_err(|e| {
        AdmissionError::from(e).with_limit_context(Some(root), Some(ObjectKind::Recipe), Some(root))
    })?;
    let prepared = HostInstallation::Current(compiler)
        .resolve(&recipe, held)
        .map_err(|e| e.with_limit_context(Some(root), None, None))?;
    let listing = listed_objects(root, &recipe, limits, held)?;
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
    let source = if retain_source {
        let map = entries
            .iter()
            .filter_map(|(k, v)| {
                let kind = ObjectKind::from_code(k.kind)?;
                if matches!(kind, ObjectKind::Body | ObjectKind::Annex) {
                    Some((
                        ObjectKey {
                            kind,
                            hash: ContentHash(k.digest),
                        },
                        std::sync::Arc::from(*v),
                    ))
                } else {
                    None
                }
            })
            .collect();
        std::sync::Arc::new(BodySource::bundle(map, &recipe.packs))
    } else {
        std::sync::Arc::new(BodySource::none())
    };
    verify_release::<true>(
        root,
        copy(recipe_bytes)?,
        recipe,
        &listing,
        held,
        semantics,
        VerifyCore::Admission,
        prepared.as_ref(),
        source,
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

/// Verify a local recipe and collect its checked bytes for the retaining Store.
pub fn export_bundle(
    compiler: CompilerIdentity,
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
) -> Result<Vec<u8>, AdmissionError> {
    let entries = publication_entries(compiler, store, root, limits, semantics)?;
    let root_key = bundle_key(ObjectKind::Recipe, root);
    let length = entries
        .values()
        .try_fold(52usize, |total, bytes| {
            total.checked_add(43)?.checked_add(bytes.len())
        })
        .ok_or_else(|| {
            AdmissionError::limit_with(
                Limit::ObjectBytes,
                LimitContext {
                    recipe: Some(root),
                    limit: Some(limits.object_bytes),
                    ..LimitContext::default()
                },
            )
        })?;
    let max_frame = frame_limit(limits)?;
    if length > max_frame {
        return Err(AdmissionError::limit_with(
            Limit::ObjectBytes,
            LimitContext {
                recipe: Some(root),
                used: Some(length as u64),
                limit: Some(max_frame as u64),
                ..LimitContext::default()
            },
        ));
    }
    let mut output = Vec::new();
    output.try_reserve_exact(length).map_err(|_| {
        AdmissionError::limit_with(
            Limit::ObjectBytes,
            LimitContext {
                recipe: Some(root),
                used: Some(length as u64),
                limit: Some(max_frame as u64),
                ..LimitContext::default()
            },
        )
    })?;
    write_bundle_prefix(&mut output, root_key, entries.len())?;
    for (key, bytes) in entries {
        write_member_prefix(&mut output, key, bytes.len())?;
        output.extend_from_slice(&bytes);
    }
    Ok(output)
}

fn publication_entries(
    compiler: CompilerIdentity,
    store: &CodeStore,
    root: ContentHash,
    limits: &AdmissionLimits,
    semantics: &impl BackendSemantics,
) -> Result<BTreeMap<Key, Vec<u8>>, AdmissionError> {
    let budget = budget(limits, None);
    let held = budget.debit();
    let bytes = read_recipe(store, root, limits.recipe_bytes, &held)?;
    let recipe = Recipe::decode(&bytes, &held).map_err(|e| {
        AdmissionError::from(e).with_limit_context(Some(root), Some(ObjectKind::Recipe), Some(root))
    })?;
    let prepared = HostInstallation::Current(compiler)
        .resolve(&recipe, &held)
        .map_err(|e| e.with_limit_context(Some(root), None, None))?;
    let listing = listed_objects(root, &recipe, limits, &held)?;
    let root_key = bundle_key(ObjectKind::Recipe, root);
    let mut entries: BTreeMap<Key, Vec<u8>> = BTreeMap::new();
    let verified = verify_release::<true>(
        root,
        bytes,
        recipe,
        &listing,
        &held,
        semantics,
        VerifyCore::Admission,
        prepared.as_ref(),
        std::sync::Arc::new(BodySource::none()),
        |kind, object, budget| {
            let key = bundle_key(kind, object.hash);
            if let Some(bytes) = entries.get(&key) {
                return copy(bytes);
            }
            let file = match open_object(store, kind, object.hash) {
                Ok(file) => file,
                Err(AdmissionError::Missing(_))
                    if prepared
                        .as_ref()
                        .is_some_and(|p| p.contains(kind, object.hash)) =>
                {
                    open_object(&prepared.as_ref().unwrap().objects, kind, object.hash)?
                }
                Err(err) => return Err(err),
            };
            let bytes = read_verified(file, kind, object, budget)?;
            entries.insert(key, copy(&bytes)?);
            Ok(bytes)
        },
    )?;
    entries.insert(root_key, verified.recipe_bytes);
    Ok(entries)
}

/// Transmit the compiler's candidate inventory. The receiving process admits it.
pub fn send_candidate(
    mut out: impl Write,
    store: &CodeStore,
    publication: &crate::Publication,
    limits: &AdmissionLimits,
) -> Result<(), AdmissionError> {
    let budget = budget(limits, None);
    let root = publication.root();
    let listing = listed_objects(root, publication.recipe(), limits, &budget.debit())?;
    let key = bundle_key(ObjectKind::Recipe, root);
    let recipe = open_object(store, ObjectKind::Recipe, root)?;
    if recipe.len() > limits.recipe_bytes as u64 {
        return Err(AdmissionError::limit_with(
            Limit::RecipeBytes,
            LimitContext {
                recipe: Some(root),
                object_kind: Some(ObjectKind::Recipe),
                hash: Some(root),
                used: Some(recipe.len()),
                limit: Some(limits.recipe_bytes as u64),
            },
        ));
    }
    let mut ordered: BTreeMap<_, _> = listing
        .into_iter()
        .map(|(key, entry)| (bundle_key(key.kind, key.hash), (key, entry.len)))
        .collect();
    ordered.insert(
        key,
        (
            ObjectKey {
                kind: ObjectKind::Recipe,
                hash: root,
            },
            recipe.len(),
        ),
    );
    write_bundle_prefix(&mut out, key, ordered.len())?;
    for (wire, (key, len)) in ordered {
        send_row(&mut out, wire, len, open_object(store, key.kind, key.hash)?)?;
    }
    Ok(())
}

fn send_row(
    out: &mut impl Write,
    key: Key,
    len: u64,
    object: crate::code_store::Object,
) -> Result<(), AdmissionError> {
    if len != object.len() {
        return Err(AdmissionError::Hash(ContentHash(key.digest)));
    }
    let width = usize::try_from(len).map_err(|_| {
        AdmissionError::limit_with(
            Limit::ObjectBytes,
            LimitContext {
                object_kind: ObjectKind::from_code(key.kind),
                hash: Some(ContentHash(key.digest)),
                used: Some(len),
                ..LimitContext::default()
            },
        )
    })?;
    write_member_prefix(out, key, width)?;
    if io::copy(&mut object.take(len), out)? != len {
        return Err(AdmissionError::Malformed("short compiler object"));
    }
    Ok(())
}
