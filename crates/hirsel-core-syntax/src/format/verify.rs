use super::{
    lists::{delimiters, next_significant},
    trivia::blank,
};
use crate::*;
use std::io;

fn token_ranks(file: &SyntaxFile) -> Vec<usize> {
    let tree = &file.tree;
    let mut ranks = vec![0; tree.tokens.len() + 1];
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
                ranks[comma as usize + 1] = 1;
            }
            pending.extend(tree.children(node));
        }
    }
    for i in 1..ranks.len() {
        ranks[i] = ranks[i - 1] + 1 - ranks[i];
    }
    ranks
}

/// Reparse a candidate layout and check that it preserves the original
/// tokens, tree and comment attachment. Use the original parse mode.
pub fn verify_format(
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
    let before_ranks = token_ranks(before);
    let after_ranks = token_ranks(after);
    if !tokens(before, &before_ranks)
        .map(|token| (token.kind, token.text))
        .eq(tokens(after, &after_ranks).map(|token| (token.kind, token.text)))
    {
        return Err(failure("formatted source changed tokens or comments"));
    }
    if !same_ast(before, after) || !same_paths(before, after, &before_ranks, &after_ranks) {
        return Err(failure("formatted source changed the syntax tree"));
    }
    if !comments(before, &before_ranks).eq(comments(after, &after_ranks)) {
        return Err(failure("formatted source changed item comment attachment"));
    }
    Ok(())
}

struct Site<'a> {
    kind: TokenKind,
    text: &'a str,
    token: Token,
    index: usize,
    item: usize,
}

fn tokens<'a>(file: &'a SyntaxFile, ranks: &'a [usize]) -> impl Iterator<Item = Site<'a>> {
    let mut items = file.items.iter().peekable();
    let mut item = 0;
    file.tree
        .tokens
        .iter()
        .copied()
        .enumerate()
        .filter_map(move |(i, token)| {
            if ranks[i] == ranks[i + 1] {
                return None;
            }
            while items
                .peek()
                .is_some_and(|range| range.tokens.end as usize <= i)
            {
                items.next();
                item += 1;
            }
            Some(Site {
                kind: token.kind,
                text: &file.source[token.span.start as usize..token.span.end as usize],
                token,
                item,
                index: i,
            })
        })
}

#[derive(PartialEq, Eq)]
struct CommentSlot {
    // The verified syntax paths and normalized token tape identify both
    // sides of this gap, including punctuation between direct children.
    occurrence: usize,
    item: usize,
    suffix: bool,
    blank_before: bool,
    blank_after: bool,
}

fn comments<'a>(
    file: &'a SyntaxFile,
    ranks: &'a [usize],
) -> impl Iterator<Item = CommentSlot> + 'a {
    tokens(file, ranks)
        .enumerate()
        .filter_map(move |(occurrence, site)| {
            if !site.kind.is_trivia() {
                return None;
            }
            let start = site
                .item
                .checked_sub(1)
                .and_then(|previous| file.items.get(previous))
                .map_or(0, |item| item.tokens.end);
            let end = file
                .items
                .get(site.item)
                .map_or(file.tree.tokens.len(), |item| item.tokens.end as usize);
            let i = site.index;
            // Classify authored blank boundaries against the actual neighboring
            // tokens. A comma on a separate line is not a blank line.
            let left = (i > start as usize).then(|| file.tree.tokens[i - 1]);
            let right = (i + 1 < end).then(|| file.tree.tokens[i + 1]);
            Some(CommentSlot {
                occurrence,
                item: site.item,
                suffix: i != 0 && !site.token.line_before,
                blank_before: left.is_some_and(|left| blank(&file.source, left, site.token)),
                blank_after: right.is_some_and(|right| {
                    right.kind != TokenKind::Eof && blank(&file.source, site.token, right)
                }),
            })
        })
}

fn same_paths(before: &SyntaxFile, after: &SyntaxFile, left: &[usize], right: &[usize]) -> bool {
    fn verbatim<'a>(file: &'a SyntaxFile, node: &Node) -> &'a str {
        let start = file.tree.tokens[node.origin.tokens.start as usize]
            .span
            .start;
        let end = file.tree.tokens[node.origin.tokens.end as usize - 1]
            .span
            .end;
        &file.source[start as usize..end as usize]
    }
    before
        .tree
        .nodes
        .iter()
        .zip(&after.tree.nodes)
        .all(|(a, b)| {
            left[a.origin.tokens.start as usize] == right[b.origin.tokens.start as usize]
                && left[a.origin.tokens.end as usize] == right[b.origin.tokens.end as usize]
                && a.token.map(|t| left[t.0 as usize]) == b.token.map(|t| right[t.0 as usize])
                && (a.kind != NodeKind::Interpolation || verbatim(before, a) == verbatim(after, b))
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
