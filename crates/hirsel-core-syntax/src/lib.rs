mod derive;
#[cfg(any(feature = "formatter", test))]
mod format;
mod grammar;
mod lexer;
mod literals;
mod module_docs;
#[cfg(feature = "formatter")]
mod package_format;
mod parser;
pub mod source_layout;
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
pub use module_docs::{DocExample, ModuleDoc};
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SyntaxRepair {
    UnparenthesizedSubject,
}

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
    WireName,
    JsonUntagged,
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
    CodecVia,
    RemovedField,
    RemovedVariant,
    Was,
    StepsParameter,
    StepsArgument,
    Ascription,
    BytesOf,
    Cold,
    Noalloc,
    LoopLimit,
    LoopForever,
    BoundAlias,
    BoundAliasUse,
    RecordMoveUpdate,
}
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Node {
    pub kind: NodeKind,
    pub token: Option<TokenId>,
    pub origin: Origin,
    pub children: Range<u32>,
}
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

    pub fn was_path(&self, text: &str, node: NodeId) -> String {
        let tokens = self.node(node).origin.tokens.clone();
        (tokens.start + 1..tokens.end)
            .filter(|&t| !self.tokens[t as usize].kind.is_trivia())
            .map(|t| self.token_text(text, TokenId(t)))
            .collect()
    }
}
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
            NodeKind::Path | NodeKind::TypePath | NodeKind::BoundAliasUse => self.names += 1,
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
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ItemRange {
    pub resolution_size: ResolutionSize,
    pub has_errors: bool,
    /// Includes leading trivia and the first trailing line break; semantic anchors start at `file_offset`.
    pub owned: Range<u32>,
    pub file_offset: u32,
    pub end: u32,
    pub tokens: Range<u32>,
    pub nodes: Range<u32>,
    pub root: NodeId,
}
#[derive(Clone, Copy, Debug)]
pub struct Item<'a> {
    pub file_offset: u32,
    pub text: &'a str,
    pub tree: &'a Tree,
    pub range: &'a ItemRange,
    pub root: NodeId,
}
impl Item<'_> {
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

/// Shared by `///` attachment and formatter gaps so both classify two line feeds as a blank line.
pub(crate) fn blank_boundary(text: &str, start: u32, end: u32) -> bool {
    text.as_bytes()[start as usize..end as usize]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .nth(1)
        .is_some()
}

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
