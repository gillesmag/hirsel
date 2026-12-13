use super::*;

pub(super) struct DirectPlan<'a> {
    pub encode: BTreeSet<&'a str>,
    pub decode: BTreeSet<&'a str>,
    pub fixed_mins: BTreeMap<&'a str, u64>,
}

impl<'a> DirectPlan<'a> {
    pub(super) fn compute(
        decls: &[Decl<'a>],
        names: &BTreeMap<&'a str, usize>,
        group_of: &[Option<Option<(usize, usize)>>],
    ) -> Self {
        let encode: BTreeSet<&str> = decls
            .iter()
            .enumerate()
            .filter(|&(i, decl)| decl.generics.is_empty() && !matches!(group_of[i], Some(None)))
            .map(|(_, decl)| decl.name)
            .collect();
        let non_empty = statically_non_empty(decls, &encode);
        let decode = direct_decodable(decls, &encode, &non_empty);
        let fixed_mins = static_min_bytes(decls, names);
        Self {
            encode,
            decode,
            fixed_mins,
        }
    }
}

pub(super) fn reaches(
    decls: &[Decl],
    names: &BTreeMap<&str, usize>,
    from: usize,
    to: usize,
    seen: &mut BTreeSet<usize>,
) -> bool {
    decls[from]
        .mentions
        .iter()
        .filter_map(|m| names.get(m))
        .any(|&n| n == to || (seen.insert(n) && reaches(decls, names, n, to, seen)))
}

fn parse_inline_array(t: &str) -> Option<(&str, u64)> {
    let inner = t.trim().strip_prefix("Inline[")?.strip_suffix(']')?;
    let (elem, count) = inner.rsplit_once(',')?;
    let count = count.trim().strip_suffix("u64").unwrap_or(count.trim());
    let n = count.parse::<u64>().ok()?;
    Some((elem.trim(), n))
}

fn scalar_wire_bytes(name: &str) -> Option<u64> {
    Some(match name {
        "()" => 0,
        "bool" | "u8" | "i8" => 1,
        "u16" | "i16" => 2,
        "char" | "u32" | "i32" | "f32" | "String" | "Bytes" => 4,
        "u64" | "i64" | "f64" => 8,
        _ => return None,
    })
}

fn ty_non_empty(ty: &Ty<'_>, non_empty: &BTreeSet<&str>) -> bool {
    match *ty {
        Ty::Scalar(..) | Ty::List(..) | Ty::Map(..) | Ty::Option(..) => true,
        Ty::Result(ok, err) => text_non_empty(ok, non_empty) || text_non_empty(err, non_empty),
        Ty::With(t) => text_non_empty(t, non_empty),
    }
}

fn text_non_empty(text: &str, non_empty: &BTreeSet<&str>) -> bool {
    let t = text.trim();
    if scalar_wire_bytes(t).is_some() || non_empty.contains(t) {
        return true;
    }
    if let Some((elem, n)) = parse_inline_array(t) {
        return n == 0 || text_non_empty(elem, non_empty);
    }
    false
}

fn statically_non_empty<'a>(
    decls: &[Decl<'a>],
    direct_encode: &BTreeSet<&'a str>,
) -> BTreeSet<&'a str> {
    let mut non_empty = BTreeSet::new();
    loop {
        let before = non_empty.len();
        for decl in decls {
            if !direct_encode.contains(decl.name)
                || decl.via.is_some()
                || non_empty.contains(decl.name)
            {
                continue;
            }
            let ok = match &decl.body {
                Body::Record(entries) => entries
                    .iter()
                    .filter(|e| !e.removed)
                    .all(|e| ty_non_empty(&e.ty, &non_empty)),
                Body::Sum(variants) => variants
                    .iter()
                    .filter(|v| !v.removed)
                    .any(|v| v.payload.iter().all(|p| ty_non_empty(&p.ty, &non_empty))),
            };
            if ok {
                non_empty.insert(decl.name);
            }
        }
        if non_empty.len() == before {
            break;
        }
    }
    non_empty
}

/// Same-module non-generic derived types whose `$decode` has identical refusal
/// semantics to `take_with(..., of())` (either statically non-empty, or a
/// non-`via` record whose fields after field 0 are statically non-empty so an
/// empty field 0 fails immediately at `start` before reading any bytes).
fn direct_decodable<'a>(
    decls: &[Decl<'a>],
    direct_encode: &BTreeSet<&'a str>,
    non_empty: &BTreeSet<&'a str>,
) -> BTreeSet<&'a str> {
    let mut out = non_empty.clone();
    for decl in decls {
        if !direct_encode.contains(decl.name) || decl.via.is_some() || out.contains(decl.name) {
            continue;
        }
        if let Body::Record(entries) = &decl.body
            && entries
                .iter()
                .filter(|e| !e.removed)
                .skip(1)
                .all(|e| ty_non_empty(&e.ty, non_empty))
        {
            out.insert(decl.name);
        }
    }
    out
}

pub(super) fn ty_static_min(ty: &Ty<'_>, mins: &BTreeMap<&str, u64>) -> u64 {
    match *ty {
        Ty::Scalar(_, n) => n,
        Ty::List(..) | Ty::Map(..) | Ty::Option(..) | Ty::Result(..) => 4,
        Ty::With(t) => text_static_min(t, mins),
    }
}

fn text_static_min(text: &str, mins: &BTreeMap<&str, u64>) -> u64 {
    let t = text.trim();
    if let Some(n) = scalar_wire_bytes(t) {
        return n;
    }
    if let Some(&n) = mins.get(t) {
        return n;
    }
    if let Some((elem, count)) = parse_inline_array(t) {
        return text_static_min(elem, mins).saturating_mul(count);
    }
    0
}

fn static_min_bytes<'a>(
    decls: &[Decl<'a>],
    names: &BTreeMap<&'a str, usize>,
) -> BTreeMap<&'a str, u64> {
    let mut mins: BTreeMap<&'a str, u64> = BTreeMap::new();
    for _ in 0..decls.len() {
        let mut changed = false;
        for decl in decls {
            if decl.via.is_some() || !decl.generics.is_empty() {
                continue;
            }
            if let Some(&idx) = names.get(decl.name)
                && reaches(decls, names, idx, idx, &mut BTreeSet::new())
            {
                continue;
            }
            let min = match &decl.body {
                Body::Record(entries) => {
                    entries.iter().filter(|e| !e.removed).fold(0u64, |sum, e| {
                        sum.saturating_add(ty_static_min(&e.ty, &mins))
                    })
                }
                Body::Sum(variants) => variants
                    .iter()
                    .filter(|v| !v.removed)
                    .map(|v| {
                        v.payload.iter().fold(4u64, |sum, p| {
                            sum.saturating_add(ty_static_min(&p.ty, &mins))
                        })
                    })
                    .min()
                    .unwrap_or(0),
            };
            if mins.get(decl.name).copied() != Some(min) {
                mins.insert(decl.name, min);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    mins
}
