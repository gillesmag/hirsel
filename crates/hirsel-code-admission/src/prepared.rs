use super::{AdmissionError, Limit, LimitContext, ObjectKind};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::{
    decode::{Debit, NESTING},
    normal::MemberAbi,
    release_recipe::{BodyRef, Recipe},
};
use hirsel_pkg::installed::registration::Registration;
use std::{
    io::Read,
    path::{Path, PathBuf},
};

pub fn digest(compiler: ContentHash, target: &str, bytes: &[u8]) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.prepared-library.v5",
        [compiler.0.as_slice(), target.as_bytes(), bytes],
    )
}

pub struct PreparedIndex {
    index: Vec<u8>,
    body_offset: usize,
    annex_offset: usize,
    pair_offset: usize,
    abi_offset: usize,
    projection_offset: usize,
    member_offset: usize,
    abi_data: usize,
}

impl PreparedIndex {
    pub fn projected(&self, group: ContentHash) -> Option<impl Iterator<Item = ContentHash> + '_> {
        let hashes = self.index[56..self.body_offset].as_chunks::<32>().0;
        let at = hashes.binary_search(&group.0).ok()?;
        let offsets = self.index[self.projection_offset..self.member_offset]
            .as_chunks::<8>()
            .0;
        let members = self.index[self.member_offset..self.abi_data]
            .as_chunks::<4>()
            .0;
        // The install record's digest authenticates the producer's offsets and ordinals.
        let start = u64::from_le_bytes(offsets[at]) as usize;
        let end = u64::from_le_bytes(offsets[at + 1]) as usize;
        Some(
            members[start..end]
                .iter()
                .map(|n| ContentHash(hashes[u32::from_le_bytes(*n) as usize])),
        )
    }

    fn pair_abi(&self, pair: &BodyRef) -> Option<&[u8]> {
        let bodies = self.index[self.body_offset..self.annex_offset]
            .as_chunks::<32>()
            .0;
        self.pair_at(bodies.binary_search(&pair.body.hash.0).ok()?, pair)
    }

    fn pair_at(&self, at: usize, pair: &BodyRef) -> Option<&[u8]> {
        let pairs = self.index[self.pair_offset..self.abi_offset]
            .as_chunks::<32>()
            .0;
        if pairs[at] != pair.annex.hash.0 {
            return None;
        }
        let offsets = self.index[self.abi_offset..self.projection_offset]
            .as_chunks::<8>()
            .0;
        let start = u64::from_le_bytes(offsets[at]) as usize;
        let end = u64::from_le_bytes(offsets[at + 1]) as usize;
        let abi = &self.index[self.abi_data + start..self.abi_data + end];
        let lengths = abi[..16].as_chunks::<8>().0;
        if u64::from_le_bytes(lengths[0]) != pair.body.len
            || u64::from_le_bytes(lengths[1]) != pair.annex.len
        {
            return None;
        }
        Some(&abi[16..])
    }

    /// Intersect a publication's sorted body references with this index.
    /// Check the annex and both lengths even when a body hash matches.
    pub fn covered_pairs<'a>(
        &'a self,
        pairs: impl Iterator<Item = &'a BodyRef> + 'a,
    ) -> impl Iterator<Item = ContentHash> + 'a {
        let hashes = self.index[self.body_offset..self.annex_offset]
            .as_chunks::<32>()
            .0;
        let mut cursor = 0;
        pairs.filter_map(move |pair| {
            while cursor < hashes.len() && hashes[cursor] < pair.body.hash.0 {
                cursor += 1;
            }
            (hashes.get(cursor) == Some(&pair.body.hash.0) && self.pair_at(cursor, pair).is_some())
                .then_some(pair.body.hash)
        })
    }

    pub fn group_hashes(&self) -> impl Iterator<Item = ContentHash> + '_ {
        self.index[56..self.body_offset]
            .as_chunks::<32>()
            .0
            .iter()
            .copied()
            .map(ContentHash)
    }

    pub fn covers_pair(&self, pair: &BodyRef) -> bool {
        self.pair_abi(pair).is_some()
    }

    pub fn covers(&self, body: &BodyRef) -> bool {
        self.contains(ObjectKind::Body, body.body.hash)
    }

    pub fn index_len(&self) -> usize {
        self.index.len()
    }

    pub fn contains(&self, kind: ObjectKind, hash: ContentHash) -> bool {
        let rows = match kind {
            ObjectKind::Group => &self.index[56..self.body_offset],
            ObjectKind::Body => &self.index[self.body_offset..self.annex_offset],
            ObjectKind::Annex => &self.index[self.annex_offset..self.pair_offset],
            _ => return false,
        };
        rows.as_chunks::<32>().0.binary_search(&hash.0).is_ok()
    }
}

#[derive(Clone, Copy)]
pub struct PreparedEvidence<'a>(pub &'a [PreparedIndex]);

impl<'a> PreparedEvidence<'a> {
    pub(crate) fn contains(self, kind: ObjectKind, hash: ContentHash) -> bool {
        self.0.iter().any(|library| library.contains(kind, hash))
    }

    pub(crate) fn covers_installed_pair(self, pair: &BodyRef) -> bool {
        self.0
            .iter()
            .find_map(|library| library.pair_abi(pair))
            .is_some_and(|bytes| bytes[0] == 0)
    }

    pub(crate) fn projected(
        self,
        group: ContentHash,
    ) -> Option<impl Iterator<Item = ContentHash> + 'a> {
        self.0.iter().find_map(|library| library.projected(group))
    }

    pub(crate) fn member_abi(
        self,
        pair: &BodyRef,
        budget: &Debit<'_>,
    ) -> Result<Option<(MemberAbi, &'a [u8], usize, usize)>, AdmissionError> {
        if budget.limit_depth() < NESTING {
            return Ok(None);
        }
        let Some(bytes) = self.0.iter().find_map(|library| library.pair_abi(pair)) else {
            return Ok(None);
        };
        if bytes[0] != 0 {
            return Ok(None);
        }
        let bytes = &bytes[1..];
        let counts = bytes[..16].as_chunks::<8>().0;
        let limit = |_| AdmissionError::Binding("prepared member debit");
        let members = usize::try_from(u64::from_le_bytes(counts[0])).map_err(limit)?;
        let slots = usize::try_from(u64::from_le_bytes(counts[1])).map_err(limit)?;
        budget.charge_members(members)?;
        budget.charge_slots(slots)?;
        let count = u16::from_le_bytes(bytes[16..18].try_into().unwrap()) as usize;
        let (requirements, abi) = bytes[18..].split_at(count * 2);
        Ok(Some((
            MemberAbi::decode(abi, budget)?,
            requirements,
            members,
            slots,
        )))
    }
}

impl PreparedIndex {
    pub fn read(
        path: &Path,
        compiler: ContentHash,
        target: &str,
        expected: ContentHash,
        image: ContentHash,
        budget: &Debit<'_>,
    ) -> Result<Self, AdmissionError> {
        let mut file = std::fs::File::open(path)?;
        let raw_len = file.metadata()?.len();
        let len = usize::try_from(raw_len).map_err(|_| {
            AdmissionError::limit_with(
                Limit::DecodeBytes,
                LimitContext {
                    hash: Some(expected),
                    used: Some(raw_len),
                    limit: Some(budget.limit_bytes() as u64),
                    ..Default::default()
                },
            )
        })?;
        if len < 72 {
            return Err(AdmissionError::Binding("prepared library length"));
        }
        let mut bytes = Vec::new();
        budget.reserve(&mut bytes, len)?;
        bytes.resize(len, 0);
        file.read_exact(&mut bytes)?;
        if file.read(&mut [0])? != 0
            || bytes[..32] != image.0
            || digest(compiler, target, &bytes) != expected
        {
            return Err(AdmissionError::Binding("prepared library digest"));
        }
        let invalid = || AdmissionError::Binding("prepared library length");
        let groups = usize::try_from(u64::from_le_bytes(bytes[32..40].try_into().unwrap()))
            .map_err(|_| invalid())?;
        let bodies = usize::try_from(u64::from_le_bytes(bytes[40..48].try_into().unwrap()))
            .map_err(|_| invalid())?;
        let annexes = usize::try_from(u64::from_le_bytes(bytes[48..56].try_into().unwrap()))
            .map_err(|_| invalid())?;
        let end = |start: usize, count: usize, width: usize| {
            count
                .checked_mul(width)
                .and_then(|bytes| start.checked_add(bytes))
                .filter(|&end| end <= len)
                .ok_or_else(invalid)
        };
        let body_offset = end(56, groups, 32)?;
        let annex_offset = end(body_offset, bodies, 32)?;
        let pair_offset = end(annex_offset, annexes, 32)?;
        let abi_offset = end(pair_offset, bodies, 32)?;
        let projection_offset = end(abi_offset, bodies.checked_add(1).ok_or_else(invalid)?, 8)?;
        let member_offset = end(
            projection_offset,
            groups.checked_add(1).ok_or_else(invalid)?,
            8,
        )?;
        let last = |end: usize| {
            usize::try_from(u64::from_le_bytes(bytes[end - 8..end].try_into().unwrap()))
                .map_err(|_| invalid())
        };
        let abi_data = end(member_offset, last(member_offset)?, 4)?;
        if end(abi_data, last(projection_offset)?, 1)? != len {
            return Err(invalid());
        }
        budget.check()?;
        Ok(PreparedIndex {
            index: bytes,
            body_offset,
            annex_offset,
            pair_offset,
            abi_offset,
            projection_offset,
            member_offset,
            abi_data,
        })
    }
}
pub fn check_used(
    recipe: &Recipe,
    libraries: &[PreparedIndex],
    budget: &Debit<'_>,
) -> Result<(), AdmissionError> {
    let mut used = vec![false; libraries.len()];
    for body in &recipe.bodies {
        budget.check()?;
        for (library, flag) in libraries.iter().zip(&mut used) {
            if !*flag && library.covers(body) {
                *flag = true;
            }
        }
        if used.iter().all(|&flag| flag) {
            return Ok(());
        }
    }
    Err(AdmissionError::Binding("unused prepared library"))
}

pub fn path(root: &Path, digest: ContentHash) -> PathBuf {
    hirsel_pkg::installed::prepared_directory(root).join(digest.to_string())
}

pub fn load_index(
    root: &Path,
    registration: &Registration,
    compiler: CompilerIdentity,
    target: &str,
    expected: ContentHash,
    budget: &Debit<'_>,
) -> Result<PreparedIndex, AdmissionError> {
    let selection = registration
        .prepared
        .get(target)
        .into_iter()
        .flatten()
        .find(|selection| selection.record == expected)
        .ok_or(AdmissionError::Binding("prepared library digest"))?;
    PreparedIndex::read(
        &path(root, expected),
        compiler.0,
        target,
        expected,
        selection.image,
        budget,
    )
}

pub fn resolve_publication(
    compiler: CompilerIdentity,
    recipe: &Recipe,
    budget: &Debit<'_>,
) -> Result<Vec<PreparedIndex>, AdmissionError> {
    if recipe.prepared.is_empty() {
        return Ok(Vec::new());
    }
    let (root, registration) = Registration::discover(&hirsel_host_tools::compiler_executable()?)?
        .ok_or(AdmissionError::Binding("prepared library digest"))?;
    let mut libraries = Vec::new();
    budget.reserve(&mut libraries, recipe.prepared.len())?;
    for &digest in &recipe.prepared {
        libraries.push(load_index(
            &root,
            &registration,
            compiler,
            &recipe.launch.target,
            digest,
            budget,
        )?);
    }
    Ok(libraries)
}
