use super::syntax::{Item, NodeId, NodeKind, SyntaxFile, Token, TokenKind};
use std::collections::BinaryHeap;
use std::ops::Range;

type Spelling<'a> = (TokenKind, &'a str);

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NodeFact {
    kind: NodeKind,
    // Preorder parent and child index identify the full path without copying ancestors.
    path: (Option<usize>, usize),
    primary_token: Option<usize>,
    optional_list_end: Option<usize>,
    significant: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    FileHead,
    FileTail,
    AfterOpen,
    EmptyDelimiter,
    Suffix,
    Leading,
    BeforeClose,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Comment<'a> {
    raw: Spelling<'a>,
    owner: Option<usize>,
    slot: usize,
    side: Side,
    blank_before: bool,
    blank_after: bool,
}

pub(crate) struct Snapshot<'a> {
    pub(crate) tokens: Vec<Spelling<'a>>,
    pub(crate) nodes: Vec<NodeFact>,
    pub(crate) comments: Vec<Comment<'a>>,
    // The node's preorder index also identifies the declaration or schema field.
    pub(crate) docs: Vec<(usize, Option<String>)>,
    comma_sides: Vec<Option<bool>>,
}

fn spelling(source: &str, token: Token) -> Spelling<'_> {
    (
        token.kind,
        &source[token.span.start as usize..token.span.end as usize],
    )
}

struct Walk<'a> {
    ranks: &'a [usize],
    list_ends: &'a [Option<ListEnd>],
    nodes: Vec<NodeFact>,
    intervals: Vec<(usize, usize, usize, usize)>,
    docs: Vec<(usize, Option<String>)>,
    roots: Vec<(Range<usize>, usize)>,
}

impl Walk<'_> {
    fn item(&mut self, item: Item<'_>, index: usize) {
        let mut pending = vec![(item.root, None, index, 0)];
        while let Some((id, parent, child, depth)) = pending.pop() {
            let node = item.tree.node(id);
            let tokens = &node.origin.tokens;
            let significant = self.ranks[tokens.start as usize]..self.ranks[tokens.end as usize];
            let index = self.nodes.len();
            if parent.is_none() {
                self.roots.push((significant.clone(), index));
            }
            if significant.len() > 1 {
                self.intervals
                    .push((significant.start + 1, significant.end, depth, index));
            }
            if parent.is_none()
                || (node.token.is_some()
                    && matches!(
                        node.kind,
                        NodeKind::Field | NodeKind::Variant | NodeKind::Payload
                    ))
            {
                self.docs.push((
                    index,
                    item.doc_before(item.file_offset + node.origin.span.start),
                ));
            }
            self.nodes.push(NodeFact {
                kind: node.kind,
                path: (parent, child),
                primary_token: node.token.map(|token| self.ranks[token.0 as usize]),
                optional_list_end: self.list_ends[id.0 as usize].map(|end| self.ranks[end.close]),
                significant,
            });
            pending.extend(
                item.tree
                    .children(id)
                    .iter()
                    .copied()
                    .enumerate()
                    .rev()
                    .map(|(child, id)| (id, Some(index), child, depth + 1)),
            );
        }
    }
}

#[derive(Clone, Copy)]
struct ListEnd {
    close: usize,
    comma: Option<usize>,
}

fn list_end(file: &SyntaxFile, id: NodeId) -> Option<ListEnd> {
    use NodeKind::*;
    use TokenKind::{Comma, RBracket, RParen};
    let tree = &file.tree;
    let node = tree.node(id);
    let children = tree.children(id);
    let (closing, entries) = match node.kind {
        Parameters => (RParen, children),
        Generics | Array => (RBracket, children),
        Call | ConstructorPattern => (RParen, children.get(1..)?),
        TypeArguments => (RBracket, children.get(1..)?),
        Tuple | TupleType | TuplePattern if children.len() > 1 => (RParen, children),
        Variant | RemovedVariant => {
            let count = children
                .iter()
                .take_while(|&&id| tree.node(id).kind == Payload)
                .count();
            (RParen, &children[..count])
        }
        _ => return None,
    };
    let last = tree.node(*entries.last()?);
    let mut tail = (last.origin.tokens.end as usize..node.origin.tokens.end as usize)
        .filter(|&index| !tree.tokens[index].kind.is_trivia());
    let first = tail.next()?;
    let (close, comma) = if tree.tokens[first].kind == Comma {
        (tail.next()?, Some(first))
    } else {
        (first, None)
    };
    (tree.tokens[close].kind == closing).then_some(ListEnd { close, comma })
}

fn optional_commas(file: &SyntaxFile) -> (Vec<Option<ListEnd>>, Vec<bool>) {
    let mut ends = vec![None; file.tree.nodes.len()];
    let mut removed = vec![false; file.tree.tokens.len()];
    let mut pending = file.items.iter().map(|item| item.root).collect::<Vec<_>>();
    while let Some(id) = pending.pop() {
        pending.extend(file.tree.children(id));
        if let Some(end) = list_end(file, id) {
            ends[id.0 as usize] = Some(end);
            if let Some(comma) = end.comma {
                removed[comma] = true;
            }
        }
    }
    (ends, removed)
}

fn newline_count(bytes: &str) -> usize {
    bytes.bytes().filter(|&byte| byte == b'\n').count()
}

fn comment_side(left: Option<Token>, right: Option<Token>, same_line: bool) -> Side {
    use TokenKind::{LBrace, LBracket, LParen, RBrace, RBracket, RParen};
    let (Some(left), Some(right)) = (left, right) else {
        return match (left, same_line) {
            (None, _) => Side::FileHead,
            (Some(_), true) => Side::Suffix,
            (Some(_), false) => Side::FileTail,
        };
    };
    match (left.kind, right.kind) {
        (LBrace, RBrace) | (LBracket, RBracket) | (LParen, RParen) => Side::EmptyDelimiter,
        (LBrace | LBracket | LParen, _) => Side::AfterOpen,
        _ if same_line => Side::Suffix,
        (_, RBrace | RBracket | RParen) => Side::BeforeClose,
        _ => Side::Leading,
    }
}

pub(crate) fn snapshot(file: &SyntaxFile) -> Snapshot<'_> {
    let source = &file.source;
    let tape = &file.tree.tokens;
    let (list_ends, removed) = optional_commas(file);
    let mut significant = Vec::new();
    let mut ranks = Vec::with_capacity(tape.len() + 1);
    let mut retained = Vec::new();
    let mut comma_slots = vec![None; tape.len() + 1];
    for (index, &token) in tape.iter().enumerate() {
        ranks.push(significant.len());
        if removed[index] {
            comma_slots[significant.len()] = Some(index);
        } else if token.kind != TokenKind::Eof {
            retained.push(index);
            if !token.kind.is_trivia() {
                significant.push(token);
            }
        }
    }
    ranks.push(significant.len());

    let mut walk = Walk {
        ranks: &ranks,
        list_ends: &list_ends,
        nodes: Vec::new(),
        intervals: Vec::new(),
        docs: Vec::new(),
        roots: Vec::new(),
    };
    for (index, item) in file.items().enumerate() {
        walk.item(item, index);
    }

    // Visit comments in lexical order. The deepest active interval owns the slot
    // between adjacent significant tokens. Intervals exclude their edge gaps.
    walk.intervals.sort_unstable();
    let mut intervals = walk.intervals.into_iter().peekable();
    let mut active = BinaryHeap::new();
    let mut comments = Vec::new();
    let mut comma_sides = Vec::new();
    for (at, &index) in retained.iter().enumerate() {
        let token = tape[index];
        if !token.kind.is_trivia() {
            continue;
        }
        let slot = ranks[index];
        while intervals.peek().is_some_and(|(start, ..)| *start <= slot) {
            let (_, end, depth, owner) = intervals.next().unwrap();
            active.push((depth, owner, end));
        }
        while active.peek().is_some_and(|&(_, _, end)| end <= slot) {
            active.pop();
        }

        let left = slot.checked_sub(1).map(|pos| significant[pos]);
        let right = significant.get(slot).copied();
        let previous = at.checked_sub(1).map(|pos| tape[retained[pos]]);
        let next = retained.get(at + 1).map(|&index| tape[index]);
        let same_line = previous.is_some_and(|prev| {
            !prev.kind.is_trivia()
                && !source[prev.span.end as usize..token.span.start as usize].contains('\n')
        });
        let side = comment_side(left, right, same_line);
        let anchors_left = matches!(side, Side::Suffix | Side::AfterOpen | Side::FileTail);
        let owner = active.peek().map(|&(_, owner, _)| owner).or_else(|| {
            let at = if anchors_left {
                slot.checked_sub(1)?
            } else {
                slot
            };
            let root = walk.roots.partition_point(|(range, _)| range.end <= at);
            walk.roots
                .get(root)
                .filter(|(range, _)| range.contains(&at))
                .map(|(_, owner)| *owner)
        });
        comma_sides.push(comma_slots[slot].map(|comma| index > comma));
        comments.push(Comment {
            raw: spelling(source, token),
            owner,
            slot,
            side,
            blank_before: previous.is_some_and(|prev| {
                (anchors_left || side == Side::EmptyDelimiter || prev.kind.is_trivia())
                    && newline_count(&source[prev.span.end as usize..token.span.start as usize]) > 1
            }),
            blank_after: next.is_some_and(|next| {
                (!anchors_left || side == Side::AfterOpen || next.kind.is_trivia())
                    && newline_count(&source[token.span.end as usize..next.span.start as usize]) > 1
            }),
        });
    }
    Snapshot {
        tokens: significant
            .into_iter()
            .map(|token| spelling(source, token))
            .collect(),
        nodes: walk.nodes,
        comments,
        docs: walk.docs,
        comma_sides,
    }
}

fn first_change<T: Eq + std::fmt::Debug>(left: &[T], right: &[T], label: &str) -> Option<String> {
    let offset = left.iter().zip(right).position(|(a, b)| a != b);
    if let Some(offset) =
        offset.or_else(|| (left.len() != right.len()).then(|| left.len().min(right.len())))
    {
        return Some(format!(
            "{label} {offset}: {:?} -> {:?}",
            left.get(offset),
            right.get(offset)
        ));
    }
    None
}

pub(crate) fn differences(before: &Snapshot<'_>, after: &Snapshot<'_>) -> Vec<String> {
    let comma_side = before
        .comma_sides
        .iter()
        .zip(&after.comma_sides)
        .position(|(a, b)| a.is_some() && b.is_some() && a != b)
        .map(|index| format!("comment occurrence {index} crossed a retained final comma"));
    [
        first_change(&before.tokens, &after.tokens, "significant token"),
        first_change(&before.nodes, &after.nodes, "syntax node"),
        first_change(&before.comments, &after.comments, "comment occurrence"),
        first_change(&before.docs, &after.docs, "extracted doc"),
        comma_side,
    ]
    .into_iter()
    .flatten()
    .collect()
}
