use super::*;
use hirsel_core_layout::{Body as RowBody, Encoding, FieldTy, Layout, Repr, TypeRef, Width};

fn invalid() -> Error {
    Error::Invalid("invalid compact literal for locator target".into())
}

struct Bytes<'a> {
    data: &'a [u8],
    width: Width,
    at: usize,
    end: usize,
}

impl Bytes<'_> {
    fn take(&mut self, len: usize) -> Result<&[u8], Error> {
        let start = self.at;
        self.at = start
            .checked_add(len)
            .filter(|n| *n <= self.end)
            .ok_or_else(invalid)?;
        Ok(&self.data[start..self.at])
    }

    fn word(&mut self, size: usize) -> Result<u64, Error> {
        let mut bytes = [0; 8];
        bytes[..size].copy_from_slice(self.take(size)?);
        Ok(u64::from_le_bytes(bytes))
    }

    fn count(&mut self) -> Result<usize, Error> {
        usize::try_from(self.word(self.width.bytes() as usize)?).map_err(|_| invalid())
    }
}

enum Task<'a> {
    Field(&'a FieldTy),
    Row(TypeRef),
    Remember(TypeRef, usize),
    Repeat {
        elem: &'a FieldTy,
        remaining: u64,
        previous: Option<usize>,
        first: usize,
        table: Option<usize>,
    },
    End {
        end: usize,
        resume: usize,
        outer: usize,
        exact: bool,
    },
}

pub(super) fn check(
    c: &Ctx,
    to: AddressId,
    id: StaticId,
    at: u64,
    budget: &Debit<'_>,
) -> Result<(), Error> {
    let (data, width) =
        c.m.statics
            .get(id.index())
            .and_then(Static::compact_window)
            .ok_or_else(invalid)?;
    let target = c.ats.get(to.index()).ok_or_else(invalid)?;
    let places::At::Field(field) = places::unwrap(c.m, target.at.clone()) else {
        return Err(invalid());
    };
    let ty = match &field {
        FieldTy::Locator(t) => &**t,
        FieldTy::Text | FieldTy::SeqSpan(_) | FieldTy::IndexedSpan(_) | FieldTy::FixedSpan(_) => {
            &field
        }
        _ => return Err(invalid()),
    };
    let mut bytes = Bytes {
        data,
        width,
        at: usize::try_from(at).map_err(|_| invalid())?,
        end: data.len(),
    };
    if bytes.at > bytes.end {
        return Err(invalid());
    }
    let scratch = budget.scratch();
    let mut verified = std::collections::HashMap::new();
    let mut work = Vec::new();
    scratch.reserve(&mut work, 1)?;
    work.push(Task::Field(ty));
    while let Some(task) = work.pop() {
        scratch.charge_slots(1)?;
        scratch.reserve(&mut work, 3)?;
        match task {
            Task::End {
                end,
                resume,
                outer,
                exact,
            } => {
                if bytes.at > end || exact && bytes.at != end {
                    return Err(invalid());
                }
                bytes.at = resume;
                bytes.end = outer;
            }
            Task::Repeat {
                elem,
                remaining,
                previous,
                first,
                table,
            } => {
                if remaining == 0 || table.is_none() && previous == Some(bytes.at) {
                    continue;
                }
                let next = if let Some(table) = table {
                    let mut entry = Bytes {
                        data,
                        width,
                        at: table,
                        end: data.len(),
                    };
                    if entry.count()? != bytes.at - first {
                        return Err(invalid());
                    }
                    Some(entry.at)
                } else {
                    None
                };
                work.push(Task::Repeat {
                    elem,
                    remaining: remaining - 1,
                    previous: Some(bytes.at),
                    first,
                    table: next,
                });
                work.push(Task::Field(elem));
            }
            Task::Field(FieldTy::Inline(t)) => work.push(Task::Row(*t)),
            Task::Field(FieldTy::Scalar(s)) => {
                let bits = bytes.word(s.size() as usize)?;
                if !s.valid_bits(bits) {
                    return Err(invalid());
                }
            }
            Task::Field(FieldTy::Text) => {
                let len = bytes.count()?;
                std::str::from_utf8(bytes.take(len)?).map_err(|_| invalid())?;
            }
            Task::Field(FieldTy::Link(t)) => {
                let at = bytes.at;
                let distance = bytes.count()?;
                if distance == 0 {
                    return Err(invalid());
                }
                work.push(Task::End {
                    end: at,
                    resume: bytes.at,
                    outer: bytes.end,
                    exact: false,
                });
                bytes.at = at.checked_sub(distance).ok_or_else(invalid)?;
                bytes.end = at;
                work.push(Task::Row(*t));
            }
            Task::Field(FieldTy::Array(elem, n)) => {
                work.push(Task::Repeat {
                    elem,
                    remaining: *n,
                    previous: None,
                    first: bytes.at,
                    table: None,
                });
            }
            Task::Field(FieldTy::FixedSpan(elem)) => {
                let n = bytes.count()?;
                work.push(Task::Repeat {
                    elem,
                    remaining: n as u64,
                    previous: None,
                    first: bytes.at,
                    table: None,
                });
            }
            Task::Field(f @ (FieldTy::SeqSpan(elem) | FieldTy::IndexedSpan(elem))) => {
                let count = bytes.count()?;
                let len = bytes.count()?;
                let first = bytes.at;
                bytes.take(len)?;
                let end = bytes.at;
                let table = if matches!(f, FieldTy::IndexedSpan(_)) {
                    bytes.take(
                        count
                            .checked_mul(width.bytes() as usize)
                            .ok_or_else(invalid)?,
                    )?;
                    Some(end)
                } else {
                    None
                };
                work.push(Task::End {
                    end,
                    resume: bytes.at,
                    outer: bytes.end,
                    exact: true,
                });
                bytes.at = first;
                bytes.end = end;
                work.push(Task::Repeat {
                    elem,
                    remaining: count as u64,
                    previous: None,
                    first,
                    table,
                });
            }
            Task::Remember(t, start) => {
                scratch.allocation::<((TypeRef, usize), usize)>(1)?;
                verified.insert((t, start), bytes.at);
            }
            Task::Row(t) => {
                if let Some(&end) = verified.get(&(t, bytes.at)) {
                    if end > bytes.end {
                        return Err(invalid());
                    }
                    bytes.at = end;
                    continue;
                }
                work.push(Task::Remember(t, bytes.at));
                let row = &c.m.types[t.index()];
                let recipe = &c.recipes[t.index()];
                let fields = match &row.body {
                    RowBody::Record(fields) => fields,
                    RowBody::Variant(cases) => {
                        let start = bytes.at;
                        let case = match &recipe.layout {
                            Layout::Compact(set) => {
                                let tag = set.at(width).tag.ok_or_else(invalid)?;
                                let word = bytes.word(tag.width as usize)?;
                                if matches!(tag.encoding, Encoding::Niche { .. }) && word != 0 {
                                    bytes.at = start;
                                }
                                if tag.encoding == Encoding::Direct {
                                    usize::try_from(word).map_err(|_| invalid())?
                                } else {
                                    hirsel_core_layout::case_of(&tag, word) as usize
                                }
                            }
                            Layout::Fixed(_) if row.repr == Repr::Own => {
                                let size =
                                    usize::try_from(recipe.logical_size.ok_or_else(invalid)?)
                                        .map_err(|_| invalid())?;
                                let end = start
                                    .checked_add(size)
                                    .filter(|&n| n <= bytes.end)
                                    .ok_or_else(invalid)?;
                                work.push(Task::End {
                                    end,
                                    resume: end,
                                    outer: bytes.end,
                                    exact: false,
                                });
                                bytes.end = end;
                                usize::try_from(bytes.word(8)?).map_err(|_| invalid())?
                            }
                            _ => return Err(invalid()),
                        };
                        &cases.get(case).ok_or_else(invalid)?.fields
                    }
                };
                scratch.reserve(&mut work, fields.len())?;
                work.extend(fields.iter().rev().map(|f| Task::Field(&f.ty)));
            }
            Task::Field(_) => return Err(invalid()),
        }
    }
    Ok(())
}
