mod attribute;
mod borrowed;
mod patterns;
pub use borrowed::{DataParseError, DataSyntax, parse_data, parse_data_file};
mod budget;
mod document;
mod header;
mod loops;
mod marks;
mod members;
mod recovery;
mod strings;
mod subject;

use crate::{grammar::*, *};
type Nodes = smallvec::SmallVec<[NodeId; 24]>;
use smallvec::smallvec;
type Parsed<T> = Result<T, ()>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Header {
    Function,
    Callable,
    Closure,
}

pub const PARSER_NESTING_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ParseMode {
    Source,
    Signatures,
    Foreign,
    Data,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceRefusal {
    /// Site is file start because byte lengths past `u32` cannot be spanned.
    SourceTooLarge {
        bytes: u64,
    },
    ParserStack {
        at: Span,
        limit: usize,
    },
}
impl ResourceRefusal {
    pub fn site(&self) -> Span {
        match self {
            Self::SourceTooLarge { .. } => Span::default(),
            Self::ParserStack { at, .. } => *at,
        }
    }
}
impl std::fmt::Display for ResourceRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SourceTooLarge { bytes } => write!(
                f,
                "source of {bytes} bytes exceeds the u32-indexed byte capacity of {} bytes",
                u32::MAX
            ),
            Self::ParserStack { at, limit } => write!(
                f,
                "parser nesting limit of {limit} active productions reached at bytes {}..{}",
                at.start, at.end
            ),
        }
    }
}
#[derive(Clone, Debug)]
pub struct ParseOutput {
    pub syntax: SyntaxFile,
    pub diagnostics: Vec<Diagnostic>,
    pub resource_refusal: Option<ResourceRefusal>,
}

mod entry;
pub(crate) use entry::parse_derived;
pub use entry::{parse, parse_bytes};

struct Parser<'a, const BORROWED: bool = false> {
    host_memory: bool,
    data_error: Option<Span>,
    text: &'a str,
    symbols: Option<&'a Symbols>,
    tokens: Vec<Token>,
    significant: Vec<usize>,
    current: Token,
    current_index: usize,
    resolution_size: ResolutionSize,
    pos: usize,
    tree: Tree,
    base: u32,
    whitespace: usize,
    depth: usize,
    delimiter_pos: usize,
    delimiters: smallvec::SmallVec<[(usize, Symbol); 8]>,
    delimiter_openings: [Vec<usize>; 3],
    diagnostics: Vec<Diagnostic>,
    resource: Option<ResourceRefusal>,
    mode: ParseMode,
}

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    fn index(&self) -> usize {
        self.current_index
    }
    fn token(&self, n: usize) -> &Token {
        if n == 0 {
            &self.current
        } else {
            &self.tokens[self.significant[(self.pos + n).min(self.significant.len() - 1)]]
        }
    }
    fn word(&self, n: usize) -> Symbol {
        self.token(n).symbol
    }
    fn at(&self, word: Symbol) -> bool {
        self.current.symbol == word
    }
    fn eof(&self) -> bool {
        self.token(0).kind == TokenKind::Eof
    }
    #[inline(always)]
    fn bump(&mut self) -> TokenId {
        let id = TokenId(self.index() as u32);
        if !self.eof() {
            self.pos += 1;
            self.current_index = self.significant[self.pos];
            self.current = self.tokens[self.current_index];
        }
        id
    }
    #[inline(always)]
    fn eat(&mut self, word: Symbol) -> bool {
        if self.at(word) {
            self.bump();
            true
        } else {
            false
        }
    }
    #[inline]
    fn expect(&mut self, word: Symbol) -> Parsed<()> {
        if self.eat(word) {
            Ok(())
        } else {
            self.expected(word)
        }
    }
    #[inline]
    fn name(&mut self) -> Parsed<TokenId> {
        if self.token(0).kind == TokenKind::Ident && !self.at(sym::UNDERSCORE) {
            Ok(self.bump())
        } else {
            self.name_error()
        }
    }
    #[cold]
    fn name_error<T>(&mut self) -> Parsed<T> {
        if BORROWED {
            return self.data_refusal(self.current.span);
        }
        self.fail_expected(
            if self.token(0).kind.is_keyword() {
                "LANG-2"
            } else {
                "LANG-5"
            },
            "non-keyword identifier",
            self.name_message(),
        )
    }
    fn newline(&self) -> bool {
        self.token(0).line_before
    }
    fn continuing(&self) -> bool {
        self.whitespace > 0 || !self.newline()
    }
    fn bare_exit(&self, node: NodeId) -> bool {
        matches!(
            self.tree.node(node).kind,
            NodeKind::Return | NodeKind::Break | NodeKind::Continue
        ) && self.tree.children(node).is_empty()
    }
    #[inline(always)]
    fn node(
        &mut self,
        start: usize,
        kind: NodeKind,
        token: Option<TokenId>,
        children: &[NodeId],
    ) -> Parsed<NodeId> {
        if BORROWED
            && (self.tree.nodes.try_reserve(1).is_err()
                || self.tree.edges.try_reserve(children.len()).is_err())
        {
            self.host_memory = true;
            return Err(());
        }
        self.resolution_size.add(kind);
        let first = self.significant[start];
        let last = if self.pos > start {
            self.significant[self.pos - 1] + 1
        } else {
            first
        };
        let span = Span {
            start: self.tokens[first].span.start - self.base,
            end: if last > first {
                self.tokens[last - 1].span.end - self.base
            } else {
                self.tokens[first].span.start - self.base
            },
        };
        let edge = self.tree.edges.len() as u32;
        self.tree.edges.extend_from_slice(children);
        let id = NodeId(self.tree.nodes.len() as u32);
        self.tree.nodes.push(Node {
            kind,
            token,
            origin: Origin {
                span,
                tokens: first as u32..last as u32,
            },
            children: edge..self.tree.edges.len() as u32,
        });
        Ok(id)
    }
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        // Finite compiler stack bound, not a language nesting limit; callers must
        // not publish the incomplete result as parsed source.
        if self.depth >= PARSER_NESTING_LIMIT {
            self.resource = Some(ResourceRefusal::ParserStack {
                at: self.token(0).span,
                limit: PARSER_NESTING_LIMIT,
            });
            return Err(());
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }
    fn required<T>(&mut self, f: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        f(self)
    }
    #[inline]
    fn reserve_children(&mut self, nodes: &mut Nodes, additional: usize) -> Parsed<()> {
        if BORROWED && nodes.try_reserve(additional).is_err() {
            self.host_memory = true;
            return Err(());
        }
        Ok(())
    }
    fn list(&mut self, close: Symbol, f: impl FnMut(&mut Self) -> Parsed<NodeId>) -> Parsed<Nodes> {
        let mut nodes = smallvec![];
        self.list_into(close, &mut nodes, f)?;
        Ok(nodes)
    }
    fn list_into(
        &mut self,
        close: Symbol,
        nodes: &mut Nodes,
        mut f: impl FnMut(&mut Self) -> Parsed<NodeId>,
    ) -> Parsed<()> {
        self.whitespace += 1;
        let result = (|p: &mut Self| {
            while !p.eat(close) {
                if p.eof() {
                    return p.expected(close);
                }
                p.reserve_children(nodes, 1)?;
                nodes.push(f(p)?);
                if p.eat(close) {
                    break;
                }
                p.expect(sym::COMMA)?;
            }
            Ok(())
        })(self);
        self.whitespace -= 1;
        result
    }
    fn entry_end(&mut self, close: Symbol) -> Parsed<()> {
        if self.at(close) || self.eat(sym::COMMA) || self.newline() {
            Ok(())
        } else {
            self.fail_expected("LANG-4", "comma or newline", "expected comma or newline")
        }
    }
    fn end(&mut self, implicit: bool) -> Parsed<bool> {
        if self.eat(sym::SEMICOLON) {
            Ok(true)
        } else if self.eof() || self.at(sym::RBRACE) || self.newline() || implicit {
            Ok(false)
        } else {
            self.fail_expected(
                "LANG-4",
                "newline or semicolon",
                "expected newline or semicolon",
            )
        }
    }
    fn text_token(&self, i: usize) -> &str {
        let s = self.tokens[i].span;
        &self.text[s.start as usize..s.end as usize]
    }
    fn item(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        let mut c: Nodes = smallvec![];
        if self.mode == ParseMode::Foreign {
            if self.at(sym::AT) {
                return self.fail("FFI-2", "a foreign function has no attribute");
            }
            if !self.at(sym::PUB) || self.word(1) != sym::FN {
                return self.fail("FFI-2", "a foreign module contains only pub fn headers");
            }
        }
        let function_attribute = self.attributes(&mut c)?;
        let visible = self.visibility_and_cold(&mut c)?;
        if self.eat(sym::FN) {
            let name = self.name()?;
            c.extend(self.header(Header::Function)?);
            if self.at(sym::LBRACE) {
                if self.mode == ParseMode::Foreign {
                    return self.fail("FFI-2", "a foreign function has no body");
                }
                c.push(self.block()?);
            } else if self.mode == ParseMode::Source {
                let end = self.tokens[self.significant[self.pos - 1]].span.end;
                self.diagnostics.push(
                    Diagnostic::error(
                        "LANG-5",
                        Span { start: end, end },
                        "function requires a body",
                    )
                    .with_comparison("function header without a body", "function body"),
                );
                return Err(());
            }
            return self.node(s, NodeKind::Function, Some(name), &c);
        }
        if function_attribute {
            return self.fail("LANG-5", "this attribute requires a function");
        }
        if self.at(sym::CLONE) && matches!(self.word(1), sym::LBRACKET | sym::LPAREN) {
            if visible {
                return self.fail("LANG-5", "a clone hook cannot have a visibility modifier");
            }
            let name = self.name()?;
            c.extend(self.header(Header::Function)?);
            c.push(self.block()?);
            return self.node(s, NodeKind::CloneHook, Some(name), &c);
        }
        if self.eat(sym::BOUND) {
            let name = self.name()?;
            self.expect(sym::EQ)?;
            c.push(self.bound_list(false, false)?);
            return self.node(s, NodeKind::BoundAlias, Some(name), &c);
        }
        if self.eat(sym::CONST) {
            let name = if self.at(sym::UNDERSCORE) {
                if visible {
                    return self.fail(
                        "LANG-20",
                        "an assertion (`const _`) cannot have a visibility modifier",
                    );
                }
                self.bump()
            } else {
                self.name()?
            };
            self.expect(sym::COLON)?;
            c.push(self.ty()?);
            if self.eat(sym::EQ) {
                c.push(self.required(|p| p.expr(0))?);
            }
            return self.node(s, NodeKind::Constant, Some(name), &c);
        }
        let kind = if self.eat(sym::RESOURCE) {
            NodeKind::ResourceType
        } else if self.eat(sym::SCOPED) {
            NodeKind::ScopedType
        } else {
            NodeKind::TypeDecl
        };
        self.expect(sym::TYPE)?;
        let name = self.name()?;
        if self.at(sym::LBRACKET) {
            c.push(self.generics()?);
        }
        if self.eat(sym::COLON) {
            c.push(self.bounds(false)?);
            while self.at(sym::WAS) && self.continuing() {
                let start = self.pos;
                self.bump();
                let old = self.name()?;
                while self.eat(sym::DOT) {
                    self.name()?;
                }
                c.push(self.node(start, NodeKind::Was, Some(old), &[])?);
            }
            if self.eat(sym::VIA) {
                let start = self.pos - 1;
                let ty = self.ty()?;
                self.expect(sym::LPAREN)?;
                self.expect(sym::TO)?;
                self.expect(sym::COLON)?;
                let start_to = self.pos;
                let to_name = self.name()?;
                let to = self.node(start_to, NodeKind::Path, Some(to_name), &[])?;
                self.expect(sym::COMMA)?;
                self.expect(sym::FROM)?;
                self.expect(sym::COLON)?;
                let start_from = self.pos;
                let from_name = self.name()?;
                let from = self.node(start_from, NodeKind::Path, Some(from_name), &[])?;
                self.expect(sym::RPAREN)?;
                c.push(self.node(start, NodeKind::CodecVia, None, &[ty, to, from])?);
            }
        }
        if self.eat(sym::GRANT) {
            let st = self.pos - 1;
            self.expect(sym::BYTES)?;
            if self.token(0).kind != TokenKind::Integer {
                return self.fail_expected(
                    "LANG-5",
                    "integer literal grant size",
                    "expected grant size",
                );
            }
            let t = self.bump();
            c.push(self.node(st, NodeKind::Literal, Some(t), &[])?);
        }
        if self.eat(sym::LBRACE) {
            let st = self.pos - 1;
            let mut fields: Nodes = smallvec![];
            while !self.eat(sym::RBRACE) {
                if self.eof() {
                    return self.expected(sym::RBRACE);
                }
                let fs = self.pos;
                let wire = self.wire_name()?;
                let removed = self.at(sym::REMOVED) && self.word(1) != sym::COLON;
                if removed {
                    self.bump();
                }
                let n = self.member_name()?;
                self.expect(sym::COLON)?;
                let t = self.ty()?;
                let mut children: Nodes = smallvec![];
                children.extend(wire);
                children.push(t);
                self.was(&mut children, true)?;
                if self.eat(sym::EQ) {
                    children.push(self.field_default()?);
                }
                fields.push(self.node(
                    fs,
                    if removed {
                        NodeKind::RemovedField
                    } else {
                        NodeKind::Field
                    },
                    Some(n),
                    &children,
                )?);
                self.entry_end(sym::RBRACE)?;
            }
            c.push(self.node(st, NodeKind::Fields, None, &fields)?);
        } else if self.eat(sym::EQ) {
            let untagged = self.json_untagged()?;
            c.extend(untagged);
            let st = self.pos;
            if self.at(sym::PIPE) {
                return self.fail(
                    "LANG-4",
                    "a variant list needs its first variant before `|`",
                );
            }
            if untagged.is_some()
                || self.at(sym::AT)
                || (self.at(sym::REMOVED) && self.token(1).kind == TokenKind::Ident)
                || (self.token(0).kind == TokenKind::Ident
                    && (self.word(1) == sym::PIPE
                        || (self.word(1) == sym::LPAREN && !self.token(1).line_before)
                        || (self.word(1) == sym::WAS
                            && !self.token(1).line_before
                            && self.token(2).kind == TokenKind::Ident
                            && !self.token(2).line_before)))
            {
                let mut vs: Nodes = smallvec![self.variant()?];
                while self.eat(sym::PIPE) {
                    vs.push(self.variant()?);
                }
                c.push(self.node(st, NodeKind::Variants, None, &vs)?);
            } else {
                c.push(self.ty()?);
            }
        }
        if self.at(sym::DROP) {
            c.push(self.finalizer()?);
        }

        self.node(s, kind, Some(name), &c)
    }
    fn generics(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        self.expect(sym::LBRACKET)?;
        let c = self.list(sym::RBRACKET, |p| {
            let st = p.pos;
            let region = p.eat(sym::IN);
            let n = p.name()?;
            let mut c: Nodes = smallvec![];
            if p.eat(sym::COLON) {
                c.push(p.bounds(false)?);
            }
            p.node(
                st,
                if region {
                    NodeKind::RegionGeneric
                } else {
                    NodeKind::Generic
                },
                Some(n),
                &c,
            )
        })?;
        if c.is_empty() {
            return self.fail("LANG-5", "generic list is nonempty");
        }
        self.node(s, NodeKind::Generics, None, &c)
    }
    fn ty(&mut self) -> Parsed<NodeId> {
        self.nested(|p| p.ty_inner())
    }
    fn ty_inner(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        if matches!(self.word(0), sym::TAKE | sym::MUT | sym::BYTES) {
            return self.fail(
                "LANG-5",
                "a parameter has at most one mode; a type has none",
            );
        }
        let mut n = if self.at(sym::FN)
            || self.at(sym::SCOPED)
            || (self.at(sym::OWN) && matches!(self.word(1), sym::FN | sym::LBRACKET))
        {
            let scoped = self.eat(sym::SCOPED);
            let own = self.eat(sym::OWN);
            let mut c: Nodes = smallvec![];
            if (own || scoped) && self.eat(sym::LBRACKET) {
                c.push(self.bounds(true)?);
                self.expect(sym::RBRACKET)?;
            }
            self.expect(sym::FN)?;
            c.extend(self.header(Header::Callable)?);
            self.node(
                s,
                if scoped {
                    NodeKind::ScopedCallableType
                } else if own {
                    NodeKind::OwnCallableType
                } else {
                    NodeKind::CallableType
                },
                None,
                &c,
            )?
        } else if self.eat(sym::LPAREN) {
            let c = self.list(sym::RPAREN, |p| p.ty())?;
            let k = if c.is_empty() {
                NodeKind::UnitType
            } else if c.len() == 1 && self.word_token_before() != sym::COMMA {
                NodeKind::GroupType
            } else {
                NodeKind::TupleType
            };
            self.node(s, k, None, &c)?
        } else {
            let inline = self.at(sym::INLINE) && self.word(1) == sym::LBRACKET;
            let path = self.path(NodeKind::TypePath)?;
            if self.eat(sym::LBRACKET) {
                let mut c: Nodes = smallvec![path];
                let mut index = 0;
                let args = self.list(sym::RBRACKET, |p| {
                    index += 1;
                    if p.eat(sym::IN) {
                        let st = p.pos - 1;
                        let path = p.path(NodeKind::Path)?;
                        p.node(st, NodeKind::Anchor, None, &[path])
                    } else if p.token(0).kind == TokenKind::Integer
                        || inline && index == 2 && p.at(sym::UNDERSCORE)
                    {
                        let st = p.pos;
                        let token = p.bump();
                        p.node(st, NodeKind::Literal, Some(token), &[])
                    } else {
                        p.ty()
                    }
                })?;
                if args.is_empty() {
                    return self.fail("LANG-5", "type arguments are nonempty");
                }
                self.reserve_children(&mut c, args.len())?;
                c.extend(args);
                self.node(s, NodeKind::TypeArguments, None, &c)?
            } else {
                path
            }
        };
        if self.eat(sym::IN) {
            let b = self.path(NodeKind::Path)?;
            n = self.node(s, NodeKind::Anchor, None, &[n, b])?;
        }
        Ok(n)
    }
    fn word_token_before(&self) -> Symbol {
        if self.pos >= 2 {
            self.tokens[self.significant[self.pos - 2]].symbol
        } else {
            sym::NONE
        }
    }
    #[inline(always)]
    fn path(&mut self, kind: NodeKind) -> Parsed<NodeId> {
        self.path_inner(kind, false)
    }
    #[inline(always)]
    fn path_inner(&mut self, kind: NodeKind, expression: bool) -> Parsed<NodeId> {
        let s = self.pos;
        let n = self.name()?;
        while self.at(sym::DOT)
            && (expression || self.continuing())
            && self.token(1).kind == TokenKind::Ident
        {
            self.resolution_size.path_extra += 1;
            self.bump();
            self.name()?;
        }
        self.node(s, kind, Some(n), &[])
    }
    fn block(&mut self) -> Parsed<NodeId> {
        self.nested(|p| p.block_inner())
    }
    fn block_inner(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        self.expect(sym::LBRACE)?;
        let old = self.whitespace;
        self.whitespace = 0;
        let mut c: Nodes = smallvec![];
        let result = (|| {
            while !self.eat(sym::RBRACE) {
                if self.eof() || self.item_start() {
                    return self.expected(sym::RBRACE);
                }
                if self.eat(sym::SEMICOLON) {
                    continue;
                }
                let st = self.pos;
                self.reserve_children(&mut c, 1)?;
                match self.statement() {
                    Ok(n) => c.push(n),
                    Err(()) if BORROWED => return Err(()),
                    Err(()) => {
                        self.recover(st, false);
                        c.push(self.node(st, NodeKind::Error, None, &[])?);
                    }
                }
                if self.resource.is_some() {
                    return Err(());
                }
            }
            self.node(s, NodeKind::Block, None, &c)
        })();
        self.whitespace = old;
        result
    }
    fn statement(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        if self.eat(sym::LET) {
            let mutable = self.eat(sym::MUT);
            let mut c: Nodes = smallvec![self.pattern()?];
            let typed = self.eat(sym::COLON);
            if typed {
                let mut ty = self.ty()?;
                // `let` allows multiple anchors (`in n, m`); nesting keeps ordinary type lowering unchanged.
                while self.tree.node(ty).kind == NodeKind::Anchor && self.eat(sym::COMMA) {
                    let root = self.path(NodeKind::Path)?;
                    ty = self.node(s, NodeKind::Anchor, None, &[ty, root])?;
                }
                c.push(ty);
            }
            let initialized = self.eat(sym::EQ);
            if initialized {
                c.push(self.required(|p| p.expr(0))?);
                if self.eat(sym::ELSE) {
                    self.subject(*c.last().unwrap())?;
                    c.push(self.block()?);
                }
            }
            if !initialized
                && (!typed
                    || !matches!(
                        self.tree.node(c[0]).kind,
                        NodeKind::BindPattern | NodeKind::TakePattern
                    ))
            {
                if BORROWED {
                    return self.data_refusal(self.tokens[self.significant[s]].span);
                }
                self.diagnostics.push(Diagnostic::error(
                    "LANG-5",
                    self.tokens[self.significant[s]].span,
                    "an uninitialized slot needs a name pattern and a type",
                ));
                return Err(());
            }
            self.end(false)?;
            return self.node(
                s,
                if mutable {
                    NodeKind::LetMut
                } else {
                    NodeKind::Let
                },
                None,
                &c,
            );
        }
        if line_continuation(self.word(0)) || ASSIGN.contains(&self.word(0)) {
            return self.fail("LANG-4", "a continuation token cannot start a statement");
        }
        let e = self.expr(0)?;
        if ASSIGN.contains(&self.word(0)) {
            if self.newline() && self.bare_exit(e) {
                return self.fail("LANG-4", "a bare exit is complete at its newline");
            }
            let op = self.bump();
            let v = self.required(|p| p.expr(0))?;
            self.end(false)?;
            return self.node(s, NodeKind::Assign, Some(op), &[e, v]);
        }
        let discard = self.end(false)?;
        self.node(
            s,
            if discard {
                NodeKind::Discard
            } else {
                NodeKind::ExpressionStatement
            },
            None,
            &[e],
        )
    }
    fn expr(&mut self, minimum: u8) -> Parsed<NodeId> {
        self.nested(|p| p.expr_inner(minimum))
    }
    fn expr_inner(&mut self, minimum: u8) -> Parsed<NodeId> {
        let s = self.pos;
        let mut left = self.primary()?;
        let mut nonassoc = None;
        let mut mapped = false;
        loop {
            let word = self.word(0);
            if word == sym::IN && (self.whitespace > 0 || !self.newline()) {
                return self.fail("MEM-2", "region literals are written in dest.put or emit");
            }
            let Some(next) = continuation(word) else {
                if self.whitespace > 0 && self.newline() && self.bare_exit(left) {
                    return self.fail("LANG-4", "a bare exit is complete at its newline");
                }
                break;
            };
            if self.newline() {
                if self.whitespace == 0
                    && (word == sym::MINUS
                        || matches!(next, Continuation::Call | Continuation::Index))
                {
                    break;
                }
                if self.bare_exit(left) {
                    return self.fail("LANG-4", "a bare exit is complete at its newline");
                }
            }
            if mapped && minimum <= 12 && !matches!(next, Continuation::Binary(..)) {
                return self.fail(
                    "LANG-5",
                    "`?=>` ends its postfix chain; write `(e ?=> m)` to continue it",
                );
            }
            match next {
                Continuation::Call if minimum <= 12 => {
                    left = self.call_suffix(s, left, word)?;
                }
                Continuation::Index if minimum <= 12 => {
                    self.bump();
                    let i = self.required(|p| p.expr(0))?;
                    self.expect(sym::RBRACKET)?;
                    left = self.node(s, NodeKind::Index, None, &[left, i])?;
                }
                Continuation::Projection if minimum <= 12 => {
                    self.bump();
                    if self.tree.node(left).kind == NodeKind::Literal && self.eof() {
                        let start = self.base + self.tree.node(left).origin.span.start;
                        let end = self.tokens[self.significant[self.pos - 1]].span.end;
                        if BORROWED {
                            return self.data_refusal(Span { start, end });
                        }
                        self.diagnostics.push(Diagnostic::error(
                            "LANG-3",
                            Span { start, end },
                            "fractional point requires a following digit",
                        ));
                        return Err(());
                    }
                    let n = if self.token(0).kind == TokenKind::Integer {
                        let raw = self.text_token(self.index());
                        if !raw.bytes().all(|b| b.is_ascii_digit()) {
                            return self
                                .fail("LANG-5", "tuple projection is an unsuffixed decimal index");
                        }
                        self.bump()
                    } else {
                        self.member_name()?
                    };
                    left = self.node(s, NodeKind::Projection, Some(n), &[left])?;
                }
                Continuation::Try if minimum <= 12 => {
                    self.bump();
                    left = self.node(s, NodeKind::Try, None, &[left])?;
                }
                Continuation::TryMap if minimum <= 12 => {
                    let op = self.bump();
                    let mapper = self.required(|p| p.mapper())?;
                    left = self.node(s, NodeKind::Try, Some(op), &[left, mapper])?;
                    mapped = true;
                }
                Continuation::Binary(prec, na) if prec >= minimum => {
                    if na && nonassoc == Some(prec) {
                        return self.fail("LANG-5", "nonassociative operators do not chain");
                    }
                    let op = self.bump();
                    let right = self.required(|p| p.expr(prec + 1))?;
                    left = self.node(s, NodeKind::Binary, Some(op), &[left, right])?;
                    if na {
                        nonassoc = Some(prec);
                    }
                }
                _ => break,
            }
        }
        Ok(left)
    }
    fn mapper(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        if self.eat(sym::PIPE) {
            let pattern = self.nested(Self::pattern_atom)?;
            self.expect(sym::PIPE)?;
            let value = self.required(|p| p.expr(11))?;
            return self.node(s, NodeKind::Arm, None, &[pattern, value]);
        }
        self.expr(11)
    }
    #[inline(always)]
    fn primary(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        if matches!(
            self.token(0).kind,
            TokenKind::Integer
                | TokenKind::Float
                | TokenKind::Character
                | TokenKind::Byte
                | TokenKind::String
                | TokenKind::Bytes
                | TokenKind::KwTrue
                | TokenKind::KwFalse
        ) {
            let t = self.bump();
            return self.node(s, NodeKind::Literal, Some(t), &[]);
        }
        if self.token(0).kind == TokenKind::Ident
            && !(self.at(sym::BOUND) && matches!(self.word(1), sym::BYTES | sym::STEPS))
        {
            return self.path_inner(NodeKind::Path, true);
        }

        self.compound_primary()
    }
    fn compound_primary(&mut self) -> Parsed<NodeId> {
        self.nested(|p| p.compound_primary_inner())
    }
    fn compound_primary_inner(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        if matches!(
            self.current.kind,
            TokenKind::FormatStart
                | TokenKind::FormatEnd
                | TokenKind::FormatMiddle
                | TokenKind::RawLine
        ) {
            return self.string_expression(s);
        }
        if self.at(sym::BYTES) && self.word(1) == sym::LBRACKET {
            return self.bytes_of();
        }
        if PREFIX.contains(&self.word(0)) {
            return self.prefix(s);
        }
        if self.token(0).kind == TokenKind::Label {
            let t = self.bump();
            self.expect(sym::COLON)?;
            let e = self.primary()?;
            if !matches!(
                self.tree.node(e).kind,
                NodeKind::Block
                    | NodeKind::Loop
                    | NodeKind::While
                    | NodeKind::For
                    | NodeKind::ForTake
            ) {
                return self.fail("LANG-5", "label needs block or loop");
            }
            return self.node(s, NodeKind::Labelled, Some(t), &[e]);
        }
        if self.eat(sym::RETURN) || self.eat(sym::BREAK) || self.eat(sym::CONTINUE) {
            let k = match self.tokens[self.significant[s]].symbol {
                sym::RETURN => NodeKind::Return,
                sym::BREAK => NodeKind::Break,
                _ => NodeKind::Continue,
            };
            let mut label = None;
            let mut c: Nodes = smallvec![];
            if !self.newline() && self.token(0).kind == TokenKind::Label {
                if k == NodeKind::Return {
                    return self.fail("LANG-5", "return has no label");
                }
                label = Some(self.bump());
            }
            if k != NodeKind::Continue
                && !self.newline()
                && !self.eof()
                && !matches!(
                    self.word(0),
                    sym::RBRACE
                        | sym::SEMICOLON
                        | sym::COMMA
                        | sym::COLON
                        | sym::RPAREN
                        | sym::RBRACKET
                        | sym::FATARROW
                )
            {
                c.push(self.expr(0)?);
            }
            return self.node(s, k, label, &c);
        }
        if self.at(sym::LBRACE) {
            return self.block();
        }
        if self.eat(sym::LBRACKET) {
            self.whitespace += 1;
            let result = (|| {
                let mut children: Nodes = smallvec![];
                if self.eat(sym::RBRACKET) {
                    return self.node(s, NodeKind::Array, None, &children);
                }
                children.push(self.expr(0)?);
                if self.eat(sym::SEMICOLON) {
                    if self.token(0).kind != TokenKind::Integer {
                        return self.fail_expected(
                            "LANG-5",
                            "integer literal repeat count",
                            "array repeat count is an integer literal",
                        );
                    }
                    let st = self.pos;
                    let token = self.bump();
                    children.push(self.node(st, NodeKind::Literal, Some(token), &[])?);
                    self.expect(sym::RBRACKET)?;
                    return self.node(s, NodeKind::RepeatArray, None, &children);
                }
                while !self.eat(sym::RBRACKET) {
                    self.expect(sym::COMMA)?;
                    if self.eat(sym::RBRACKET) {
                        break;
                    }
                    self.reserve_children(&mut children, 1)?;
                    children.push(self.expr(0)?);
                }
                self.node(s, NodeKind::Array, None, &children)
            })();
            self.whitespace -= 1;
            return result;
        }
        if self.eat(sym::LPAREN) {
            self.whitespace += 1;
            let result = self.parenthesized(s);
            self.whitespace -= 1;
            return result;
        }
        if self.eat(sym::IF) {
            let condition = self.condition(true)?;
            let yes = self.block()?;
            let mut c: Nodes = smallvec![condition, yes];
            if self.eat(sym::ELSE) {
                c.push(if self.at(sym::IF) {
                    self.primary()?
                } else {
                    self.block()?
                });
            }
            return self.node(s, NodeKind::If, None, &c);
        }
        if self.eat(sym::MATCH) {
            let subject = self.expr(0)?;
            self.subject(subject)?;
            self.expect(sym::LBRACE)?;
            let mut c: Nodes = smallvec![subject];
            while !self.eat(sym::RBRACE) {
                if self.eof() {
                    return self.expected(sym::RBRACE);
                }
                let st = self.pos;
                let mut a: Nodes = smallvec![self.pattern()?];
                if self.eat(sym::IF) {
                    a.push(self.expr(0)?);
                }
                self.expect(sym::FATARROW)?;
                a.push(self.required(|p| p.expr(0))?);
                self.reserve_children(&mut c, 1)?;
                c.push(self.node(st, NodeKind::Arm, None, &a)?);
                self.entry_end(sym::RBRACE)?;
            }
            return self.node(s, NodeKind::Match, None, &c);
        }
        if self.eat(sym::LOOP) {
            return self.loop_tail(s, NodeKind::Loop, Vec::new());
        }
        if self.eat(sym::WHILE) {
            let c = vec![self.condition(false)?];
            return self.loop_tail(s, NodeKind::While, c);
        }
        if self.eat(sym::FOR) {
            let take = self.eat(sym::TAKE);
            let pat = self.pattern()?;
            self.expect(sym::IN)?;
            let value = self.expr(0)?;
            let body = self.block()?;
            return self.node(
                s,
                if take {
                    NodeKind::ForTake
                } else {
                    NodeKind::For
                },
                None,
                &[pat, value, body],
            );
        }
        if self.eat(sym::REGION) {
            let n = self.name()?;
            let b = self.block()?;
            return self.node(s, NodeKind::Region, Some(n), &[b]);
        }
        if self.at(sym::BOUND) && matches!(self.word(1), sym::BYTES | sym::STEPS) {
            return self.bound_expression(s);
        }
        if self.at(sym::FN) && self.word(1) != sym::LPAREN {
            return self.fail("LANG-5", "expected expression before next function");
        }
        if self.at(sym::FN) || self.at(sym::SCOPED) {
            let scoped = self.eat(sym::SCOPED);
            self.expect(sym::FN)?;
            let mut c = self.header(Header::Closure)?;
            c.push(self.block()?);
            return self.node(
                s,
                if scoped {
                    NodeKind::ScopedClosure
                } else {
                    NodeKind::Closure
                },
                None,
                &c,
            );
        }
        self.path(NodeKind::Path)
    }
    fn parenthesized(&mut self, start: usize) -> Parsed<NodeId> {
        if self.eat(sym::RPAREN) {
            return self.node(start, NodeKind::Unit, None, &[]);
        }
        let value = self.expr(0)?;
        if self.at(sym::COLON) {
            let colon = self.bump();
            let ty = self.ty()?;
            self.expect(sym::RPAREN)?;
            return self.node(start, NodeKind::Ascription, Some(colon), &[value, ty]);
        }
        if self.eat(sym::RPAREN) {
            return self.node(start, NodeKind::Group, None, &[value]);
        }
        self.expect(sym::COMMA)?;
        let mut values = smallvec![value];
        self.list_into(sym::RPAREN, &mut values, |p| p.expr(0))?;
        self.node(start, NodeKind::Tuple, None, &values)
    }
}
