use crate::{Encoding, FieldTy, Layout, RecipeRow, Size, Width};
use std::collections::HashMap;

const FIXED: u64 = 0;
const COUNTED: u64 = 1;
const SEQUENCE: u64 = 2;
const INDEXED: u64 = 3;
const INLINE: u64 = 4;

fn size(recipes: &[RecipeRow], field: &FieldTy, w: Width) -> Option<Size> {
    Some(match field {
        FieldTy::Scalar(s) => Size::Fixed(s.size()),
        FieldTy::Array(e, count) => {
            let Size::Fixed(stride) = size(recipes, e, w)? else {
                return None;
            };
            Size::Fixed(stride.checked_mul(*count)?)
        }
        FieldTy::Text => Size::FixedSpan { stride: 1 },
        FieldTy::SeqSpan(_) => Size::SeqSpan,
        FieldTy::IndexedSpan(_) => Size::IndexedSpan,
        FieldTy::FixedSpan(e) => {
            let Size::Fixed(stride) = size(recipes, e, w)? else {
                return None;
            };
            Size::FixedSpan { stride }
        }
        FieldTy::Inline(t) => {
            let r = recipes.get(t.index())?;
            match &r.layout {
                Layout::Compact(c) => c.at(w).fixed_extent.map_or(Size::Inline(*t), Size::Fixed),
                Layout::Fixed(_) => Size::Fixed(r.logical_size?),
            }
        }
        _ => return None,
    })
}

pub fn lookup_table(
    rows: &[crate::Row],
    recipes: &[RecipeRow],
    output: crate::TypeRef,
) -> Option<Vec<u8>> {
    let [field] = rows.get(output.index())?.fields(Some(1))? else {
        return None;
    };
    let FieldTy::View(payload) = &field.ty else {
        return None;
    };
    let FieldTy::Locator(target) = &**payload else {
        return None;
    };
    table(recipes, target)
}

pub fn table(recipes: &[RecipeRow], element: &FieldTy) -> Option<Vec<u8>> {
    let mut words = vec![0; 3];
    for w in Width::ALL {
        let mut entries = HashMap::new();
        let mut pending = vec![(w.index(), size(recipes, element, w)?)];
        while let Some((patch, size)) = pending.pop() {
            if let Some(&known) = entries.get(&size) {
                words[patch] = known;
                continue;
            }
            let at = words.len() as u64;
            entries.insert(size.clone(), at);
            words[patch] = at;
            match size {
                Size::Fixed(n) => words.extend([FIXED, n]),
                Size::FixedSpan { stride } => words.extend([COUNTED, stride]),
                Size::SeqSpan => words.push(SEQUENCE),
                Size::IndexedSpan => words.push(INDEXED),
                Size::Inline(t) => {
                    let Layout::Compact(set) = &recipes.get(t.index())?.layout else {
                        return None;
                    };
                    let recipe = set.at(w);
                    if let Some(n) = recipe.fixed_extent {
                        words.extend([FIXED, n]);
                        continue;
                    }
                    if recipe
                        .tag
                        .is_some_and(|t| t.encoding != Encoding::Direct || t.offset != 0)
                    {
                        return None;
                    }
                    words.extend([
                        INLINE,
                        recipe.tag.map_or(0, |t| t.width),
                        recipe.fields.len() as u64,
                    ]);
                    let cases = words.len();
                    words.resize(cases + recipe.fields.len(), 0);
                    for (i, fields) in recipe.fields.iter().enumerate() {
                        words[cases + i] = words.len() as u64;
                        words.push(fields.len() as u64);
                        for f in fields {
                            pending.push((words.len(), f.size.clone()));
                            words.push(0);
                        }
                    }
                }
            }
        }
    }
    Some(words.into_iter().flat_map(u64::to_le_bytes).collect())
}

pub fn skip(
    table: &[u8],
    width: u64,
    at: u64,
    end: u64,
    read: impl Fn(u64, usize) -> u64,
) -> Option<u64> {
    struct Walk<'a, F> {
        table: &'a [u8],
        width: u64,
        at: u64,
        end: u64,
        read: F,
    }
    impl<F: Fn(u64, usize) -> u64> Walk<'_, F> {
        fn entry(&self, n: u64) -> Option<u64> {
            let i = usize::try_from(n).ok()?.checked_mul(8)?;
            Some(u64::from_le_bytes(
                self.table.get(i..i.checked_add(8)?)?.try_into().ok()?,
            ))
        }
        fn take(&mut self, n: u64) -> Option<u64> {
            let at = self.at;
            self.at = at.checked_add(n).filter(|e| *e <= self.end)?;
            Some(at)
        }
        fn word(&mut self, n: u64) -> Option<u64> {
            let at = self.take(n)?;
            Some((self.read)(at, n as usize))
        }
        fn field(&mut self, p: u64) -> Option<()> {
            match self.entry(p)? {
                FIXED => {
                    self.take(self.entry(p + 1)?)?;
                }
                COUNTED => {
                    let count = self.word(self.width)?;
                    self.take(count.checked_mul(self.entry(p + 1)?)?)?;
                }
                op @ (SEQUENCE | INDEXED) => {
                    let count = self.word(self.width)?;
                    let len = self.word(self.width)?;
                    self.take(len)?;
                    if op == INDEXED {
                        self.take(count.checked_mul(self.width)?)?;
                    }
                }
                INLINE => {
                    let tag = self.entry(p + 1)?;
                    let case = if tag == 0 { 0 } else { self.word(tag)? };
                    if case >= self.entry(p + 2)? {
                        return None;
                    }
                    let fields = self.entry(p + 3 + case)?;
                    for i in 0..self.entry(fields)? {
                        self.field(self.entry(fields + 1 + i)?)?;
                    }
                }
                _ => return None,
            }
            Some(())
        }
    }
    let choice = match width {
        2 => 0,
        4 => 1,
        8 => 2,
        _ => return None,
    };
    let mut walk = Walk {
        table,
        width,
        at,
        end,
        read,
    };
    walk.field(walk.entry(choice)?)?;
    Some(walk.at)
}

pub fn close_table(
    rows: &[crate::Row],
    recipes: &[RecipeRow],
    row: crate::TypeRef,
) -> Option<Vec<u8>> {
    match super::clone::locator_target(rows, row)? {
        FieldTy::SeqSpan(_) => Some(u64::MAX.to_le_bytes().to_vec()),
        FieldTy::IndexedSpan(e) => table(recipes, e),
        _ => None,
    }
}

pub fn plain_stride(
    rows: &[crate::Row],
    recipes: &[RecipeRow],
    row: crate::TypeRef,
) -> Option<u64> {
    let (FieldTy::SeqSpan(e) | FieldTy::IndexedSpan(e)) = super::clone::locator_target(rows, row)?
    else {
        return None;
    };
    match &**e {
        FieldTy::Scalar(s) => Some(s.size()),
        FieldTy::Inline(t) if rows.get(t.index())?.repr == crate::Repr::Own => {
            recipes.get(t.index())?.logical_size.filter(|s| *s != 0)
        }
        _ => None,
    }
}

pub fn offsets_table(
    rows: &[crate::Row],
    recipes: &[RecipeRow],
    input: crate::TypeRef,
) -> Option<Vec<u8>> {
    match super::clone::locator_target(rows, input)? {
        FieldTy::SeqSpan(elem) => table(recipes, elem),
        FieldTy::FixedSpan(elem) if **elem == FieldTy::Scalar(crate::Scalar::U64) => {
            Some(Vec::from(u64::MAX.to_le_bytes()))
        }
        _ => None,
    }
}

pub struct OffsetSource {
    pub count: u64,
    pub first: u64,
    pub end: u64,
    pub copy: bool,
}

impl OffsetSource {
    pub fn read(
        table: &[u8],
        width: u64,
        at: u64,
        len: u64,
        read: impl Fn(u64, usize) -> u64,
    ) -> Option<Self> {
        if !matches!(width, 2 | 4 | 8) {
            return None;
        }
        let second = at.checked_add(width).filter(|n| *n <= len)?;
        let count = read(at, width as usize);
        let copy = table == u64::MAX.to_le_bytes();
        let (first, size) = if copy {
            (second, count.checked_mul(8)?)
        } else {
            let first = second.checked_add(width).filter(|n| *n <= len)?;
            (first, read(second, width as usize))
        };
        let end = first.checked_add(size).filter(|n| *n <= len)?;
        Some(Self {
            count,
            first,
            end,
            copy,
        })
    }
    pub fn allocation_size(&self) -> Option<u64> {
        self.count.checked_mul(8)?.checked_add(24)
    }
}
