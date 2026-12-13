use super::{
    clone::{self, locator_target},
    extent,
};
use crate::{Body, Encoding, FieldTy, Layout, Pos, RecipeRow, Row, TypeRef, Width};

fn push(program: &mut Vec<u8>, word: u64) {
    program.extend(word.to_le_bytes());
}

pub fn table(
    rows: &[Row],
    recipes: &[RecipeRow],
    input: TypeRef,
    output: TypeRef,
    case: u32,
    field: u32,
) -> Option<Vec<u8>> {
    let FieldTy::Inline(parent) = locator_target(rows, input)? else {
        return None;
    };
    let row = rows.get(parent.index())?;
    let fields = match &row.body {
        Body::Record(fields) if case == 0 => fields,
        Body::Variant(cases) => &cases.get(case as usize)?.fields,
        _ => return None,
    };
    let ty = &fields.get(field as usize)?.ty;
    let target = locator_target(rows, output)?;
    let link = match (ty, target) {
        (ty, target) if ty == target => false,
        (FieldTy::Link(t), FieldTy::Inline(target)) if t == target => true,
        (FieldTy::Inline(t), FieldTy::Inline(target)) => {
            let optional = rows.get(t.index())?;
            if !matches!(optional.repr, crate::Repr::Compact(_)) {
                return None;
            }
            let Body::Variant(cases) = &optional.body else {
                return None;
            };
            let [none, some] = cases.as_slice() else {
                return None;
            };
            if !none.fields.is_empty()
                || !matches!(some.fields.as_slice(),[f] if f.ty == FieldTy::Link(*target))
            {
                return None;
            }
            true
        }
        _ => return None,
    };
    let Layout::Compact(layout) = &recipes.get(parent.index())?.layout else {
        return None;
    };
    let mut program = vec![0; 32];
    for width in Width::ALL {
        let start = program.len() as u64;
        let slot = 8 * width.index();
        program[slot..slot + 8].copy_from_slice(&start.to_le_bytes());
        let recipe = layout.at(width);
        let (tag, expected) = match recipe.tag {
            Some(tag) if tag.offset == 0 && tag.encoding == Encoding::Direct => {
                (tag.width, u64::from(case))
            }
            Some(tag)
                if matches!(tag.encoding, Encoding::Niche {dataful, start:0, first, last} if dataful == case && first == last)
                    && tag.offset == 0 =>
            {
                (tag.width, u64::MAX)
            }
            Some(_) => return None,
            None => (0, 0),
        };
        push(&mut program, tag);
        push(&mut program, expected);
        push(&mut program, u64::from(link));
        let positions = recipe.fields.get(case as usize)?;
        let mut current = field as usize;
        let mut predecessors = vec![];
        loop {
            match positions.get(current)?.pos {
                Pos::At(n) => {
                    push(&mut program, n);
                    break;
                }
                Pos::After { field, plus } => {
                    let before = field as usize;
                    if before >= current {
                        return None;
                    }
                    predecessors.push((before, plus));
                    current = before;
                }
            }
        }
        push(&mut program, predecessors.len() as u64);
        for (index, plus) in predecessors.into_iter().rev() {
            let previous = extent::table(recipes, &fields[index].ty)?;
            push(&mut program, plus);
            push(&mut program, previous.len() as u64);
            program.extend(previous);
        }
    }
    let output_plan = program.len() as u64;
    program[24..32].copy_from_slice(&output_plan.to_le_bytes());
    if link {
        program.extend(u64::MAX.to_le_bytes());
    } else {
        program.extend(clone::clone_table(rows, recipes, output)?);
    }
    Some(program)
}

pub fn range(
    program: &[u8],
    width: u64,
    at: u64,
    len: u64,
    read: impl Fn(u64, usize) -> u64,
) -> Option<(u64, u64, u64)> {
    fn take(p: &mut &[u8]) -> Option<u64> {
        let (word, rest) = p.split_at_checked(8)?;
        *p = rest;
        Some(u64::from_le_bytes(word.try_into().ok()?))
    }
    let slot = match width {
        2 => 0,
        4 => 8,
        8 => 16,
        _ => return None,
    };
    let entry = take(&mut program.get(slot..)?)?;
    let mut p = program.get(usize::try_from(entry).ok()?..)?;
    let tag = take(&mut p)?;
    let case = take(&mut p)?;
    if at.checked_add(tag)? > len {
        return None;
    }
    if tag != 0 && {
        let value = read(at, tag as usize);
        if case == u64::MAX {
            value == 0
        } else {
            value != case
        }
    } {
        return None;
    }
    let link = take(&mut p)? != 0;
    let mut pos = at.checked_add(take(&mut p)?)?;
    for _ in 0..take(&mut p)? {
        let plus = take(&mut p)?;
        let bytes = usize::try_from(take(&mut p)?).ok()?;
        let (table, next) = p.split_at_checked(bytes)?;
        pos = extent::skip(table, width, pos, len, &read)?.checked_add(plus)?;
        p = next;
    }
    if pos > len {
        return None;
    }
    if link {
        if pos.checked_add(width)? > len {
            return None;
        }
        let distance = read(pos, width as usize);
        if distance == 0 {
            return None;
        }
        pos = pos.checked_sub(distance)?;
    }
    let table = usize::try_from(take(&mut program.get(24..)?)?).ok()?;
    clone::range(program.get(table..)?, width, pos, len, read)
}
