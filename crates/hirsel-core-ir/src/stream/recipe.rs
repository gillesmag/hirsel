use crate::decode::{Debit, DecodeError, DecodeResult};

use hirsel_core_layout::{Body, Field, FieldTy, Layout, RecipeRow, Repr, Row, TypeRef, Width};

use super::Error;

#[derive(Clone, Copy, PartialEq)]
enum Visit {
    Inline,
    Done,
}

pub struct StreamLayout<'a> {
    pub(super) root: FieldTy,
    pub(super) width: Width,
    pub(super) shapes: &'a [Row],
    recipes: &'a [RecipeRow],
}

impl<'a> StreamLayout<'a> {
    pub fn new(
        shapes: &'a [Row],
        recipes: &'a [RecipeRow],
        root: FieldTy,
        budget: &Debit<'_>,
    ) -> Result<Self, Error> {
        let width = match &root {
            FieldTy::Inline(t) => match shapes.get(t.index()).map(|r| r.repr) {
                Some(Repr::Compact(width)) => width,
                _ => return Err(Error::InvalidLayout),
            },
            FieldTy::Text | FieldTy::SeqSpan(_) | FieldTy::IndexedSpan(_) => Width::U64,
            _ => return Err(Error::InvalidLayout),
        };
        let layout = Self {
            root,
            width,
            shapes,
            recipes,
        };
        Self::check_frame(shapes, recipes, &layout.root, width, budget).map_err(|e| match e {
            DecodeError::Limit(_) => Error::Interrupted,
            _ => Error::InvalidLayout,
        })?;
        Ok(layout)
    }

    pub(crate) fn check_frame(
        shapes: &'a [Row],
        recipes: &[RecipeRow],
        field: &FieldTy,
        width: Width,
        scratch: &Debit<'_>,
    ) -> DecodeResult<()> {
        const INVALID: DecodeError = DecodeError::Malformed("invalid writer element layout");
        enum Step<'a> {
            Field(&'a FieldTy, bool),
            End(TypeRef),
        }
        let mut roots = Vec::new();
        scratch.reserve(&mut roots, 1)?;
        roots.push(field);
        let mut states = Vec::new();
        scratch.reserve(&mut states, shapes.len())?;
        states.resize(shapes.len(), None);
        let mut work = Vec::new();
        while let Some(root) = roots.pop() {
            scratch.reserve(&mut work, 1)?;
            work.push(Step::Field(root, true));
            while let Some(step) = work.pop() {
                scratch.poll()?;
                let (ty, element) = match step {
                    Step::End(t) => {
                        states[t.index()] = Some(Visit::Done);
                        continue;
                    }
                    Step::Field(ty, element) => (ty, element),
                };
                match ty {
                    FieldTy::Scalar(_) | FieldTy::Text => {}
                    FieldTy::Inline(t) => {
                        let row = shapes.get(t.index()).ok_or(INVALID)?;
                        let packed = row.repr == Repr::Own && element;
                        if !packed && !matches!(row.repr, Repr::Compact(_)) {
                            return Err(INVALID);
                        }
                        match states[t.index()] {
                            Some(Visit::Inline) => return Err(INVALID),
                            Some(Visit::Done) => continue,
                            None => {}
                        }
                        let layout = &recipes.get(t.index()).ok_or(INVALID)?.layout;
                        let valid = match (&row.body, layout, packed) {
                            (Body::Record(fields), Layout::Fixed(_), true) => {
                                !fields.is_empty()
                                    && fields.iter().all(|f| match f.ty {
                                        FieldTy::Scalar(_) => true,
                                        FieldTy::Inline(t) => shapes
                                            .get(t.index())
                                            .is_some_and(|r| r.repr == Repr::Own),
                                        _ => false,
                                    })
                            }
                            (Body::Record(fields), Layout::Compact(_), false) => !fields.is_empty(),
                            (Body::Variant(cases), Layout::Compact(_), false) => !cases.is_empty(),
                            _ => false,
                        };
                        if !valid {
                            return Err(INVALID);
                        }
                        states[t.index()] = Some(Visit::Inline);
                        scratch.reserve(&mut work, 1)?;
                        work.push(Step::End(*t));
                        let mut push = |fields: &'a [Field]| -> DecodeResult<()> {
                            scratch.reserve(&mut work, fields.len())?;
                            work.extend(fields.iter().map(|f| Step::Field(&f.ty, packed)));
                            Ok(())
                        };
                        match &row.body {
                            Body::Record(fields) => push(fields)?,
                            Body::Variant(cases) => {
                                cases.iter().try_for_each(|c| push(&c.fields))?
                            }
                        }
                    }
                    FieldTy::FixedSpan(elem) => {
                        if fixed_extent(recipes, width, elem).is_none_or(|n| n == 0) {
                            return Err(INVALID);
                        }
                        scratch.reserve(&mut work, 1)?;
                        work.push(Step::Field(elem, true));
                    }
                    FieldTy::SeqSpan(elem) | FieldTy::IndexedSpan(elem) => {
                        scratch.reserve(&mut roots, 1)?;
                        roots.push(elem);
                    }
                    _ => return Err(INVALID),
                }
            }
        }
        Ok(())
    }

    pub(super) fn fields(&self, t: TypeRef, case: usize) -> &'a [Field] {
        match &self.shapes[t.index()].body {
            Body::Record(fields) => fields,
            Body::Variant(cases) => &cases[case].fields,
        }
    }

    pub(super) fn fixed_extent(&self, ty: &FieldTy) -> Option<u64> {
        fixed_extent(self.recipes, self.width, ty)
    }

    pub(super) fn validate_packed(&self, ty: &FieldTy, bytes: &mut &[u8]) -> Result<(), Error> {
        match ty {
            FieldTy::Scalar(s) => {
                let bits = take_word(bytes, s.size())?;
                if !s.valid_bits(bits) {
                    return Err(Error::InvalidValue);
                }
            }
            FieldTy::Inline(t) => {
                let case = match &self.shapes[t.index()].body {
                    Body::Record(_) => 0,
                    Body::Variant(cases) => {
                        let case = take_word(bytes, hirsel_core_layout::tag_width(cases.len()))?;
                        if case >= cases.len() as u64 {
                            return Err(Error::InvalidValue);
                        }
                        case as usize
                    }
                };
                for field in self.fields(*t, case) {
                    self.validate_packed(&field.ty, bytes)?;
                }
            }
            _ => return Err(Error::InvalidLayout),
        }
        Ok(())
    }

    pub(super) fn skip(
        &self,
        ty: &FieldTy,
        at: u64,
        end: u64,
        word: &dyn Fn(u64, u64) -> u64,
    ) -> Result<u64, Error> {
        let advance = |at, len| checked_end(at, len, end);
        if let Some(size) = self.fixed_extent(ty) {
            return advance(at, size);
        }
        let w = self.width.bytes();
        match ty {
            FieldTy::Text | FieldTy::FixedSpan(_) => {
                let data = advance(at, w)?;
                let stride = match ty {
                    FieldTy::FixedSpan(elem) => {
                        self.fixed_extent(elem).ok_or(Error::InvalidLayout)?
                    }
                    _ => 1,
                };
                let bytes = word(at, w).checked_mul(stride).ok_or(Error::Bounds)?;
                advance(data, bytes)
            }
            FieldTy::SeqSpan(_) | FieldTy::IndexedSpan(_) => {
                let data = advance(at, 2 * w)?;
                let data_end = advance(data, word(at + w, w))?;
                if matches!(ty, FieldTy::IndexedSpan(_)) {
                    advance(data_end, word(at, w).checked_mul(w).ok_or(Error::Bounds)?)
                } else {
                    Ok(data_end)
                }
            }
            FieldTy::Inline(t) => {
                let (case, mut start) = match &self.shapes[t.index()].body {
                    Body::Record(_) => (0, at),
                    Body::Variant(cases) => {
                        let size = hirsel_core_layout::tag_width(cases.len());
                        let data = advance(at, size)?;
                        let case = word(at, size);
                        if case >= cases.len() as u64 {
                            return Err(Error::Bounds);
                        }
                        (case as usize, data)
                    }
                };
                for field in self.fields(*t, case) {
                    start = self.skip(&field.ty, start, end, word)?;
                }
                Ok(start)
            }
            _ => Err(Error::InvalidLayout),
        }
    }
}

fn fixed_extent(recipes: &[RecipeRow], width: Width, ty: &FieldTy) -> Option<u64> {
    match ty {
        FieldTy::Scalar(s) => Some(s.size()),
        FieldTy::Inline(t) => {
            let recipe = recipes.get(t.index())?;
            match &recipe.layout {
                Layout::Fixed(_) => recipe.logical_size,
                Layout::Compact(c) => c.at(width).fixed_extent,
            }
        }
        _ => None,
    }
}

fn checked_end(at: u64, len: u64, end: u64) -> Result<u64, Error> {
    at.checked_add(len)
        .filter(|&p| p <= end)
        .ok_or(Error::Bounds)
}

fn take_word(bytes: &mut &[u8], len: u64) -> Result<u64, Error> {
    let (word, rest) = bytes
        .split_at_checked(len as usize)
        .ok_or(Error::InvalidValue)?;
    *bytes = rest;
    let mut bits = [0; 8];
    bits[..word.len()].copy_from_slice(word);
    Ok(u64::from_le_bytes(bits))
}
