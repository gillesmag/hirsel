//! Fixed-block suspension frames reuse payload words cleanup will never read again
//! (record pointer `a`, next link `b`, plus `index` inside arrays), adding uncharged
//! trailing spare words when dead payload words are insufficient.

use crate::{FieldTy, Layout, RecipeRow, Row, Tag, TypeRef, cleanup_class, field_size};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Point {
    /// Step cursor after the yield (with enclosing array indices at 0; `index` holds the live cursor).
    pub cursor: u64,
    pub a: u64,
    pub b: u64,
    pub index: Option<u64>,
    /// No cleanup follows on this path, so the drain frees without resuming. Never set inside an array.
    pub last: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Frames {
    pub points: Vec<Point>,
    /// Uncharged 8-byte spare words appended after `round8(size)`.
    pub spares: u64,
}

impl Frames {
    pub fn native_bytes(&self, bytes: u64) -> u64 {
        if self.spares == 0 {
            bytes
        } else {
            bytes.next_multiple_of(8) + 8 * self.spares
        }
    }
}

enum Node {
    Empty,
    Leaf {
        at: u64,
        live: Vec<(u64, u64)>,
        yields: Option<bool>,
    },
    Fields(Vec<Node>),
    Variant(Tag, Vec<Node>),
    Array {
        at: u64,
        n: u64,
        stride: u64,
        elem: Box<Node>,
    },
}

impl Node {
    fn steps(&self) -> u64 {
        match self {
            Node::Empty => 0,
            Node::Leaf { .. } => 1,
            Node::Fields(f) => f.iter().map(Node::steps).sum(),
            Node::Variant(_, c) => c.iter().map(Node::steps).max().unwrap_or(0),
            Node::Array { n, elem, .. } => n * elem.steps(),
        }
    }
}

fn plan_type(shapes: &[Row], recipes: &[RecipeRow], t: TypeRef, at: u64) -> Node {
    let r = &recipes[t.index()];
    let (Some(d), Layout::Fixed(f)) = (&r.drop, &r.layout) else {
        return Node::Empty;
    };
    let rows: Vec<Node> = d
        .fields
        .iter()
        .map(|row| {
            Node::Fields(
                row.iter()
                    .map(|fd| plan_field(shapes, recipes, &fd.ty, at + fd.offset))
                    .collect(),
            )
        })
        .collect();
    let fields = match f.tag {
        Some(tag) => Node::Variant(
            Tag {
                offset: at + tag.offset,
                ..tag
            },
            rows,
        ),
        None => rows.into_iter().next().unwrap_or(Node::Empty),
    };
    // Finalizer runs as step 0 and may read the whole row, so no frame word may overlap it.
    if d.finalizer.is_some() {
        Node::Fields(vec![
            Node::Leaf {
                at,
                live: vec![(at, f.size)],
                yields: None,
            },
            fields,
        ])
    } else {
        fields
    }
}

fn plan_field(shapes: &[Row], recipes: &[RecipeRow], ty: &FieldTy, at: u64) -> Node {
    let fixed =
        |edge: &FieldTy| cleanup_class(shapes, recipes, edge) != Some(crate::Cleanup::Terminal);
    let whole = |len: u64| Node::Leaf {
        at,
        live: vec![(at, len)],
        yields: None,
    };
    match ty {
        FieldTy::Inline(t) if shapes[t.index()].repr == crate::Repr::Resource => Node::Leaf {
            at,
            live: vec![(at, 8)],
            yields: Some(false),
        },
        FieldTy::Inline(t) => plan_type(shapes, recipes, *t, at),
        FieldTy::FrozenBytes => whole(crate::SEQ_CARRIER),
        FieldTy::Seq(_) | FieldTy::Columns(_) if crate::storage_free(shapes, ty) => Node::Empty,
        FieldTy::Box(_) | FieldTy::Rc(_) | FieldTy::Arc(_) => Node::Leaf {
            at,
            live: vec![(at, 8)],
            yields: fixed(ty).then_some(false),
        },
        // Terminal sequence storage frees from pointer and capacity alone; length is dead.
        FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) if !fixed(ty) => Node::Leaf {
            at,
            live: vec![(at, 8), (at + 16, 8)],
            yields: None,
        },
        FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => Node::Leaf {
            at,
            live: vec![(at, crate::SEQ_CARRIER)],
            yields: Some(true),
        },
        FieldTy::Array(e, n) => {
            let elem = plan_field(shapes, recipes, e, at);
            if elem.steps() == 0 {
                Node::Empty
            } else {
                Node::Array {
                    at,
                    n: *n,
                    stride: field_size(shapes, recipes, e).0,
                    elem: Box::new(elem),
                }
            }
        }
        FieldTy::Handle(crate::Handle::Capability) => Node::Empty,
        FieldTy::Handle(
            crate::Handle::Held
            | crate::Handle::Receiver
            | crate::Handle::Task
            | crate::Handle::Latest,
        ) => Node::Leaf {
            at,
            live: vec![(at, 8)],
            yields: Some(false),
        },
        FieldTy::Handle(_) | FieldTy::Code(_) | FieldTy::CodeSlot(_) | FieldTy::Shared(_) => {
            whole(8)
        }
        FieldTy::OwnFn(_) => Node::Leaf {
            at,
            live: vec![(at + 8, 8)],
            yields: Some(false),
        },
        FieldTy::Scalar(_)
        | FieldTy::Vector(_)
        | FieldTy::RegionRef(_)
        | FieldTy::Fn(_)
        | FieldTy::Descriptor(_)
        | FieldTy::ScopedFn(_)
        | FieldTy::Dest
        | FieldTy::Writer
        | FieldTy::Ptr(_)
        | FieldTy::BorrowMut(_)
        | FieldTy::View(_)
        | FieldTy::SealedBuilder(_)
        | FieldTy::Mut(_)
        | FieldTy::Locator(_) => Node::Empty,
        FieldTy::Text
        | FieldTy::FixedSpan(_)
        | FieldTy::SeqSpan(_)
        | FieldTy::IndexedSpan(_)
        | FieldTy::Link(_) => Node::Empty,
    }
}

struct Site {
    rank: u64,
    keep: (u64, u64),
    cases: Vec<usize>,
    array: Option<(u64, u64)>,
}

fn sites(
    node: &Node,
    rank: u64,
    cases: &mut Vec<usize>,
    array: Option<(u64, u64)>,
    out: &mut Vec<Site>,
) {
    match node {
        Node::Empty => {}
        Node::Leaf { at, yields, .. } => {
            if let Some(buffer) = *yields {
                out.push(Site {
                    rank,
                    keep: (*at, if buffer { 16 } else { 0 }),
                    cases: cases.clone(),
                    array,
                });
            }
        }
        Node::Fields(fields) => {
            let mut r = rank;
            for f in fields {
                sites(f, r, cases, array, out);
                r += f.steps();
            }
        }
        Node::Variant(_, rows) => {
            for (i, row) in rows.iter().enumerate() {
                cases.push(i);
                sites(row, rank, cases, array, out);
                cases.pop();
            }
        }
        Node::Array {
            at,
            n,
            stride,
            elem,
        } => {
            let outer = array.unwrap_or((*at, n * stride));
            sites(elem, rank, cases, Some(outer), out);
        }
    }
}

fn live(node: &Node, rank: u64, site: &Site, depth: &mut usize, on_path: bool, bytes: &mut [bool]) {
    let mark = |at: u64, len: u64, bytes: &mut [bool]| {
        bytes[at as usize..(at + len) as usize].fill(true);
    };
    let end = rank + node.steps();
    match node {
        Node::Empty => {}
        Node::Leaf { live: ranges, .. } => {
            if rank > site.rank || (rank == site.rank && !on_path) {
                for &(at, len) in ranges {
                    mark(at, len, bytes);
                }
            }
        }
        Node::Fields(fields) => {
            let mut r = rank;
            for f in fields {
                let here = on_path && r <= site.rank && site.rank < r + f.steps();
                live(f, r, site, depth, here, bytes);
                r += f.steps();
            }
        }
        Node::Variant(tag, rows) => {
            mark(tag.offset, tag.width, bytes);
            if on_path {
                let case = site.cases[*depth];
                *depth += 1;
                live(&rows[case], rank, site, depth, true, bytes);
                *depth -= 1;
            } else {
                for row in rows {
                    live(row, rank, site, depth, false, bytes);
                }
            }
        }
        Node::Array {
            at,
            n,
            stride,
            elem,
        } => {
            if on_path || end > site.rank {
                mark(*at, n * stride, bytes);
            } else {
                for i in 0..*n {
                    tags(elem, i * stride, bytes);
                }
            }
        }
    }
}

fn later(node: &Node, rank: u64, site: &Site, depth: &mut usize) -> bool {
    match node {
        Node::Empty | Node::Leaf { .. } => false,
        Node::Fields(fields) => {
            let mut r = rank;
            for f in fields {
                if r > site.rank && f.steps() > 0 {
                    return true;
                }
                if r <= site.rank && site.rank < r + f.steps() && later(f, r, site, depth) {
                    return true;
                }
                r += f.steps();
            }
            false
        }
        Node::Variant(_, rows) => {
            let case = site.cases[*depth];
            *depth += 1;
            let more = later(&rows[case], rank, site, depth);
            *depth -= 1;
            more
        }
        Node::Array { .. } => true,
    }
}

fn tags(node: &Node, shift: u64, bytes: &mut [bool]) {
    match node {
        Node::Variant(tag, rows) => {
            bytes[(tag.offset + shift) as usize..(tag.offset + shift + tag.width) as usize]
                .fill(true);
            for row in rows {
                tags(row, shift, bytes);
            }
        }
        Node::Fields(f) => f.iter().for_each(|n| tags(n, shift, bytes)),
        Node::Array {
            n, stride, elem, ..
        } => {
            for i in 0..*n {
                tags(elem, shift + i * stride, bytes);
            }
        }
        Node::Empty | Node::Leaf { .. } => {}
    }
}

pub fn frames(shapes: &[Row], recipes: &[RecipeRow], t: TypeRef) -> Frames {
    let Layout::Fixed(fixed) = &recipes[t.index()].layout else {
        return Frames::default();
    };
    let (root, size) = if shapes[t.index()].repr == crate::Repr::Resource {
        (plan_field(shapes, recipes, &FieldTy::Inline(t), 0), 8)
    } else {
        (plan_type(shapes, recipes, t, 0), fixed.size)
    };
    let mut found = Vec::new();
    sites(&root, 0, &mut Vec::new(), None, &mut found);
    let words = size / 8;
    let mut chosen = Vec::new();
    let mut spares = 0;
    for site in &found {
        let mut bytes = vec![false; size as usize];
        live(&root, 0, site, &mut 0, true, &mut bytes);
        bytes[site.keep.0 as usize..(site.keep.0 + site.keep.1) as usize].fill(true);
        if let Some((at, len)) = site.array {
            bytes[at as usize..(at + len) as usize].fill(true);
        }
        let need = 2 + u64::from(site.array.is_some());
        let mut free: Vec<u64> = (0..words)
            .map(|w| w * 8)
            .filter(|&w| bytes[w as usize..w as usize + 8].iter().all(|b| !b))
            .take(need as usize)
            .collect();
        spares = spares.max(need - free.len() as u64);
        chosen.push((
            site.rank + 1,
            site.array.is_some(),
            site.array.is_none() && !later(&root, 0, site, &mut 0),
            std::mem::take(&mut free),
        ));
    }
    let spare = size.next_multiple_of(8);
    let points = chosen
        .into_iter()
        .map(|(cursor, in_array, last, mut free)| {
            let mut j = 0;
            while free.len() < 2 + usize::from(in_array) {
                free.push(spare + 8 * j);
                j += 1;
            }
            Point {
                cursor,
                a: free[0],
                b: free[1],
                index: in_array.then(|| free[2]),
                last,
            }
        })
        .collect();
    Frames { points, spares }
}

pub fn spare_words(shapes: &[Row], recipes: &[RecipeRow], edge: &FieldTy) -> u64 {
    match edge {
        FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t)
            if matches!(
                cleanup_class(shapes, recipes, edge),
                Some(crate::Cleanup::Fixed | crate::Cleanup::Resource)
            ) =>
        {
            frames(shapes, recipes, *t).spares
        }
        _ => 0,
    }
}
