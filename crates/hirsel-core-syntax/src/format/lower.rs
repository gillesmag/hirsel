use super::{
    doc::{Arena, Doc, Hug},
    lists::{Delimiters, delimiters},
    trivia::{Gap, gap},
};
use crate::{NodeId, NodeKind, Span, SyntaxFile, TokenKind, Tree, grammar, sym};
use smallvec::SmallVec;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Spacing {
    Normal,
    Tight,
    Array,
    TupleIndex,
    Ascription,
}

#[derive(Clone, Copy)]
struct Piece {
    doc: Doc,
    first: u32,
    last: u32,
    left: Spacing,
    right: Spacing,
    kind: Option<NodeKind>,
    delimited: Option<(Doc, Doc)>,
    chain: Option<Chain>,
    composite_result: bool,
}

#[derive(Clone, Copy)]
struct Chain {
    precedence: u8,
    first: Doc,
    rest: Doc,
}

impl Piece {
    fn new(doc: Doc, first: u32, last: u32) -> Self {
        Self {
            doc,
            first,
            last,
            left: Spacing::Normal,
            right: Spacing::Normal,
            kind: None,
            delimited: None,
            chain: None,
            composite_result: false,
        }
    }
}

pub(super) fn document(file: &SyntaxFile) -> (Arena<'_>, Doc) {
    let mut lower = Lower::new(file);
    let eof = (file.tree.tokens.len() - 1) as u32;
    let mut docs = Vec::new();
    let mut previous = None;
    let mut cursor = 0;
    for item in file.items() {
        // Only a Data document has a call at the root of its owned parse.
        let root = lower.lower(item.root);
        for i in cursor..root.first {
            if !lower.token_kind(i).is_trivia() {
                let piece = lower.token(i);
                docs.push(lower.between(previous, i, Gap::Space("")));
                docs.push(piece.doc);
                previous = Some(i);
            }
        }
        let separation = if previous.is_none() {
            Gap::Space("")
        } else {
            Gap::Items
        };
        docs.push(lower.between(previous, root.first, separation));
        docs.push(root.doc);
        cursor = root.last + 1;
        previous = Some(root.last);
        // Item terminators are outside the root node, unlike block terminators.
        while cursor < item.range.tokens.end {
            if !lower.token_kind(cursor).is_trivia() {
                let piece = lower.token(cursor);
                docs.push(lower.between(previous, cursor, Gap::Space("")));
                docs.push(piece.doc);
                previous = Some(cursor);
            }
            cursor += 1;
        }
    }
    for i in previous.map_or(0, |i| i + 1)..eof {
        if !lower.token_kind(i).is_trivia() {
            let piece = lower.token(i);
            docs.push(lower.between(previous, i, Gap::Space("")));
            docs.push(piece.doc);
            previous = Some(i);
        }
    }
    docs.push(lower.between(previous, eof, Gap::Space("")));
    let root = lower.arena.concat(docs);
    (lower.arena, root)
}

// Find the innermost delimited group whose full syntax contains the selection.
#[cfg(feature = "formatter")]
pub(super) fn group(file: &SyntaxFile, selection: Span) -> Option<super::Formatted> {
    let item = file
        .items
        .iter()
        .find(|item| item.owned.start <= selection.start && selection.end <= item.owned.end)?;
    let tree = &file.tree;
    let mut pending = vec![item.root];
    let mut group: Option<(NodeId, Span)> = None;
    while let Some(id) = pending.pop() {
        let node = tree.node(id);
        let tokens = &node.origin.tokens;
        let span = Span {
            start: tree.tokens[tokens.start as usize].span.start,
            end: tree.tokens[tokens.end as usize - 1].span.end,
        };
        if span.start > selection.start
            || span.end < selection.end
            || selection.start == span.end
            || node.kind == NodeKind::Interpolation
        {
            continue;
        }
        if id != item.root
            && delimiters(tree, id).is_some()
            && group.is_none_or(|(_, prior)| span.end - span.start <= prior.end - prior.start)
        {
            group = Some((id, span));
        }
        pending.extend(tree.children(id));
    }
    let (id, span) = group?;
    let mut lower = Lower::new(file);
    lower.lower(item.root);
    let piece = lower.nodes[id.0 as usize].unwrap();
    Some(lower.arena.render_range(piece.doc, span))
}

struct Lower<'a> {
    tree: &'a Tree,
    source: &'a str,
    arena: Arena<'a>,
    nodes: Vec<Option<Piece>>,
}

impl<'a> Lower<'a> {
    fn new(file: &'a SyntaxFile) -> Self {
        Self {
            arena: Arena::new(&file.source),
            tree: &file.tree,
            source: &file.source,
            nodes: vec![None; file.tree.nodes.len()],
        }
    }

    fn lower(&mut self, root: NodeId) -> Piece {
        let mut pending = vec![(root, None, false)];
        while let Some((id, parent, ready)) = pending.pop() {
            let kind = self.tree.node(id).kind;
            if ready || kind == NodeKind::Interpolation {
                let data_callee = self.tree.node(root).kind == NodeKind::Call
                    && self.tree.children(root).first() == Some(&id);
                let piece = self.node(id, parent, id == root, data_callee);
                self.nodes[id.0 as usize] = Some(piece);
            } else {
                pending.push((id, parent, true));
                pending.extend(
                    self.tree
                        .children(id)
                        .iter()
                        .rev()
                        .map(|&child| (child, Some(kind), false)),
                );
            }
        }
        self.nodes[root.0 as usize].unwrap()
    }

    fn token_kind(&self, index: u32) -> TokenKind {
        self.tree.tokens[index as usize].kind
    }

    fn token(&mut self, index: u32) -> Piece {
        let doc = self.arena.source(self.tree.tokens[index as usize].span);
        Piece::new(doc, index, index)
    }

    fn between(&mut self, left: Option<u32>, right: u32, layout: Gap) -> Doc {
        gap(&mut self.arena, self.source, self.tree, left, right, layout)
    }

    fn join(&mut self, left: Piece, right: Piece, layout: Gap) -> Doc {
        self.between(Some(left.last), right.first, layout)
    }

    fn space(&self, left: Piece, right: Piece) -> &'static str {
        use Spacing::*;
        use TokenKind::*;
        let a = self.token_kind(left.last);
        let b = self.token_kind(right.first);
        let spaced = if right.left == Tight || left.right == Tight {
            false
        } else if right.left == Ascription {
            true
        } else if matches!(
            b,
            Comma | Colon | DoubleColon | Semicolon | RParen | RBracket | Question
        ) {
            false
        } else if b == Dot {
            left.right != TupleIndex && matches!(a, Integer | Float)
        } else if matches!(a, LParen | LBracket | Dot | At) || a == LBrace && b == RBrace {
            false
        } else if b == LBracket {
            right.left == Array
        } else if b == LParen {
            !matches!(a, Ident | KwFn)
        } else {
            true
        };
        if spaced { " " } else { "" }
    }

    fn node(
        &mut self,
        id: NodeId,
        parent: Option<NodeKind>,
        root: bool,
        data_callee: bool,
    ) -> Piece {
        use NodeKind::*;
        let tree = self.tree;
        let node = tree.node(id);
        let range = &node.origin.tokens;
        let mut first = range.start;
        let last = range.end - 1;
        if node.kind == Interpolation {
            let span = Span {
                start: tree.tokens[first as usize].span.start,
                end: tree.tokens[last as usize].span.end,
            };
            return Piece::new(self.arena.source(span), first, last);
        }

        let children = tree.children(id);
        // The parser's repeated slot-anchor node spans the entire let prefix.
        // Its lexical children begin at the type; the enclosing let owns the prefix.
        if node.kind == Anchor && self.token_kind(first) == TokenKind::KwLet {
            first = self.nodes[children[0].0 as usize].unwrap().first;
        }
        let mut parts = SmallVec::<[Piece; 12]>::new();
        let mut cursor = first;
        for &child in children {
            let child = self.nodes[child.0 as usize].unwrap();
            self.terminals(cursor, child.first, &mut parts);
            parts.push(child);
            cursor = child.last + 1;
        }
        self.terminals(cursor, range.end, &mut parts);

        match node.kind {
            Unary if self.token_kind(first).is_punctuation() => {
                parts[0].right = Spacing::Tight;
            }
            LiteralPattern if self.token_kind(first) == TokenKind::Minus => {
                parts[0].right = Spacing::Tight;
            }
            Projection if self.token_kind(last) == TokenKind::Integer => {
                parts.last_mut().unwrap().right = Spacing::TupleIndex;
            }
            Arm if self.token_kind(first) == TokenKind::Pipe => {
                // LANG-18's mapper pipes attach on the pattern side only.
                parts[0].right = Spacing::Tight;
                parts[2].left = Spacing::Tight;
            }
            Ascription => {
                let colon = node.token.unwrap().0;
                parts.iter_mut().find(|p| p.first == colon).unwrap().left = Spacing::Ascription;
            }
            _ => {}
        }

        let mut piece = if let Some(list) = delimiters(tree, id) {
            self.delimited(
                id,
                &mut parts,
                list,
                root && node.kind == Call,
                node.kind == Generics && parent == Some(Function),
            )
        } else if node.kind == Binary {
            let operator = tree.tokens[node.token.unwrap().0 as usize].symbol;
            let Some(grammar::Continuation::Binary(precedence, _)) =
                grammar::continuation(operator)
            else {
                unreachable!("the parser assigns binary nodes only to binary continuation tokens")
            };
            // A leading minus starts a new statement or match arm (LANG-4).
            self.chain(precedence, parts[0], &parts[1..], operator == sym::MINUS)
        } else if node.kind == Projection || node.kind == Try && children.len() == 2 {
            self.chain(12, parts[0], &parts[1..], false)
        } else if node.kind == Path
            && parts.len() > 1
            && !data_callee
            && !matches!(
                parent,
                Some(Anchor | Outlives | CodecVia | ConstructorPattern)
            )
        {
            self.path(&parts)
        } else if matches!(node.kind, Variants | OrPattern) {
            self.alternatives(node.kind == Variants, &parts)
        } else {
            let doc = self.sequence(node.kind, &parts);
            Piece::new(doc, first, last)
        };
        piece.kind = Some(node.kind);
        piece.composite_result = node.kind == ResultType
            && matches!(
                parts.last().unwrap().kind,
                Some(
                    TypeArguments
                        | GroupType
                        | TupleType
                        | CallableType
                        | OwnCallableType
                        | ScopedCallableType
                        | Anchor
                )
            );
        piece.left = match node.kind {
            Parameters => Spacing::Tight,
            Array | RepeatArray => Spacing::Array,
            _ => parts[0].left,
        };
        piece.right = parts.last().unwrap().right;
        piece
    }

    fn terminals(&mut self, start: u32, end: u32, parts: &mut SmallVec<[Piece; 12]>) {
        for index in start..end {
            if !self.token_kind(index).is_trivia() {
                parts.push(self.token(index));
            }
        }
    }

    fn sequence(&mut self, kind: NodeKind, parts: &[Piece]) -> Doc {
        use NodeKind::*;
        let mut docs = SmallVec::<[Doc; 16]>::new();
        docs.push(parts[0].doc);
        for pair in parts.windows(2) {
            let [left, right] = [pair[0], pair[1]];
            let space = self.space(left, right);
            let previous = self.tree.tokens[left.last as usize].symbol;
            let continuation = matches!(right.kind, Some(Outlives))
                || matches!(kind, Function | Closure | ScopedClosure)
                    && right.kind == Some(ResultType)
                    && !right.composite_result
                || matches!(kind, Assign | Let | LetMut | Constant | Arm)
                    && (grammar::ASSIGN.contains(&previous) || previous == sym::FATARROW)
                    && matches!(right.kind, Some(Literal | Path));
            let indented_value = previous == sym::COLON
                && kind != Ascription
                && (left.last + 1 < right.first || self.token_kind(right.first).is_raw_line());
            let layout = if left.kind == Some(Attribute) {
                Gap::Hard(1)
            } else if right.kind == Some(Variants) {
                // The variant group has its own leading soft line.
                Gap::Space("")
            } else if continuation {
                Gap::Soft(space)
            } else {
                Gap::Space(space)
            };
            let sep = self.join(left, right, layout);
            let part = self.arena.concat([sep, right.doc]);
            if continuation || indented_value {
                let nest = self.arena.nest(part);
                docs.push(if continuation {
                    self.arena.group(nest, None)
                } else {
                    nest
                });
            } else {
                docs.push(part);
            }
        }
        self.arena.concat(docs)
    }

    fn chain(&mut self, precedence: u8, left: Piece, tail: &[Piece], after_first: bool) -> Piece {
        let chain = left
            .chain
            .filter(|chain| chain.precedence == precedence)
            .unwrap_or(Chain {
                precedence,
                first: left.doc,
                rest: Doc::default(),
            });
        let mut docs = SmallVec::<[Doc; 8]>::new();
        docs.push(chain.rest);
        let mut previous = left;
        for (i, &piece) in tail.iter().enumerate() {
            let space = self.space(previous, piece);
            let layout = if i == usize::from(after_first) {
                Gap::Soft(space)
            } else {
                Gap::Space(space)
            };
            docs.push(self.join(previous, piece, layout));
            docs.push(piece.doc);
            previous = piece;
        }
        let rest = self.arena.concat(docs);
        let chain = Chain { rest, ..chain };
        let nested = self.arena.nest(rest);
        let body = self.arena.concat([chain.first, nested]);
        let mut piece = Piece::new(self.arena.group(body, None), left.first, previous.last);
        piece.chain = Some(chain);
        piece
    }

    fn path(&mut self, parts: &[Piece]) -> Piece {
        let first = parts[0];
        let mut docs = SmallVec::<[Doc; 16]>::new();
        for pair in parts.windows(2) {
            let [left, right] = [pair[0], pair[1]];
            let layout = if self.token_kind(right.first) == TokenKind::Dot {
                Gap::Soft("")
            } else {
                Gap::Space("")
            };
            docs.push(self.join(left, right, layout));
            docs.push(right.doc);
        }
        let rest = self.arena.concat(docs);
        let nested = self.arena.nest(rest);
        let body = self.arena.concat([first.doc, nested]);
        let mut piece = Piece::new(
            self.arena.group(body, None),
            first.first,
            parts.last().unwrap().last,
        );
        piece.chain = Some(Chain {
            precedence: 12,
            first: first.doc,
            rest,
        });
        piece
    }

    fn alternatives(&mut self, variants: bool, parts: &[Piece]) -> Piece {
        // The printer indents a line when its first text is written, so only what follows
        // a break inside the alternatives is nested: an or-pattern's first alternative
        // keeps the indent of the line it starts, as every match arm does.
        let mut docs = SmallVec::<[Doc; 16]>::new();
        if variants {
            docs.push(self.arena.soft(" "));
            docs.push(parts[0].doc);
        }
        for pair in parts.windows(2) {
            let [left, right] = [pair[0], pair[1]];
            let layout = if self.token_kind(right.first) == TokenKind::Pipe {
                Gap::Soft(" ")
            } else {
                Gap::Space(" ")
            };
            docs.push(self.join(left, right, layout));
            docs.push(right.doc);
        }
        let body = self.arena.concat(docs);
        let mut body = self.arena.nest(body);
        if !variants {
            body = self.arena.concat([parts[0].doc, body]);
        }
        let doc = self.arena.group(body, None);
        Piece::new(doc, parts[0].first, parts.last().unwrap().last)
    }

    fn delimited(
        &mut self,
        id: NodeId,
        parts: &mut [Piece],
        list: Delimiters,
        root_data: bool,
        prefer_later_break: bool,
    ) -> Piece {
        use NodeKind::*;
        let start = parts.iter().position(|p| p.first == list.open).unwrap();
        let end = parts.iter().rposition(|p| p.last == list.close).unwrap();
        let kind = self.tree.node(id).kind;
        let opener = parts[start];
        let closer = parts[end];

        if matches!(
            kind,
            Call | Index | ConstructorPattern | Variant | RemovedVariant
        ) {
            parts[start].left = Spacing::Tight;
        }
        let opening = self.sequence(kind, &parts[..=start]);
        let closing = self.sequence(kind, &parts[end..]);
        let inside = &parts[start + 1..end];
        let mut docs = SmallVec::<[Doc; 16]>::new();
        let mut previous = opener;
        let empty = inside.is_empty() && opener.last + 1 == closer.first;
        let vertical = list.braces || root_data;
        let optional = list.optional_comma_at;
        for (i, &part) in inside.iter().enumerate() {
            let terminal = self.token_kind(part.first);
            let gap = if i == 0 {
                if vertical {
                    Gap::Hard(1)
                } else {
                    Gap::Soft("")
                }
            } else if part.kind.is_some()
                && (vertical || self.token_kind(previous.last) == TokenKind::Comma)
            {
                if vertical {
                    Gap::Hard(1)
                } else {
                    Gap::Soft(" ")
                }
            } else {
                Gap::Space(self.space(previous, part))
            };
            docs.push(self.join(previous, part, gap));
            let final_comma =
                i + 1 == inside.len() && optional.is_some() && terminal == TokenKind::Comma;
            docs.push(if final_comma {
                self.arena.break_only(part.doc)
            } else {
                part.doc
            });
            previous = part;
        }
        if optional.is_some_and(|at| at == previous.last + 1) {
            let mut comma = self.arena.generated(",");
            if self.token_kind(previous.last).is_raw_line() {
                let newline = self.arena.hard(1);
                comma = self.arena.concat([newline, comma]);
            }
            docs.push(self.arena.break_only(comma));
        }
        if !empty {
            let layout = if vertical {
                Gap::Hard(1)
            } else {
                Gap::Soft("")
            };
            docs.push(self.join(previous, closer, layout));
        }
        let interior = self.arena.concat(docs);
        let interior = self.arena.nest(interior);
        let body = self.arena.concat([opening, interior, closing]);
        let hug = if !root_data
            && kind == Call
            && parts[0].kind == Some(Path)
            && let Some(inner) = inside.first()
            && let Some((inner_open, inner_close)) = inner.delimited
            && opener.last + 1 == inner.first
            && (inner.last + 1 == closer.first
                || inside.len() == 2
                    && inner.last + 1 == inside[1].first
                    && inside[1].last + 1 == closer.first
                    && self.token_kind(inside[1].first) == TokenKind::Comma)
            && !super::trivia::blank(
                self.source,
                self.tree.tokens[opener.last as usize],
                self.tree.tokens[inner.first as usize],
            )
            && !super::trivia::blank(
                self.source,
                self.tree.tokens[inside.last().unwrap().last as usize],
                self.tree.tokens[closer.first as usize],
            ) {
            Some(Hug {
                body: self.arena.concat([opening, inner.doc, closing]),
                opening: self.arena.concat([opening, inner_open]),
                closing: self.arena.concat([inner_close, closing]),
            })
        } else {
            None
        };
        let doc = if empty || vertical {
            body
        } else if prefer_later_break {
            self.arena.group_before_break(body)
        } else {
            self.arena.group(body, hug)
        };
        let mut piece = Piece::new(doc, parts[0].first, parts.last().unwrap().last);
        if !empty && matches!(kind, Call | Array | Tuple | Block | Group | RepeatArray) {
            piece.delimited = Some((opening, closing));
        }
        piece
    }
}
