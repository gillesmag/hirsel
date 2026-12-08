use crate::{NodeId, NodeKind, TokenKind, Tree};

#[derive(Clone, Copy)]
pub(super) struct Delimiters {
    pub open: u32,
    pub close: u32,
    pub optional_comma_at: Option<u32>,
    pub braces: bool,
}

pub(super) fn delimiters(tree: &Tree, id: NodeId) -> Option<Delimiters> {
    use NodeKind::*;
    let node = tree.node(id);
    let children = tree.children(id);
    let range = &node.origin.tokens;
    let (open, close, entries, optional) = match node.kind {
        Parameters | Generics | Array | Tuple | TupleType | TuplePattern => (
            range.start,
            range.end - 1,
            children,
            matches!(node.kind, Parameters | Generics | Array) || children.len() > 1,
        ),
        Call | ExplicitCallee | TypeArguments | ConstructorPattern | Index | Match => {
            let start = if node.kind == ExplicitCallee {
                node.token?.0 + 1
            } else {
                tree.node(children[0]).origin.tokens.end
            };
            let open = next_significant(tree, start, range.end)?;
            let delimiter = match node.kind {
                Call | ConstructorPattern => TokenKind::LParen,
                Match => TokenKind::LBrace,
                _ => TokenKind::LBracket,
            };
            if tree.tokens[open as usize].kind != delimiter {
                return None;
            }
            (
                open,
                range.end - 1,
                &children[1..],
                !matches!(node.kind, Index | Match),
            )
        }
        Variant | RemovedVariant => {
            let limit = children
                .iter()
                .find(|&&id| tree.node(id).kind == Was)
                .map_or(range.end, |&id| tree.node(id).origin.tokens.start);
            let open = next_significant(tree, node.token?.0 + 1, limit)?;
            let close = previous_significant(tree, open + 1, limit)?;
            if tree.tokens[open as usize].kind != TokenKind::LParen {
                return None;
            }
            let payloads = children.partition_point(|&id| tree.node(id).kind != Was);
            (open, close, &children[..payloads], true)
        }
        Block | Fields | Group | GroupType | Unit | UnitType | UnitPattern | RepeatArray
        | Ascription => (range.start, range.end - 1, children, false),
        BytesOf => (
            next_significant(tree, range.start + 1, range.end)?,
            range.end - 1,
            children,
            false,
        ),
        _ => return None,
    };
    Some(Delimiters {
        open,
        close,
        optional_comma_at: optional
            .then(|| entries.last())
            .flatten()
            .map(|&id| tree.node(id).origin.tokens.end),
        braces: matches!(node.kind, Block | Fields | Match),
    })
}

pub(super) fn next_significant(tree: &Tree, start: u32, end: u32) -> Option<u32> {
    (start..end).find(|&i| !tree.tokens[i as usize].kind.is_trivia())
}

fn previous_significant(tree: &Tree, start: u32, end: u32) -> Option<u32> {
    (start..end).rfind(|&i| !tree.tokens[i as usize].kind.is_trivia())
}
