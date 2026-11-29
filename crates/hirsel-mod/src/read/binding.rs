//! PACK-17 private candidates in the literal band of a Place module.
use crate::{Image, Malformed, Module, SPAN};
use hirsel_core_ids::ContentHash;

pub const ACTIVATOR: &str = "hirsel_pack_place_bind";
const WIDTH: usize = 3 * 32 + 6 * 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum RegistrationKind {
    Compute,
    Granted,
    Transact,
    Query,
    FencedAttempt,
}

impl RegistrationKind {
    fn from_word(word: u32) -> Option<Self> {
        Some(match word {
            0 => Self::Compute,
            1 => Self::Granted,
            2 => Self::Transact,
            3 => Self::Query,
            4 => Self::FencedAttempt,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindingCandidate {
    pub identity: ContentHash,
    pub signature: ContentHash,
    pub capture: ContentHash,
    pub kind: RegistrationKind,
    pub waits: bool,
    pub adapter: u32,
    pub size: u32,
    pub align: u32,
    pub cleanup: Option<u32>,
}

impl Image {
    /// Write the directory once the linker has assigned final text offsets.
    pub fn append_bindings(
        &mut self,
        candidates: &mut [BindingCandidate],
    ) -> Result<(), &'static str> {
        let count = u32::try_from(candidates.len()).map_err(|_| "too many binding candidates")?;
        candidates.sort_unstable_by_key(|row| row.identity);
        if candidates
            .windows(2)
            .any(|pair| pair[0].identity == pair[1].identity)
        {
            return Err("duplicate binding candidate");
        }
        for row in candidates {
            self.data.extend_from_slice(&row.identity.0);
            self.data.extend_from_slice(&row.signature.0);
            self.data.extend_from_slice(&row.capture.0);
            for word in [
                row.kind as u32,
                row.adapter,
                row.size,
                row.align,
                row.cleanup.unwrap_or(u32::MAX),
                u32::from(row.waits),
            ] {
                self.data.extend_from_slice(&word.to_le_bytes());
            }
        }
        self.data.extend_from_slice(&count.to_le_bytes());
        Ok(())
    }
}

impl Module<'_> {
    /// A compiler-generated private activation function identifies a Place image.
    /// Ordinary modules may end in arbitrary literal bytes.
    pub fn binding_candidates(
        &self,
    ) -> Result<Option<impl ExactSizeIterator<Item = BindingCandidate> + '_>, Malformed> {
        let mut activators = self
            .spans()
            .enumerate()
            .filter(|(i, _)| self.name(*i) == ACTIVATOR);
        let registration = self
            .entries()
            .find(|e| e.role == crate::EntryRole::Activation);
        let Some(_) = activators.next() else {
            return if registration.is_some() {
                Err(Malformed::Bindings)
            } else {
                Ok(None)
            };
        };
        if registration.is_none() || activators.next().is_some() {
            return Err(Malformed::Bindings);
        }
        let end = self
            .data()
            .len()
            .checked_sub(4)
            .ok_or(Malformed::Bindings)?;
        let count = u32::from_le_bytes(self.data()[end..].try_into().unwrap()) as usize;
        let width = count.checked_mul(WIDTH).ok_or(Malformed::Bindings)?;
        let start = end.checked_sub(width).ok_or(Malformed::Bindings)?;
        if start < self.literals().start
            || self
                .data_fixups()
                .any(|f| u64::from(f.site) + 8 > start as u64)
        {
            return Err(Malformed::Bindings);
        }
        let text_start = |offset: u32| {
            self.sections[6]
                .as_chunks::<SPAN>()
                .0
                .binary_search_by_key(&offset, |s| u32::from_le_bytes(s[..4].try_into().unwrap()))
                .is_ok()
        };
        let records = self.data()[start..end].chunks_exact(WIDTH);
        let mut previous = None;
        for record in records.clone() {
            let row = decode(record).ok_or(Malformed::Bindings)?;
            if previous.is_some_and(|p| p >= row.identity)
                || !text_start(row.adapter)
                || !row.align.is_power_of_two()
                || !row.size.is_multiple_of(row.align)
                || row.cleanup.is_some_and(|offset| !text_start(offset))
            {
                return Err(Malformed::Bindings);
            }
            previous = Some(row.identity);
        }
        Ok(Some(
            records.map(|r| decode(r).expect("validated binding record")),
        ))
    }
}

fn decode(record: &[u8]) -> Option<BindingCandidate> {
    let hash = |at| ContentHash(record[at..at + 32].try_into().unwrap());
    let word = |at| u32::from_le_bytes(record[at..at + 4].try_into().unwrap());
    let cleanup = word(112);
    Some(BindingCandidate {
        identity: hash(0),
        signature: hash(32),
        capture: hash(64),
        kind: RegistrationKind::from_word(word(96))?,
        adapter: word(100),
        size: word(104),
        align: word(108),
        cleanup: (cleanup != u32::MAX).then_some(cleanup),
        waits: match word(116) {
            0 => false,
            1 => true,
            _ => return None,
        },
    })
}
