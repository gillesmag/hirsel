use super::{
    lists::{delimiters, next_significant},
    trivia::blank,
};
use crate::*;
use std::io;

pub(super) fn optional_commas(file: &SyntaxFile) -> Vec<u32> {
    let tree = &file.tree;
    let mut commas = vec![];
    let mut pending = Vec::new();
    for item in file.items() {
        pending.push(item.root);
        while let Some(node) = pending.pop() {
            if tree.node(node).kind == NodeKind::Interpolation {
                continue;
            }
            if let Some(list) = delimiters(tree, node)
                && let Some(start) = list.optional_comma_at
                && let Some(comma) = next_significant(tree, start, list.close)
                && tree.tokens[comma as usize].kind == TokenKind::Comma
            {
                commas.push(comma);
            }
            pending.extend(tree.children(node));
        }
    }
    commas.sort_unstable();
    commas
}

pub(crate) fn verify_format(
    original: &ParseOutput,
    output: &str,
    mode: ParseMode,
    symbols: &mut Symbols,
) -> io::Result<()> {
    let reparsed = parse(output, mode, symbols);
    let failure = |reason| io::Error::other(format!("internal formatter error: {reason}"));
    if !reparsed.diagnostics.is_empty() || reparsed.resource_refusal.is_some() {
        return Err(failure("formatted source did not parse cleanly"));
    }
    let before = &original.syntax;
    let after = &reparsed.syntax;
    let before_commas = optional_commas(before);
    let after_commas = optional_commas(after);
    if !tokens(before, &before_commas)
        .map(|token| (token.kind, token.text))
        .eq(tokens(after, &after_commas).map(|token| (token.kind, token.text)))
    {
        return Err(failure("formatted source changed tokens or comments"));
    }
    if !same_ast(before, after) {
        return Err(failure("formatted source changed the syntax tree"));
    }
    if !comments(before, &before_commas).eq(comments(after, &after_commas)) {
        return Err(failure("formatted source changed item comment attachment"));
    }
    Ok(())
}

struct Site<'a> {
    kind: TokenKind,
    text: &'a str,
    token: Token,
    item: usize,
}

fn tokens<'a>(file: &'a SyntaxFile, commas: &'a [u32]) -> impl Iterator<Item = Site<'a>> {
    let mut commas = commas.iter().copied().peekable();
    let mut items = file.items.iter().peekable();
    let mut item = 0;
    file.tree
        .tokens
        .iter()
        .copied()
        .zip(0u32..)
        .filter_map(move |(token, i)| {
            if commas.peek() == Some(&i) {
                commas.next();
                return None;
            }
            while items.peek().is_some_and(|range| range.tokens.end <= i) {
                items.next();
                item += 1;
            }
            Some(Site {
                kind: token.kind,
                text: &file.source[token.span.start as usize..token.span.end as usize],
                token,
                item,
            })
        })
}

#[derive(PartialEq, Eq)]
struct CommentSlot {
    // The verified syntax tree and normalized token tape identify both sides
    // of this gap, including punctuation between direct children.
    occurrence: usize,
    item: usize,
    suffix: bool,
    blank_before: bool,
    blank_after: bool,
}

fn comments<'a>(file: &'a SyntaxFile, commas: &'a [u32]) -> impl Iterator<Item = CommentSlot> + 'a {
    let mut tokens = tokens(file, commas).enumerate().peekable();
    let mut previous: Option<Site<'_>> = None;
    std::iter::from_fn(move || {
        while let Some((occurrence, site)) = tokens.next() {
            let slot = site.kind.is_trivia().then(|| CommentSlot {
                occurrence,
                item: site.item,
                suffix: previous.is_some() && !site.token.line_before,
                blank_before: previous.as_ref().is_some_and(|left| {
                    left.item == site.item && blank(&file.source, left.token, site.token)
                }),
                blank_after: tokens.peek().is_some_and(|(_, right)| {
                    right.item == site.item
                        && right.kind != TokenKind::Eof
                        && blank(&file.source, site.token, right.token)
                }),
            });
            previous = Some(site);
            if slot.is_some() {
                return slot;
            }
        }
        None
    })
}

pub(crate) fn same_ast(before: &SyntaxFile, after: &SyntaxFile) -> bool {
    fn nodes(item: Item<'_>) -> impl Iterator<Item = NodeId> {
        item.range.nodes.clone().map(NodeId)
    }
    fn token<'a>(item: Item<'a>, node: &Node) -> Option<&'a str> {
        node.token.map(|id| item.tree.token_text(item.text, id))
    }
    before.items.len() == after.items.len()
        && before.items().zip(after.items()).all(|(a, b)| {
            a.root.0 - a.range.nodes.start == b.root.0 - b.range.nodes.start
                && a.range.nodes.len() == b.range.nodes.len()
                && nodes(a).zip(nodes(b)).all(|(aid, bid)| {
                    let left = a.tree.node(aid);
                    let right = b.tree.node(bid);
                    left.kind == right.kind
                        && token(a, left) == token(b, right)
                        && a.tree
                            .children(aid)
                            .iter()
                            .map(|id| id.0 - a.range.nodes.start)
                            .eq(b
                                .tree
                                .children(bid)
                                .iter()
                                .map(|id| id.0 - b.range.nodes.start))
                })
        })
}
