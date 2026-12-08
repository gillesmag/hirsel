use super::doc::{Arena, Doc};
use crate::{Token, TokenKind, Tree};

#[derive(Clone, Copy)]
pub(super) enum Gap {
    Space(&'static str),
    Soft(&'static str),
    Hard(u8),
    Items,
}

/// A gap separates its tokens by a blank line exactly when
/// [`crate::blank_boundary`] says so, the same rule `///` attachment uses.
pub(super) fn blank(source: &str, left: Token, right: Token) -> bool {
    crate::blank_boundary(source, left.span.end, right.span.start)
}

/// The caller supplies consecutive terminals of a syntax production (including
/// child boundaries). Their gap owns the intervening comments by occurrence.
/// A same-line comment stays with the preceding terminal, including at an opener.
pub(super) fn gap(
    arena: &mut Arena<'_>,
    source: &str,
    tree: &Tree,
    left: Option<u32>,
    right: u32,
    layout: Gap,
) -> Doc {
    let start = left.map_or(0, |i| i + 1);
    let mut docs = smallvec::SmallVec::<[Doc; 8]>::new();
    let mut previous = left.map(|i| tree.tokens[i as usize]);
    // An authored blank line already separates the items. In particular,
    // a marker immediately after an item can precede that separation.
    let mut item_boundary = matches!(layout, Gap::Items)
        && left.is_some_and(|left| {
            !tree.tokens[left as usize..=right as usize]
                .windows(2)
                .any(|pair| blank(source, pair[0], pair[1]))
        });
    for &comment in &tree.tokens[start as usize..right as usize] {
        debug_assert!(comment.kind.is_trivia());
        if previous.is_some() && !comment.line_before {
            docs.push(arena.suffix(comment.span));
        } else {
            if let Some(previous) = previous {
                docs.push(
                    arena.hard(if item_boundary || blank(source, previous, comment) {
                        2
                    } else {
                        1
                    }),
                );
            }
            docs.push(arena.source(comment.span));
            item_boundary = false;
        }
        previous = Some(comment);
    }
    let next = tree.tokens[right as usize];
    if let Some(previous) = previous {
        let trailing = next.kind == TokenKind::Eof;
        let preserve_blank = !trailing && blank(source, previous, next);
        let sep = if item_boundary || preserve_blank {
            arena.hard(2)
        } else if previous.kind.is_trivia()
            || previous.kind.is_raw_line()
            || next.kind.is_raw_line()
        {
            if !trailing && previous.kind == TokenKind::RawLine && next.kind == TokenKind::RawLine {
                arena.hard(2)
            } else {
                arena.hard(1)
            }
        } else {
            match layout {
                Gap::Space(space) => arena.generated(space),
                Gap::Soft(space) => arena.soft(space),
                Gap::Hard(lines) => arena.hard(lines),
                Gap::Items => arena.hard(1),
            }
        };
        docs.push(sep);
    }
    arena.concat(docs)
}
