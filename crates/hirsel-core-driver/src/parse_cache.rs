use crate::ContentHash;
use hirsel_core_syntax::{Derive, ParseMode, ParseOutput, Symbols};
use std::{collections::HashMap, io};

/// Retained clean parses and the symbol additions they made to their prefix.
pub(crate) struct ParseCache {
    parsed: HashMap<ContentHash, Parsed>,
    bytes: usize,
    budget: usize,
}

struct Parsed {
    output: ParseOutput,
    added: Vec<String>,
    after: ContentHash,
}

impl ParseCache {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            parsed: HashMap::new(),
            bytes: 0,
            budget,
        }
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn parse(
        &mut self,
        prefix: &mut ContentHash,
        symbols: &mut Symbols,
        hash: ContentHash,
        bytes: &[u8],
        mode: ParseMode,
        derive: Option<&Derive>,
    ) -> io::Result<(ParseOutput, bool)> {
        let style = derive.map(|d| (&d.codec, &d.path));
        let key = crate::native::key("hirsel.parse-cache.v1", &(*prefix, hash, mode, style))?;
        if let Some(parsed) = self.parsed.get(&key) {
            for name in &parsed.added {
                symbols.intern(name);
            }
            *prefix = parsed.after;
            return Ok((parsed.output.clone(), false));
        }
        let start = symbols.len();
        let output = hirsel_core_resolve::parse_module(bytes, mode, symbols, derive);
        let added = crate::resident::symbol_suffix(symbols, start);
        if !added.is_empty() {
            *prefix = crate::native::key("hirsel.parse-cache-symbols.v1", &(*prefix, &added))?;
        }
        let syntax = &output.syntax;
        let size = std::mem::size_of::<Parsed>()
            + syntax.source.len()
            + syntax.items.len() * std::mem::size_of::<hirsel_core_syntax::ItemRange>()
            + syntax.tree.tokens.len() * std::mem::size_of::<hirsel_core_syntax::Token>()
            + syntax.tree.nodes.len() * std::mem::size_of::<hirsel_core_syntax::Node>()
            + syntax.tree.edges.len() * std::mem::size_of::<hirsel_core_syntax::NodeId>()
            + syntax.tree.canonical.len()
            + syntax.tree.canonical_offsets.len() * std::mem::size_of::<u32>()
            + added.len() * std::mem::size_of::<String>()
            + added.iter().map(String::capacity).sum::<usize>();
        // Refusals may own unbounded diagnostic text. Keep only clean parses
        // within the retention budget. A miss always does the same work.
        if output.diagnostics.is_empty() && output.resource_refusal.is_none() && size <= self.budget
        {
            if self.bytes + size > self.budget {
                self.parsed.clear();
                self.bytes = 0;
            }
            self.parsed.insert(
                key,
                Parsed {
                    output: output.clone(),
                    added,
                    after: *prefix,
                },
            );
            self.bytes += size;
        }
        Ok((output, true))
    }
}
