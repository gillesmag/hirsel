pub mod clone;
pub mod element;
pub mod encode;
pub mod extent;
pub mod projection;

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Sequence {
    pub first: u64,
    pub count: u64,
    pub end: u64,
    pub last_start: u64,
}

impl Sequence {
    pub fn empty(at: u64) -> Self {
        Self {
            first: at,
            count: 0,
            end: at,
            last_start: at,
        }
    }

    pub fn accept(
        &mut self,
        start: u64,
        end: u64,
        width: crate::Width,
    ) -> Result<(), ReceiptError> {
        if start != self.end || end <= start {
            return Err(ReceiptError::Bounds);
        }
        let limit = width.max_blob();
        let count = self
            .count
            .checked_add(1)
            .filter(|&n| n <= limit)
            .ok_or(ReceiptError::Overflow)?;
        if end > limit {
            return Err(ReceiptError::Overflow);
        }
        self.count = count;
        self.last_start = start;
        self.end = end;
        Ok(())
    }

    pub fn completed<E>(
        &self,
        index: u64,
        mut checkpoint: impl FnMut() -> Result<(), E>,
        mut skip: impl FnMut(u64) -> Result<u64, E>,
    ) -> Result<Option<(u64, u64)>, E> {
        if index >= self.count {
            return Ok(None);
        }
        let mut start = self.first;
        for _ in 0..index {
            checkpoint()?;
            start = skip(start)?;
        }
        let end = if index == self.count - 1 {
            self.end
        } else {
            skip(start)?
        };
        Ok(Some((start, end)))
    }

    pub fn last(&self) -> Option<(u64, u64)> {
        (self.count != 0).then_some((self.last_start, self.end))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptError {
    Overflow,
    Bounds,
}

pub fn check_receipt(
    finished: bool,
    build_id: u64,
    start: u64,
    returned: [u64; 2],
) -> Result<(), ReceiptError> {
    if finished && returned == [build_id, start] {
        Ok(())
    } else {
        Err(ReceiptError::Bounds)
    }
}

/// Cursor and authority for one admitted compact block. The active word identifies
/// the frame that owns the next reservation. A failed operation poisons the root.
#[repr(C)]
pub struct WriteRoot {
    pub data: u64,
    pub width: u64,
    pub capacity: u64,
    pub used: u64,
    pub active: u64,
    pub failure: u64,
    pub build_id: u64,
}

pub const OVERFLOW: u64 = 1;
pub const BOUNDS: u64 = 2;

pub enum Reservation {
    Fits(u64),
    Overflow,
    Bounds,
}

pub fn reserved_end(used: u64, capacity: u64, count: u64) -> Option<u64> {
    used.checked_add(count).filter(|end| *end <= capacity)
}

impl WriteRoot {
    pub fn reserve(&mut self, frame: u64, count: u64) -> Reservation {
        if self.failure == OVERFLOW {
            return Reservation::Overflow;
        }
        if self.failure != 0 || frame == 0 || self.active != frame {
            self.failure = BOUNDS;
            return Reservation::Bounds;
        }
        let Some(end) = reserved_end(self.used, self.capacity, count) else {
            self.failure = OVERFLOW;
            return Reservation::Overflow;
        };
        let Some(at) = self.data.checked_add(self.used) else {
            self.failure = BOUNDS;
            return Reservation::Bounds;
        };
        self.used = end;
        Reservation::Fits(at)
    }
}

impl WriteRoot {
    fn poison(&mut self, error: ReceiptError) -> ReceiptError {
        if self.failure == OVERFLOW {
            return ReceiptError::Overflow;
        }
        self.failure = match error {
            ReceiptError::Overflow => OVERFLOW,
            ReceiptError::Bounds => BOUNDS,
        };
        error
    }
}

#[repr(C)]
pub struct SequenceFrame {
    pub root: u64,
    pub start: u64,
    pub sequence: Sequence,
    pub finished: u64,
}

impl crate::Scalar {
    pub const fn writer_leaf_code(self) -> u64 {
        match self {
            Self::Bool => 0,
            Self::Char => 3,
            s => s.size(),
        }
    }
}

pub fn leaf_scalar(code: u64) -> Option<crate::Scalar> {
    use crate::Scalar::*;
    Some(match code {
        0 => Bool,
        3 => Char,
        1 => U8,
        2 => U16,
        4 => U32,
        8 => U64,
        _ => return None,
    })
}

impl SequenceFrame {
    pub fn begin_append(
        &self,
        parent: u64,
        child: u64,
        root: &mut WriteRoot,
        header_words: u64,
    ) -> Result<Self, ReceiptError> {
        if root.failure == OVERFLOW {
            return Err(ReceiptError::Overflow);
        }
        if !self.active(parent, root)
            || child == 0
            || child == parent
            || root.used != self.sequence.end
            || !matches!(root.width, 2 | 4 | 8)
            || header_words > 2
        {
            return Err(root.poison(ReceiptError::Bounds));
        }
        let start = root.used;
        match root.reserve(parent, header_words * root.width) {
            Reservation::Fits(_) => {}
            Reservation::Overflow => return Err(ReceiptError::Overflow),
            Reservation::Bounds => return Err(ReceiptError::Bounds),
        }
        root.active = child;
        Ok(Self {
            root: self.root,
            start,
            sequence: Sequence::empty(root.used),
            finished: 0,
        })
    }

    pub fn receive_append(
        &mut self,
        parent: u64,
        child: &Self,
        root: &mut WriteRoot,
        receipt: [u64; 2],
    ) -> Result<(), ReceiptError> {
        if root.failure != 0
            || self.finished != 0
            || parent == 0
            || self.root != child.root
            || root.active != 0
        {
            return Err(root.poison(ReceiptError::Bounds));
        }
        let width = crate::Width::ALL
            .into_iter()
            .find(|w| w.bytes() == root.width)
            .ok_or_else(|| root.poison(ReceiptError::Bounds))?;
        check_receipt(child.finished == 1, root.build_id, child.start, receipt)
            .and_then(|()| self.sequence.accept(child.start, root.used, width))
            .map_err(|error| root.poison(error))?;
        root.active = parent;
        Ok(())
    }

    pub fn emit_leaf(
        &mut self,
        frame: u64,
        root: &mut WriteRoot,
        scalar: crate::Scalar,
        bits: u64,
        write: impl FnOnce(u64, usize, u64),
    ) -> Reservation {
        if root.failure == OVERFLOW {
            return Reservation::Overflow;
        }
        if self.finished != 0 || self.start != root.used {
            root.failure = BOUNDS;
            return Reservation::Bounds;
        }
        let size = scalar.size();
        let at = match root.reserve(frame, size) {
            Reservation::Fits(at) => at,
            error => return error,
        };
        if !scalar.valid_bits(bits) {
            root.failure = BOUNDS;
            return Reservation::Bounds;
        }
        write(at, size as usize, bits);
        self.finished = 1;
        root.active = 0;
        Reservation::Fits(self.start)
    }

    pub fn finish_text(&mut self, frame: u64, root: &mut WriteRoot) -> Reservation {
        match root.reserve(frame, 0) {
            Reservation::Fits(_) => {}
            other => return other,
        }
        let count = self
            .start
            .checked_add(root.width)
            .and_then(|first| root.used.checked_sub(first));
        if let Some(count) = count
            && matches!(root.width, 2 | 4 | 8)
            && self.finished == 0
            && (root.width == 8 || count < 1u64 << (8 * root.width))
        {
            self.finished = 1;
            root.active = 0;
            return Reservation::Fits(count);
        }
        root.failure = BOUNDS;
        Reservation::Bounds
    }

    pub fn active(&self, frame: u64, root: &WriteRoot) -> bool {
        frame != 0 && root.active == frame && root.failure == 0 && self.finished == 0
    }

    pub fn option(&self, range: Option<(u64, u64)>, root: &WriteRoot) -> Option<[u64; 5]> {
        let Some((start, end)) = range else {
            return Some([0; 5]);
        };
        if !matches!(root.width, 2 | 4 | 8)
            || start < self.sequence.first
            || end > self.sequence.end
            || self.sequence.end > root.used
            || root.used > root.capacity
        {
            return None;
        }
        root.data.checked_add(end)?;
        Some([
            1,
            root.data.checked_add(start)?,
            end.checked_sub(start)?,
            0,
            root.width,
        ])
    }

    pub fn last_option(&self, frame: u64, root: &WriteRoot) -> Option<[u64; 5]> {
        if !self.active(frame, root) {
            return None;
        }
        self.option(self.sequence.last(), root)
    }
}

impl SequenceFrame {
    pub fn finish_sequence<E>(
        &mut self,
        frame: u64,
        root: &mut WriteRoot,
        indexed: bool,
        mut fill: impl FnMut(u64, u64) -> Result<Option<u64>, E>,
    ) -> Result<Reservation, E> {
        if let result @ (Reservation::Overflow | Reservation::Bounds) = root.reserve(frame, 0) {
            return Ok(result);
        }
        let seq = self.sequence;
        let width = root.width;
        if !matches!(width, 2 | 4 | 8)
            || self.finished != 0
            || self.start.checked_add(2 * width) != Some(seq.first)
            || seq.end != root.used
            || seq.first > seq.end
            || root.data.checked_add(root.capacity).is_none()
        {
            root.failure = BOUNDS;
            return Ok(Reservation::Bounds);
        }
        let payload = seq.end - seq.first;
        let max = u64::MAX >> (64 - 8 * width);
        let trailer = if indexed {
            seq.count.checked_mul(width)
        } else {
            Some(0)
        };
        let Some(trailer) = trailer
            .filter(|n| seq.end.checked_add(*n).is_some_and(|end| end <= max) && seq.count <= max)
        else {
            root.failure = OVERFLOW;
            return Ok(Reservation::Overflow);
        };
        if let result @ (Reservation::Overflow | Reservation::Bounds) = root.reserve(frame, trailer)
        {
            return Ok(result);
        }
        if indexed {
            // Poison the build even if the caller catches loop interruption.
            root.failure = BOUNDS;
            let mut at = seq.first;
            for i in 0..seq.count {
                let Some(next) = fill(seq.end + i * width, at)? else {
                    return Ok(Reservation::Bounds);
                };
                if next <= at || next > seq.end {
                    return Ok(Reservation::Bounds);
                }
                at = next;
            }
            if at != seq.end {
                return Ok(Reservation::Bounds);
            }
            root.failure = 0;
        }
        self.finished = 1;
        root.active = 0;
        Ok(Reservation::Fits(payload))
    }
}

impl SequenceFrame {
    pub fn plain_window<E>(
        &self,
        frame: u64,
        root: &WriteRoot,
        index: Option<u64>,
        stride: u64,
        mut checkpoint: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<[u64; 3]>, E> {
        let seq = self.sequence;
        if !self.active(frame, root)
            || stride == 0
            || !matches!(root.width, 2 | 4 | 8)
            || seq.end > root.used
            || root.used > root.capacity
            || root.data.checked_add(seq.end).is_none()
            || seq
                .end
                .checked_sub(seq.first)
                .is_none_or(|len| seq.count.checked_mul(stride) != Some(len))
            || seq.count > 0 && seq.last_start.checked_add(stride) != Some(seq.end)
        {
            return Ok(None);
        }
        let start = match index {
            Some(i) if i < seq.count => {
                let mut at = seq.first;
                for _ in 0..i {
                    checkpoint()?;
                    at += stride;
                }
                at
            }
            None if seq.count != 0 => seq.last_start,
            _ => return Ok(Some([0; 3])),
        };
        Ok(Some([root.data + start, stride, stride]))
    }
}

const CASE_SELECTED: u64 = 1u64 << 63;

fn expected_cursor(is_variant: bool, case: u64, field: u64) -> u64 {
    if is_variant {
        CASE_SELECTED | (case << 32) | field
    } else {
        field
    }
}

impl SequenceFrame {
    pub fn select_case(
        &mut self,
        frame: u64,
        root: &mut WriteRoot,
        case: u64,
        tag_width: u64,
        write: impl FnOnce(u64, usize, u64),
    ) -> Reservation {
        if root.failure == OVERFLOW {
            return Reservation::Overflow;
        }
        if !self.active(frame, root)
            || self.sequence.count != 0
            || self.start != root.used
            || !matches!(tag_width, 1 | 2 | 4)
            || case >= (1u64 << 24)
        {
            root.failure = BOUNDS;
            return Reservation::Bounds;
        }
        let at = match root.reserve(frame, tag_width) {
            Reservation::Fits(at) => at,
            other => return other,
        };
        write(at, tag_width as usize, case);
        self.sequence.count = CASE_SELECTED | (case << 32);
        Reservation::Fits(at)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin_field(
        &self,
        parent: u64,
        child: u64,
        root: &mut WriteRoot,
        is_variant: bool,
        case: u64,
        field: u64,
        header_words: u64,
    ) -> Result<Self, ReceiptError> {
        if root.failure == OVERFLOW {
            return Err(ReceiptError::Overflow);
        }
        if !self.active(parent, root)
            || child == 0
            || child == parent
            || self.sequence.count != expected_cursor(is_variant, case, field)
            || !matches!(root.width, 2 | 4 | 8)
            || header_words > 2
        {
            return Err(root.poison(ReceiptError::Bounds));
        }
        let start = root.used;
        match root.reserve(parent, header_words * root.width) {
            Reservation::Fits(_) => {}
            Reservation::Overflow => return Err(ReceiptError::Overflow),
            Reservation::Bounds => return Err(ReceiptError::Bounds),
        }
        root.active = child;
        Ok(Self {
            root: self.root,
            start,
            sequence: Sequence::empty(root.used),
            finished: 0,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn receive_field(
        &mut self,
        parent: u64,
        child: &Self,
        root: &mut WriteRoot,
        is_variant: bool,
        case: u64,
        field: u64,
        receipt: [u64; 2],
    ) -> Result<(), ReceiptError> {
        if root.failure != 0
            || self.finished != 0
            || parent == 0
            || self.root != child.root
            || root.active != 0
            || self.sequence.count != expected_cursor(is_variant, case, field)
        {
            return Err(root.poison(ReceiptError::Bounds));
        }
        check_receipt(child.finished == 1, root.build_id, child.start, receipt)
            .map_err(|error| root.poison(error))?;
        self.sequence.count += 1;
        root.active = parent;
        Ok(())
    }

    pub fn check_field(
        &self,
        frame: u64,
        root: &mut WriteRoot,
        is_variant: bool,
        case: u64,
        field: u64,
    ) -> Reservation {
        if root.failure == OVERFLOW {
            return Reservation::Overflow;
        }
        if !self.active(frame, root)
            || self.sequence.count != expected_cursor(is_variant, case, field)
        {
            root.failure = BOUNDS;
            return Reservation::Bounds;
        }
        Reservation::Fits(0)
    }

    pub fn advance_field(&mut self) {
        self.sequence.count += 1;
    }

    pub fn finish_record(
        &mut self,
        frame: u64,
        root: &mut WriteRoot,
        is_variant: bool,
        case: u64,
        fields: u64,
    ) -> Reservation {
        match root.reserve(frame, 0) {
            Reservation::Fits(_) => {}
            other => return other,
        }
        if self.finished != 0 || self.sequence.count != expected_cursor(is_variant, case, fields) {
            root.failure = BOUNDS;
            return Reservation::Bounds;
        }
        self.finished = 1;
        root.active = 0;
        Reservation::Fits(self.start)
    }

    pub fn finish_plain(&mut self, frame: u64, root: &mut WriteRoot) -> Reservation {
        if root.failure == OVERFLOW {
            return Reservation::Overflow;
        }
        if !self.active(frame, root) || self.finished != 0 {
            root.failure = BOUNDS;
            return Reservation::Bounds;
        }
        self.finished = 1;
        root.active = 0;
        Reservation::Fits(self.start)
    }
}
