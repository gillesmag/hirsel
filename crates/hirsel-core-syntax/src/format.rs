//! Token-role layout adapted from Goose format.h and Hirsel's doc/trivia printer.
//! AST statement boundaries, as in Go's printer, replace source-dependent breaks.
use crate::*;
use std::io;

const LINE_WIDTH: usize = 100;
const INDENT: &str = "    ";

/// Canonical layout of a complete parse. Invalid source has no formatted result.
/// Prints every non-whitespace token verbatim, including comments and semicolons.
/// Four-space blocks and statement/field/arm lines are structural. A trailing
/// comma gives parenthesized and bracketed lists one entry per line.
/// Other lines wrap at syntax boundaries with a target of 100 columns.
/// No resolution, second parse or validation of our output is run.
pub fn format(parsed: &ParseOutput) -> Option<String> {
    if !parsed.diagnostics.is_empty() || parsed.resource_refusal.is_some() {
        return None;
    }
    let file = &parsed.syntax;
    let tokens = &file.tree.tokens;
    let mut roles = default_roles(tokens.len());
    let mut out = String::new();
    for item in file.items() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&item_text(&item, &mut roles));
    }
    let start = tokens.partition_point(|t| t.span.start < file.trailing_start);
    let tail = print(&file.source, &tokens[start..], &roles[start..]);
    out.push_str(&tail);
    Some(out)
}

/// Format a complete parse and prove that the result preserves its syntax.
/// `mode` must be the mode used to parse the input. `None` means the input
/// already carried a diagnostic or resource refusal. An error means the
/// formatter produced a result it could not prove equivalent.
pub fn format_verified(
    parsed: &ParseOutput,
    mode: ParseMode,
    symbols: &mut Symbols,
) -> io::Result<Option<String>> {
    let Some(output) = format(parsed) else {
        return Ok(None);
    };
    if output != parsed.syntax.source {
        verify_format(parsed, &output, mode, symbols)?;
    }
    Ok(Some(output))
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
    fn tokens(file: &SyntaxFile) -> impl Iterator<Item = (TokenKind, &str)> {
        file.tree
            .tokens
            .iter()
            .zip(0..)
            .map(move |(token, i)| (token.kind, file.tree.token_text(&file.source, TokenId(i))))
    }
    if !tokens(before).eq(tokens(after)) {
        return Err(failure("formatted source changed tokens or comments"));
    }
    if !same_ast(before, after) {
        return Err(failure("formatted source changed the syntax tree"));
    }
    // Identical token streams make comment indices directly comparable. The
    // parser assigns leading and trailing comments to items or to the file tail.
    fn comments(item: Item<'_>) -> impl Iterator<Item = u32> {
        item.range
            .tokens
            .clone()
            .filter(move |&i| item.tree.tokens[i as usize].kind.is_trivia())
    }
    if !before
        .items()
        .zip(after.items())
        .all(|(a, b)| comments(a).eq(comments(b)))
    {
        return Err(failure("formatted source changed item comment attachment"));
    }
    Ok(())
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

#[derive(Clone, Copy, Default)]
struct Role {
    line_before: bool,
    line_after: bool,
    wrap_before: bool,
    call_argument_tokens: usize,
    /// First and last token of an all-or-nothing separator chain, and its separators.
    chain_start: bool,
    chain_last: bool,
    separator: bool,
    open: bool,
    close: bool,
    unary: bool,
    tuple_index: bool,
    attach: bool,
    spaced_colon: bool,
    list_literal: bool,
    inline_semicolon: bool,
}

fn default_roles(len: usize) -> Vec<Role> {
    #[cfg(test)]
    ROLE_SLOTS_INITIALIZED.with(|slots| slots.set(slots.get() + len));
    vec![Role::default(); len]
}

#[cfg(test)]
thread_local! {
    static ROLE_SLOTS_INITIALIZED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_role_slots_initialized() -> usize {
    ROLE_SLOTS_INITIALIZED.with(|slots| slots.replace(0))
}

fn item_text(item: &Item, roles: &mut [Role]) -> String {
    let tree = &item.tree;
    for i in item.range.nodes.start as usize..item.range.nodes.end as usize {
        let node = &tree.nodes[i];
        let children = tree.children(NodeId(i as u32));
        let range = node.origin.tokens.start as usize..node.origin.tokens.end as usize;
        match node.kind {
            NodeKind::Block | NodeKind::Fields => {
                indent_between(roles, range.start, range.end - 1);
                for &child in children {
                    roles[tree.node(child).origin.tokens.start as usize].line_before = true;
                }
            }
            NodeKind::Match => {
                let subject = tree.node(children[0]);
                let open = (subject.origin.tokens.end as usize..range.end)
                    .find(|&t| tree.tokens[t].kind == TokenKind::LBrace)
                    .unwrap();
                indent_between(roles, open, range.end - 1);
                for &child in &children[1..] {
                    roles[tree.node(child).origin.tokens.start as usize].line_before = true;
                }
            }
            NodeKind::Attribute => roles[range.end - 1].line_after = true,
            NodeKind::Parameters => roles[range.start].attach = true,
            NodeKind::Array => roles[range.start].list_literal = true,
            NodeKind::Ascription => roles[node.token.unwrap().0 as usize].spaced_colon = true,
            NodeKind::BytesOf => {
                let open = (range.start + 1..range.end)
                    .find(|&t| !tree.tokens[t].kind.is_trivia())
                    .unwrap();
                roles[open].attach = true;
            }
            NodeKind::RepeatArray => {
                roles[range.start].list_literal = true;
                let end = tree.node(children[0]).origin.tokens.end as usize;
                let semicolon = (end..range.end)
                    .find(|&i| tree.tokens[i].kind == TokenKind::Semicolon)
                    .unwrap();
                roles[semicolon].inline_semicolon = true;
            }
            NodeKind::Projection => {
                let index = node.token.unwrap().0 as usize;
                roles[index].tuple_index = tree.tokens[index].kind == TokenKind::Integer;
            }
            NodeKind::Unary => {
                if let Some(token) = node.token {
                    roles[token.0 as usize].unary = true;
                }
            }
            NodeKind::Assign | NodeKind::Binary => {
                roles[tree.node(children[1]).origin.tokens.start as usize].wrap_before = true;
            }
            NodeKind::Constant | NodeKind::Let | NodeKind::LetMut | NodeKind::Arm => {
                for &child in children {
                    let start = tree.node(child).origin.tokens.start as usize;
                    let previous = tree.tokens[range.start..start]
                        .iter()
                        .rfind(|token| !token.kind.is_trivia());
                    if previous.is_some_and(|token| matches!(token.symbol, sym::EQ | sym::FATARROW))
                    {
                        roles[start].wrap_before = true;
                    }
                }
            }
            NodeKind::ResultType => {
                // In a callable field, a newline before the arrow can end the field.
                roles[tree.node(children[0]).origin.tokens.start as usize].wrap_before = true;
            }
            NodeKind::Outlives => roles[range.start].wrap_before = true,
            // A variant list fits on its line or puts every variant on its own line.
            NodeKind::Variants | NodeKind::OrPattern if children.len() > 1 => {
                roles[range.start].chain_start = true;
                roles[range.end - 1].chain_last = true;
                for pair in children.windows(2) {
                    let start = tree.node(pair[0]).origin.tokens.end as usize;
                    let end = tree.node(pair[1]).origin.tokens.start as usize;
                    let pipe = (start..end)
                        .find(|&i| tree.tokens[i].symbol == sym::PIPE)
                        .unwrap();
                    roles[pipe].separator = true;
                }
            }
            // `e ?=> |p| v`: the arm's pipes hug its pattern.
            NodeKind::Try
                if children.len() == 2 && tree.node(children[1]).kind == NodeKind::Arm =>
            {
                let pattern = tree.node(tree.children(children[1])[0]);
                roles[pattern.origin.tokens.start as usize].attach = true;
                let close = (pattern.origin.tokens.end as usize..range.end)
                    .find(|&t| !tree.tokens[t].kind.is_trivia())
                    .unwrap();
                roles[close].attach = true;
            }
            NodeKind::Call | NodeKind::Index => {
                let callee_end = tree.node(children[0]).origin.tokens.end as usize;
                let open = (callee_end..range.end)
                    .find(|&t| !tree.tokens[t].kind.is_trivia())
                    .unwrap();
                roles[open].attach = true;
            }
            _ => {}
        }
        let entries = match node.kind {
            NodeKind::Parameters
            | NodeKind::Generics
            | NodeKind::Tuple
            | NodeKind::TupleType
            | NodeKind::TuplePattern
            | NodeKind::Array
            | NodeKind::Variant
            | NodeKind::RemovedVariant => children,
            NodeKind::Call | NodeKind::TypeArguments | NodeKind::ConstructorPattern => {
                &children[1..]
            }
            _ => continue,
        };
        // SEM-10 `was` names follow a variant's payload list.
        let payloads = entries
            .iter()
            .take_while(|&&entry| tree.node(entry).kind != NodeKind::Was)
            .count();
        let close = if payloads < entries.len() {
            let Some(&last) = entries[..payloads].last() else {
                continue;
            };
            (tree.node(last).origin.tokens.end as usize..range.end)
                .find(|&t| tree.tokens[t].symbol == sym::RPAREN)
                .unwrap()
        } else {
            range.end - 1
        };
        layout_list(
            tree,
            roles,
            range.start,
            close,
            &entries[..payloads],
            node.kind == NodeKind::Call,
        );
    }
    print(
        item.text,
        &tree.tokens[item.range.tokens.start as usize..item.range.tokens.end as usize],
        &roles[item.range.tokens.start as usize..item.range.tokens.end as usize],
    )
}

fn layout_list(
    tree: &Tree,
    roles: &mut [Role],
    start: usize,
    close: usize,
    entries: &[NodeId],
    call: bool,
) {
    let (Some(&first), Some(&last)) = (entries.first(), entries.last()) else {
        return;
    };
    let last_end = tree.node(last).origin.tokens.end as usize;
    let trailing = tree.tokens[last_end..close]
        .iter()
        .find(|token| !token.kind.is_trivia());
    if !trailing.is_some_and(|token| token.kind == TokenKind::Comma) {
        for &entry in entries {
            let range = &tree.node(entry).origin.tokens;
            let role = &mut roles[range.start as usize];
            role.wrap_before = true;
            if call {
                let end = if entry == last {
                    close + 1
                } else {
                    range.end as usize
                };
                role.call_argument_tokens = end - range.start as usize;
            }
        }
        return;
    }
    let first_start = tree.node(first).origin.tokens.start as usize;
    let open = (start..first_start)
        .rfind(|&t| !tree.tokens[t].kind.is_trivia())
        .unwrap();
    indent_between(roles, open, close);
    for &entry in entries {
        roles[tree.node(entry).origin.tokens.start as usize].line_before = true;
    }
}

fn indent_between(roles: &mut [Role], open: usize, close: usize) {
    if close > open + 1 {
        roles[open].open = true;
        roles[open].line_after = true;
        roles[close].close = true;
        roles[close].line_before = true;
    }
}

#[derive(Clone, Copy)]
struct Wrap {
    offset: usize,
    spaced: bool,
    column: usize,
    token: usize,
}

fn print(text: &str, tokens: &[Token], roles: &[Role]) -> String {
    let mut out = String::new();
    let mut indent = 0;
    let mut column = 0;
    let mut wrap = None;
    let mut outer_arguments: Vec<Wrap> = Vec::new();
    let mut chains = smallvec::SmallVec::<[bool; 4]>::new();
    let mut line = false;
    let mut raw_indent = 0;
    let mut previous: Option<(TokenKind, Role)> = None;
    let mut entries = tokens.iter().zip(roles).enumerate();
    while let Some((index, (token, &role))) = entries.next() {
        // LANG-1 forbids wrapping a cooked literal, even inside a field expression.
        let mut end = token.span.end;
        if token.kind == TokenKind::FormatStart {
            let mut depth = 1;
            for (_, (inner, _)) in entries.by_ref() {
                match inner.kind {
                    TokenKind::FormatStart => depth += 1,
                    TokenKind::FormatEnd => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    end = inner.span.end;
                    break;
                }
            }
        }
        let raw = &text[token.span.start as usize..end as usize];
        let original_newline = previous.is_none() || token.line_before;
        if token.kind == TokenKind::Eof {
            continue;
        }
        if role.close {
            indent -= 1;
        }
        let comment = token.kind.is_trivia();
        let trailing = comment && !original_newline;
        let raw_line = token.kind.is_raw_line();
        let previous_raw_line = previous.is_some_and(|(kind, _)| kind.is_raw_line());
        if token.kind == TokenKind::RawLine {
            raw_indent = usize::from(!role.line_before);
        }
        // A chain that does not fit flat on this line starts on a new, deeper line
        // and puts each separator at the start of its own line at that depth.
        if role.chain_start {
            let start = if out.is_empty() || out.ends_with('\n') {
                INDENT.len() * indent
            } else {
                column + 1
            };
            let broken = flat_width(
                text,
                &tokens[index..],
                &roles[index..],
                LINE_WIDTH.saturating_sub(start),
                true,
            )
            .is_none();
            chains.push(broken);
            indent += usize::from(broken);
        }
        let line_before = role.line_before
            || (chains.last() == Some(&true) && (role.chain_start || role.separator));
        // A trailing comment belongs before the previous token's pending break.
        // An indented group opener always puts its contents on a new line.
        let after_open = previous.is_some_and(|(_, r)| r.open);
        let break_here = raw_line
            || line_before
            || (line && (!trailing || after_open))
            || (comment && original_newline);
        if break_here && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if index > 0
            && tokens[index - 1].kind == TokenKind::DocLine
            && !doc_attaches_to(&tokens[index - 1], text, token.span.start)
        {
            out.push('\n');
        }
        if token.kind == TokenKind::RawLine && previous_raw_line {
            out.push('\n');
        }
        if out.is_empty() || out.ends_with('\n') {
            let continued = !line_before
                && (grammar::line_continuation(token.symbol)
                    || grammar::ASSIGN.contains(&token.symbol));
            let depth = indent
                + if raw_line {
                    raw_indent
                } else {
                    usize::from(continued)
                };
            out.push_str(&INDENT.repeat(depth));
            column = INDENT.len() * depth;
            wrap = None;
            outer_arguments.clear();
        } else {
            let spaced = previous.is_some_and(|(kind, before)| {
                comment || kind.is_trivia() || space(kind, before, token.kind, role)
            });
            let prefix = column + usize::from(spaced);
            if role.wrap_before && prefix > INDENT.len() * (indent + 1) {
                let point = Wrap {
                    offset: out.len(),
                    spaced,
                    column: prefix,
                    token: index,
                };
                if role.call_argument_tokens != 0 {
                    while outer_arguments.last().is_some_and(|outer| {
                        outer.token + roles[outer.token].call_argument_tokens <= index
                    }) {
                        outer_arguments.pop();
                    }
                    outer_arguments.push(point);
                }
                wrap = Some(point);
            }
            if spaced {
                out.push(' ');
            }
            column = prefix;
        }
        out.push_str(raw);
        column += raw.chars().count();
        if column > LINE_WIDTH
            && !comment
            && let Some(point) = wrap.take()
        {
            let padding = INDENT.repeat(indent + 1);
            // Prefer a complete enclosing argument when it fits on the continuation line.
            let available = LINE_WIDTH.saturating_sub(padding.len());
            let point = if roles[point.token].call_argument_tokens == 0 {
                &point
            } else {
                outer_arguments
                    .iter()
                    .find(|outer| {
                        let end = outer.token + roles[outer.token].call_argument_tokens;
                        outer.token < point.token
                            && index < end
                            && flat_width(
                                text,
                                &tokens[outer.token..end],
                                &roles[outer.token..end],
                                available,
                                false,
                            )
                            .is_some()
                    })
                    .unwrap_or(&point)
            };
            column = padding.len() + column - point.column;
            let end = point.offset + usize::from(point.spaced);
            out.replace_range(point.offset..end, &format!("\n{padding}"));
            outer_arguments.clear();
        }
        if role.open {
            indent += 1;
        }
        if role.chain_last && chains.pop() == Some(true) {
            indent -= 1;
        }
        // Every comment runs to its line end (LANG-1), and no token spans a line.
        line = raw_line
            || (trailing && line)
            || role.line_after
            || (token.kind == TokenKind::Semicolon && !role.inline_semicolon)
            || comment;
        previous = Some((token.kind, role));
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Width on one line, if the tokens fit without a forced break.
fn flat_width(
    text: &str,
    tokens: &[Token],
    roles: &[Role],
    available: usize,
    chain: bool,
) -> Option<usize> {
    let mut width = 0;
    let mut depth = 0;
    let mut previous: Option<(TokenKind, Role)> = None;
    for (token, &role) in tokens.iter().zip(roles) {
        if token.kind.is_trivia()
            || token.kind.is_raw_line()
            || token.kind == TokenKind::FormatStart
            || (previous.is_some() && role.line_before)
            || role.line_after
            || role.open
            || (token.kind == TokenKind::Semicolon && !role.inline_semicolon)
        {
            return None;
        }
        if let Some((kind, before)) = previous {
            width += usize::from(space(kind, before, token.kind, role));
        }
        width += text[token.span.start as usize..token.span.end as usize]
            .chars()
            .count();
        if width > available {
            return None;
        }
        if chain {
            depth += usize::from(role.chain_start);
            if role.chain_last {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        previous = Some((token.kind, role));
    }
    Some(width)
}

fn space(a: TokenKind, before: Role, b: TokenKind, role: Role) -> bool {
    use TokenKind::*;
    if role.attach {
        return false;
    }
    if role.spaced_colon {
        return true;
    }
    if matches!(b, Comma | Colon | Semicolon | RParen | RBracket | Question) {
        return false;
    }
    if b == Dot {
        // Projection indices already followed a dot, so the lexer scans them as integers.
        return !before.tuple_index && matches!(a, Integer | Float);
    }
    if matches!(a, LParen | LBracket | Dot | At) {
        return false;
    }
    if a == LBrace && b == RBrace {
        return false;
    }
    if before.unary && a.is_punctuation() {
        return false;
    }
    if b == LBracket {
        return role.list_literal;
    }
    if b == LParen {
        return !matches!(a, TokenKind::Ident | KwFn);
    }
    true
}
