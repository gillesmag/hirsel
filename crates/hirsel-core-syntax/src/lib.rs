//! Lossless indexed syntax for the new core language, independent of semantic checking.
//! Arenas and relative origins are extracted from hirsel-syntax; grammar nodes are new.

mod derive;
#[cfg(any(feature = "formatter", test))]
mod format;
mod grammar;
mod lexer;
mod literals;
#[cfg(feature = "formatter")]
mod package_format;
mod parser;
mod symbols;
mod token;
pub use derive::{
    Derive, DeriveContext, GeneratedOrigin, codec_context, declaration_of, derive, derived_from,
};
#[cfg(feature = "formatter")]
pub use format::{
    FormatAnchor, Formatted, format, format_anchored, format_generated, format_group_anchored,
    format_verified, verify_format,
};
#[cfg(all(test, not(feature = "formatter")))]
use format::{format, format_anchored, format_generated, format_verified};
pub use lexer::{LexOutput, lex};
pub use literals::{
    FormatSpec, byte_value, character_value, cooked_into, quoted_bytes, quoted_into,
};
#[cfg(feature = "formatter")]
pub use package_format::{
    FormatAction, FormatRefusal, FormatReport, format_paths, format_sources, source_inputs,
};
pub use parser::{
    DataParseError, DataSyntax, PARSER_NESTING_LIMIT, ParseMode, ParseOutput, ResourceRefusal,
    parse, parse_bytes, parse_data, parse_data_file,
};
use std::ops::Range;
pub use symbols::{Symbol, Symbols, keyword_symbol, sym};
pub use token::*;

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod telemetry_records;
#[cfg(test)]
mod tests;

macro_rules! ids { ($($name:ident),*) => {$(
    #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
    pub struct $name(pub u32);
)*}; }
ids!(NodeId, TokenId);

/// Byte offsets relative to an item's owned text, or to the file for file diagnostics.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Origin {
    pub span: Span,
    pub tokens: Range<u32>,
}

/// Structured repair facts attached directly by syntax emitters.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SyntaxRepair {
    UnparenthesizedSubject,
}

/// PROG-7: exactly one rule and primary site. The caller supplies the module identity.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Diagnostic {
    pub rule: String,
    pub primary: Span,
    pub causal: Vec<Span>,
    pub declared: Option<String>,
    pub required: Option<String>,
    pub message: String,
    #[serde(default)]
    pub repair: Option<SyntaxRepair>,
}
impl Diagnostic {
    /// The written fact and the fact required by this particular rule check.
    pub fn with_comparison(
        mut self,
        declared: impl Into<String>,
        required: impl Into<String>,
    ) -> Self {
        self.declared = Some(declared.into());
        self.required = Some(required.into());
        self
    }
    pub fn with_repair(mut self, repair: SyntaxRepair) -> Self {
        self.repair = Some(repair);
        self
    }
    pub fn error(rule: &str, primary: Span, message: impl Into<String>) -> Self {
        Self {
            rule: rule.into(),
            primary,
            causal: vec![],
            declared: None,
            required: None,
            message: message.into(),
            repair: None,
        }
    }
}

impl Span {
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// Node roles describe only written syntax. Modes, representations and summaries are not inferred.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum NodeKind {
    Function,
    TypeDecl,
    ResourceType,
    ScopedType,
    Constant,
    Public,
    PackageVisibility,
    Opaque,
    Attribute,
    Generics,
    Generic,
    RegionGeneric,
    Bounds,
    BoundName,
    Parameters,
    Parameter,
    TakeParameter,
    MutParameter,
    BytesParameter,
    ResultType,
    Waits,
    Outlives,
    TypePath,
    TypeArguments,
    UnitType,
    GroupType,
    TupleType,
    CallableType,
    ScopedCallableType,
    OwnCallableType,
    Anchor,
    Fields,
    Field,
    Variants,
    Variant,
    Payload,
    Drop,
    /// `clone[..](x: T) { .. }`: a core item, the own copy of core type `T` (MEM-17),
    /// declared in the core module that holds `T`'s storage kernels.
    CloneHook,
    Block,
    Let,
    LetMut,
    Assign,
    ExpressionStatement,
    Discard,
    Path,
    Literal,
    Interpolation,
    FormatText,
    FormatField,
    Unit,
    Group,
    Tuple,
    Array,
    RepeatArray,
    Call,
    ExplicitCallee,
    LabelledArgument,
    BytesArgument,
    Index,
    Projection,
    Try,
    Unary,
    Binary,
    BindPattern,
    TakePattern,
    TakeMutPattern,
    MutPattern,
    Wildcard,
    TuplePattern,
    UnitPattern,
    ConstructorPattern,
    PatternField,
    RestPattern,
    LiteralPattern,
    RangePattern,
    OrPattern,
    If,
    Match,
    Arm,
    ConditionLet,
    Loop,
    While,
    For,
    ForTake,
    Region,
    Bound,
    Return,
    Break,
    Continue,
    Labelled,
    Closure,
    ScopedClosure,
    Error,
    /// SEM-10 codec representation and its two owner functions.
    CodecVia,
    RemovedField,
    RemovedVariant,
    /// SEM-10 `was`: an earlier name of a field, variant or definition path.
    Was,
    StepsParameter,
    StepsArgument,
    Ascription,
    BytesOf,
    /// `cold` before `fn` in a function item (LANG-8).
    Cold,
    /// `noalloc` after a function, callable type, closure or finalizer header (LANG-8).
    Noalloc,
    /// `limit n` between a `loop` or `while` header and its body (LANG-16).
    LoopLimit,
    /// `forever` between a `loop` or `while` header and its body (LANG-16).
    LoopForever,
}
/// `token` is the defining name, operator, literal or projection token, according to kind.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Node {
    pub kind: NodeKind,
    pub token: Option<TokenId>,
    pub origin: Origin,
    pub children: Range<u32>,
}
// Every parsed file stores dense arrays of tokens, nodes and item ranges.
const _: () = {
    assert!(std::mem::size_of::<Token>() <= 16);
    assert!(std::mem::size_of::<Node>() <= 36);
    assert!(std::mem::size_of::<ItemRange>() <= 72);
    assert!(std::mem::align_of::<Token>() <= 4);
    assert!(std::mem::align_of::<Node>() <= 4);
    assert!(std::mem::align_of::<ItemRange>() <= 4);
};
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tree {
    pub tokens: Vec<Token>,
    pub nodes: Vec<Node>,
    pub edges: Vec<NodeId>,
}
impl Tree {
    #[inline(always)]
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }
    #[inline(always)]
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        let r = &self.node(id).children;
        &self.edges[r.start as usize..r.end as usize]
    }
    /// Split a call head without mixing type nodes with runtime arguments.
    pub fn callee_parts(&self, head: NodeId) -> (NodeId, &[NodeId]) {
        if self.node(head).kind == NodeKind::ExplicitCallee {
            let (path, types) = self.children(head).split_first().unwrap();
            (*path, types)
        } else {
            (head, &[])
        }
    }
    #[inline(always)]
    pub fn token_text<'a>(&self, text: &'a str, token: TokenId) -> &'a str {
        let s = self.tokens[token.0 as usize].span;
        &text[s.start as usize..s.end as usize]
    }

    /// The path a type-level SEM-10 `was` node names, as written after the word.
    pub fn was_path(&self, text: &str, node: NodeId) -> String {
        let tokens = self.node(node).origin.tokens.clone();
        (tokens.start + 1..tokens.end)
            .filter(|&t| !self.tokens[t as usize].kind.is_trivia())
            .map(|t| self.token_text(text, TokenId(t)))
            .collect()
    }
}
/// Upper bounds for resolver tables, accumulated while nodes are appended.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResolutionSize {
    pub format: bool,
    pub names: u32,
    pub path_extra: u32,
    pub exits: u32,
    pub binders: u32,
    pub scopes: u32,
    pub loops: u32,
    pub labels: u32,
}
impl ResolutionSize {
    pub(crate) fn add(&mut self, kind: NodeKind) {
        match kind {
            NodeKind::Interpolation => self.format = true,
            NodeKind::Path | NodeKind::TypePath => self.names += 1,
            NodeKind::Break | NodeKind::Continue => self.exits += 1,
            NodeKind::BindPattern => {
                self.names += 1;
                self.binders += 1;
            }
            NodeKind::TakePattern
            | NodeKind::TakeMutPattern
            | NodeKind::MutPattern
            | NodeKind::Generic
            | NodeKind::RegionGeneric
            | NodeKind::Parameter
            | NodeKind::TakeParameter
            | NodeKind::MutParameter
            | NodeKind::BytesParameter
            | NodeKind::StepsParameter => self.binders += 1,
            NodeKind::Region | NodeKind::Drop => {
                self.binders += 1;
                self.scopes += 1;
            }
            NodeKind::Labelled => {
                self.binders += 1;
                self.labels += 1;
            }
            NodeKind::Loop | NodeKind::While | NodeKind::For | NodeKind::ForTake => {
                self.loops += 1;
                self.scopes += 1;
            }
            NodeKind::Function
            | NodeKind::CloneHook
            | NodeKind::Closure
            | NodeKind::ScopedClosure
            | NodeKind::CallableType
            | NodeKind::ScopedCallableType
            | NodeKind::OwnCallableType
            | NodeKind::Block
            | NodeKind::TypeDecl
            | NodeKind::ResourceType
            | NodeKind::ScopedType
            | NodeKind::Arm
            | NodeKind::If => self.scopes += 1,
            _ => {}
        }
    }
}
/// One declaration's range in a file arena. Origins retain item-relative byte sites.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ItemRange {
    pub resolution_size: ResolutionSize,
    /// Syntax-refused items retain text but skip semantic passes.
    pub has_errors: bool,
    /// The bytes owned by this item, including leading trivia and the first
    /// line break after its last token. The formatter and lexical diagnostics
    /// use this range; semantic anchors start at `file_offset` below.
    pub owned: Range<u32>,
    /// Absolute byte offset of the first significant token.
    pub file_offset: u32,
    pub end: u32,
    pub tokens: Range<u32>,
    pub nodes: Range<u32>,
    pub root: NodeId,
}
/// A borrowed item view. Token/node IDs address the file, never temporary objects.
#[derive(Clone, Copy, Debug)]
pub struct Item<'a> {
    pub file_offset: u32,
    pub text: &'a str,
    pub tree: &'a Tree,
    pub range: &'a ItemRange,
    pub root: NodeId,
}
impl Item<'_> {
    /// The contiguous `///` run before an absolute byte offset in this item.
    pub fn doc_before(&self, mut start: u32) -> Option<String> {
        let tokens =
            &self.tree.tokens[self.range.tokens.start as usize..self.range.tokens.end as usize];
        let end = tokens.partition_point(|token| token.span.end <= start);
        let mut lines = Vec::new();
        for token in tokens[..end].iter().rev() {
            if !doc_attaches_to(token, self.text, start) {
                break;
            }
            let body = &self.text[token.span.start as usize + 3..token.span.end as usize];
            lines.push(body.strip_prefix(' ').unwrap_or(body));
            start = token.span.start;
        }
        (!lines.is_empty()).then(|| {
            lines.reverse();
            lines.join("\n")
        })
    }

    pub fn source_text(&self) -> &str {
        &self.text[self.file_offset as usize..self.range.end as usize]
    }
    pub fn token_span(&self, t: TokenId) -> Span {
        let s = self.tree.tokens[t.0 as usize].span;
        Span {
            start: s.start - self.file_offset,
            end: s.end - self.file_offset,
        }
    }
    pub fn symbol(&self, t: TokenId) -> Symbol {
        self.tree.tokens[t.0 as usize].symbol
    }
}

/// The one blank-boundary rule: a gap holds a blank line as soon as it carries a
/// second line feed. A `///` run and the formatter's gap lowering both classify
/// a two-line-feed boundary as a break, so they cannot disagree.
pub(crate) fn blank_boundary(text: &str, start: u32, end: u32) -> bool {
    text.as_bytes()[start as usize..end as usize]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .nth(1)
        .is_some()
}

/// A `///` token documents the declaration or field whose first significant
/// token starts at `next_start` only when no blank line separates them.
fn doc_attaches_to(token: &Token, text: &str, next_start: u32) -> bool {
    token.kind == TokenKind::DocLine && !blank_boundary(text, token.span.end, next_start)
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SyntaxFile {
    pub source: String,
    pub tree: Tree,
    pub items: Vec<ItemRange>,
    pub trailing_start: u32,
    pub generated_origins: Vec<GeneratedOrigin>,
}
impl SyntaxFile {
    /// Recover every source byte, including whitespace gaps between token spans.
    pub fn text(&self) -> String {
        let mut out = String::with_capacity(self.source.len());
        let mut start = 0;
        for t in &self.tree.tokens {
            out.push_str(&self.source[start..t.span.end as usize]);
            start = t.span.end as usize;
        }
        out.push_str(&self.source[start..]);
        out
    }
    pub fn trailing(&self) -> &str {
        &self.source[self.trailing_start as usize..]
    }
    pub fn item(&self, i: usize) -> Item<'_> {
        let range = &self.items[i];
        Item {
            file_offset: range.file_offset,
            text: &self.source,
            tree: &self.tree,
            range,
            root: range.root,
        }
    }
    pub fn items(&self) -> impl ExactSizeIterator<Item = Item<'_>> {
        self.items.iter().map(|range| Item {
            file_offset: range.file_offset,
            text: &self.source,
            tree: &self.tree,
            range,
            root: range.root,
        })
    }
}
