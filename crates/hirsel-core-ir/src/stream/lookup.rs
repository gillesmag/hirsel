use super::{Error, Frame, HEAD, Phase, Region, Sequence};
use hirsel_core_layout::{FieldTy, Width};

pub trait ReadBase {
    fn read(&self, offset: u64, bytes: &mut [u8]);
}

#[repr(C)]
pub struct Locator<B> {
    base: B,
    len: u64,
    at: u64,
    width: u64,
}

impl<B: ReadBase> Locator<B> {
    pub(super) fn published(base: B, len: u64, width: Width) -> Self {
        Self {
            base,
            len,
            at: 0,
            width: width.bytes(),
        }
    }

    pub fn width(&self) -> u64 {
        self.width
    }

    pub fn read(&self, offset: u64, bytes: &mut [u8]) -> Result<(), Error> {
        let start = self.at.checked_add(offset).ok_or(Error::Bounds)?;
        if start > self.len || bytes.len() as u64 > self.len - start {
            return Err(Error::Bounds);
        }
        self.base.read(start, bytes);
        Ok(())
    }
}

impl<'r, R: Region> Frame<'_, 'r, R> {
    pub(super) fn sequence(&self) -> Result<Sequence, Error> {
        if let Some(error) = self.root.error.get() {
            return Err(error);
        }
        match *self.phase {
            Phase::Sequence(seq) => Ok(seq),
            _ => Err(Error::InvalidTransition),
        }
    }

    fn published(&self, start: u64, end: u64) -> Locator<R::ReadBase<'r>> {
        Locator::published(
            self.root.region.read_base(&self.root.block, HEAD + start),
            end - start,
            self.layout.width,
        )
    }

    pub fn last_completed(&self) -> Result<Option<Locator<R::ReadBase<'r>>>, Error> {
        let seq = self.sequence()?;
        Ok(seq.last().map(|(start, end)| self.published(start, end)))
    }

    pub fn completed(&self, index: u64) -> Result<Option<Locator<R::ReadBase<'r>>>, Error> {
        let seq = self.sequence()?;
        let (FieldTy::SeqSpan(elem) | FieldTy::IndexedSpan(elem)) = self.ty else {
            return Err(Error::InvalidTransition);
        };
        let skip = |at| {
            self.layout
                .skip(elem, at, seq.end, &|p, n| self.root.read_word(p, n))
        };
        let range =
            self.root
                .check(seq.completed(index, || self.root.region.checkpoint(), skip))?;
        Ok(range.map(|(start, end)| self.published(start, end)))
    }
}
