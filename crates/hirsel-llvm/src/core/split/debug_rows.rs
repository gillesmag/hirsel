//! A release part's own rows of its program's debug data.
use hirsel_core_ir::source::{CodeSection, NativeDebug, ScopeKind};
use std::collections::HashMap;

/// A program's debug rows with, by code section, the sequences and the
/// scopes that have a range in it, in order: what `restrict` takes from
/// them, found once per program rather than once per part.
pub(super) struct Rows<'a> {
    debug: &'a NativeDebug,
    sequences: HashMap<u32, Vec<usize>>,
    scopes: HashMap<u32, Vec<u32>>,
}

impl<'a> Rows<'a> {
    pub(super) fn new(debug: &'a NativeDebug) -> Self {
        let mut sequences: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, sequence) in debug.sequences.iter().enumerate() {
            sequences.entry(sequence.range.section).or_default().push(i);
        }
        let mut scopes: HashMap<u32, Vec<u32>> = HashMap::new();
        for (s, scope) in debug.scopes.iter().enumerate() {
            for range in &scope.ranges {
                let list = scopes.entry(range.section).or_default();
                if list.last() != Some(&(s as u32)) {
                    list.push(s as u32);
                }
            }
        }
        Rows {
            debug,
            sequences,
            scopes,
        }
    }
}

/// The debug rows of one code section, as if its part had been generated
/// alone: the section is the part's only one, scopes are its own trees then
/// the abstract scopes they name, and items are numbered by first use. A
/// physical function scope carries its abstract origin's name and
/// declaration, so it does not depend on whether another definition inlined
/// the same function.
pub(super) fn restrict(rows: &Rows<'_>, id: u32, symbol: String) -> Result<NativeDebug, String> {
    let debug = rows.debug;
    let mut out = NativeDebug {
        sections: vec![CodeSection {
            symbol,
            size: debug.sections[id as usize].size,
        }],
        ..NativeDebug::default()
    };
    let mut items: HashMap<u32, u32> = HashMap::new();
    let mut item = |location: Option<hirsel_core_ir::source::NativeLocation>,
                    out: &mut NativeDebug| {
        location.map(|mut l| {
            l.item = *items.entry(l.item).or_insert_with(|| {
                out.items.push(debug.items[l.item as usize].clone());
                out.items.len() as u32 - 1
            });
            l
        })
    };
    for &i in rows.sequences.get(&id).into_iter().flatten() {
        let mut sequence = debug.sequences[i].clone();
        sequence.range.section = 0;
        for row in &mut sequence.rows {
            row.source = item(row.source, &mut out);
        }
        out.sequences.push(sequence);
    }
    // Own scopes in preorder, each after its parent; then named origins.
    let mut order: Vec<u32> = Vec::new();
    let mut kept: HashMap<u32, u32> = HashMap::new();
    fn visit(
        scopes: &[hirsel_core_ir::source::DebugScope],
        s: u32,
        order: &mut Vec<u32>,
        kept: &mut HashMap<u32, u32>,
    ) {
        if kept.contains_key(&s) {
            return;
        }
        if let Some(parent) = scopes[s as usize].parent {
            visit(scopes, parent, order, kept);
        }
        kept.insert(s, order.len() as u32);
        order.push(s);
    }
    for &s in rows.scopes.get(&id).into_iter().flatten() {
        visit(&debug.scopes, s, &mut order, &mut kept);
    }
    let own = order.len();
    let folded = |s: u32| {
        let scope = &debug.scopes[s as usize];
        matches!(scope.kind, ScopeKind::Function { .. })
            && !scope.ranges.is_empty()
            && scope.origin.is_some()
    };
    let mut at = 0;
    while at < order.len() {
        let s = order[at];
        if let Some(origin) = debug.scopes[s as usize].origin
            && !(at < own && folded(s))
        {
            visit(&debug.scopes, origin, &mut order, &mut kept);
        }
        at += 1;
    }
    for (at, &s) in order.iter().enumerate() {
        let mut scope = debug.scopes[s as usize].clone();
        if at < own && folded(s) {
            let origin = &debug.scopes[scope.origin.take().unwrap() as usize];
            if scope.name.is_empty() {
                scope.name = origin.name.clone();
            }
            if scope.declaration.is_none() {
                scope.declaration = origin.declaration;
            }
            if let (ScopeKind::Function { linkage }, ScopeKind::Function { linkage: from }) =
                (&mut scope.kind, &origin.kind)
                && linkage.is_empty()
            {
                *linkage = from.clone();
            }
        }
        scope.parent = scope.parent.map(|p| kept[&p]);
        scope.origin = scope.origin.map(|o| kept[&o]);
        scope.ranges.retain(|r| r.section == id);
        for range in &mut scope.ranges {
            range.section = 0;
        }
        scope.declaration = item(scope.declaration, &mut out);
        scope.call = item(scope.call, &mut out);
        out.scopes.push(scope);
    }
    Ok(out)
}
