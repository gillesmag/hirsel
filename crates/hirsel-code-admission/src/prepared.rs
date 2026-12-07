//! Bounded read and authenticated lookup of install-time Core evidence.
use super::{AdmissionError, Limit, LimitContext, ObjectKind, engine};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::{
    decode::Debit,
    release_recipe::{BodyRef, Recipe},
};
use std::{io::Read, path::Path};

pub fn digest(compiler: ContentHash, target: &str, bytes: &[u8]) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.prepared-library.v4",
        [compiler.0.as_slice(), target.as_bytes(), bytes],
    )
}

/// One installed prepared library's verified index buffer. Lookup borrows
/// the same buffer charged to the admission attempt.
pub struct PreparedIndex {
    index: Vec<u8>,
    body_offset: usize,
    annex_offset: usize,
    pair_offset: usize,
    engine_offset: usize,
    projection_offset: usize,
    member_offset: usize,
}

impl PreparedIndex {
    pub fn projected(&self, group: ContentHash) -> Option<impl Iterator<Item = ContentHash> + '_> {
        let hashes = self.index[56..self.body_offset].as_chunks::<32>().0;
        let at = hashes.binary_search(&group.0).ok()?;
        let offsets = self.index[self.projection_offset..self.member_offset]
            .as_chunks::<8>()
            .0;
        let members = self.index[self.member_offset..].as_chunks::<4>().0;
        // The install record's digest authenticates the producer's offsets and ordinals.
        let start = u64::from_le_bytes(offsets[at]) as usize;
        let end = u64::from_le_bytes(offsets[at + 1]) as usize;
        Some(
            members[start..end]
                .iter()
                .map(|n| ContentHash(hashes[u32::from_le_bytes(*n) as usize])),
        )
    }

    pub fn engine_row(&self, body: ContentHash) -> Option<&[u8]> {
        let hashes = self.index[self.body_offset..self.annex_offset]
            .as_chunks::<32>()
            .0;
        let i = hashes.binary_search(&body.0).ok()?;
        let start = self.engine_offset + i * engine::ROW;
        Some(&self.index[start..start + engine::ROW])
    }

    pub fn covers_pair(&self, pair: &BodyRef) -> bool {
        let bodies = self.index[self.body_offset..self.annex_offset]
            .as_chunks::<32>()
            .0;
        bodies.binary_search(&pair.body.hash.0).is_ok_and(|i| {
            self.index[self.pair_offset..self.engine_offset]
                .as_chunks::<32>()
                .0[i]
                == pair.annex.hash.0
        })
    }

    pub fn covers(&self, body: &BodyRef) -> bool {
        self.contains(ObjectKind::Body, body.body.hash)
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
    pub(crate) fn projected(
        self,
        group: ContentHash,
    ) -> Option<impl Iterator<Item = ContentHash> + 'a> {
        self.0.iter().find_map(|library| library.projected(group))
    }

    pub(crate) fn engine_row(self, body: ContentHash) -> Option<&'a [u8]> {
        self.0.iter().find_map(|library| library.engine_row(body))
    }

    pub(crate) fn covers_pair(self, pair: &BodyRef) -> bool {
        self.0.iter().any(|library| library.covers_pair(pair))
    }

    pub(crate) fn covers(self, body: &BodyRef) -> bool {
        self.0.iter().any(|library| library.covers(body))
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
        if len < 64 || !len.is_multiple_of(4) {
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
        let engine_offset = end(pair_offset, bodies, 32)?;
        let projection_offset = end(engine_offset, bodies, engine::ROW)?;
        let member_offset = end(
            projection_offset,
            groups.checked_add(1).ok_or_else(invalid)?,
            8,
        )?;
        budget.check()?;
        Ok(PreparedIndex {
            index: bytes,
            body_offset,
            annex_offset,
            pair_offset,
            engine_offset,
            projection_offset,
            member_offset,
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
