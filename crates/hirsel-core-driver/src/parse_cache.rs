use crate::ContentHash;
use hirsel_core_syntax::{
    Derive, Diagnostic, ParseMode, ParseOutput, ResourceRefusal, Symbol, Symbols, SyntaxFile,
};
use std::{collections::BTreeMap, io, sync::Arc};

pub struct ParseCache {
    parsed: BTreeMap<ContentHash, Revision>,
    clock: u64,
    bytes: usize,
    budget: usize,
}

struct Revision {
    parsed: LocalParse,
    used: u64,
    bytes: usize,
}

pub(crate) struct Bound {
    pub syntax: Arc<SyntaxFile>,
    pub diagnostics: Vec<Diagnostic>,
    pub resource_refusal: Option<ResourceRefusal>,
}

impl From<ParseOutput> for Bound {
    fn from(output: ParseOutput) -> Self {
        Self {
            syntax: Arc::new(output.syntax),
            diagnostics: output.diagnostics,
            resource_refusal: output.resource_refusal,
        }
    }
}

/// Nodes refer to tokens by file-local index. Only the token symbols need
/// relocation. Keep the last binding so unchanged snapshots can share the tree.
pub(crate) struct LocalParse {
    syntax: Arc<SyntaxFile>,
    names: Box<[Box<str>]>,
    bindings: Box<[Symbol]>,
    // Token index and index into names, including tokens in generated items.
    relocations: Box<[(u32, u32)]>,
}

pub(crate) fn key(
    hash: ContentHash,
    mode: ParseMode,
    derive: Option<&Derive>,
) -> io::Result<ContentHash> {
    let style = derive.map(|d| (&d.codec, &d.package, &d.path));
    crate::native::key("hirsel.parse-cache.v2", &(hash, mode, style))
}

impl LocalParse {
    pub(crate) fn read(
        bytes: &[u8],
        mode: ParseMode,
        derive: Option<&Derive>,
        symbols: &mut Symbols,
    ) -> (Bound, Option<Self>) {
        let mut local = Symbols::default();
        let base = local.len();
        let mut output = hirsel_core_resolve::parse_module(bytes, mode, &mut local, derive);
        let names: Box<[_]> = (base..local.len())
            .map(|i| Box::<str>::from(local.text(Symbol(i as u32))))
            .collect();
        let bindings: Box<[_]> = names.iter().map(|name| symbols.intern(name)).collect();
        let mut relocations = Vec::new();
        for (i, token) in output.syntax.tree.tokens.iter_mut().enumerate() {
            if let Some(slot) = (token.symbol.0 as usize).checked_sub(base) {
                token.symbol = bindings[slot];
                relocations.push((i as u32, slot as u32));
            }
        }
        // Do not charge builder growth slack to every retained revision.
        let file = &mut output.syntax;
        file.items.shrink_to_fit();
        file.generated_origins.shrink_to_fit();
        file.tree.tokens.shrink_to_fit();
        file.tree.nodes.shrink_to_fit();
        file.tree.edges.shrink_to_fit();
        file.tree.canonical.shrink_to_fit();
        file.tree.canonical_offsets.shrink_to_fit();
        let bound = Bound::from(output);
        let clean =
            (bound.diagnostics.is_empty() && bound.resource_refusal.is_none()).then(|| Self {
                syntax: Arc::clone(&bound.syntax),
                names,
                bindings,
                relocations: relocations.into_boxed_slice(),
            });
        (bound, clean)
    }

    pub(crate) fn attach(&mut self, symbols: &mut Symbols) -> Bound {
        let mut changed = false;
        for (name, prior) in self.names.iter().zip(&mut self.bindings) {
            let id = symbols.intern(name);
            changed |= *prior != id;
            *prior = id;
        }
        if changed {
            let syntax = Arc::make_mut(&mut self.syntax);
            for &(token, slot) in &self.relocations {
                syntax.tree.tokens[token as usize].symbol = self.bindings[slot as usize];
            }
        }
        Bound {
            syntax: Arc::clone(&self.syntax),
            diagnostics: vec![],
            resource_refusal: None,
        }
    }

    fn bytes(&self) -> usize {
        fn allocation<T>(vec: &Vec<T>) -> usize {
            vec.capacity() * size_of::<T>()
        }
        let syntax = &self.syntax;
        // Include the shared allocation, the spelling table and space for
        // the ordered index (even a sparsely occupied B-tree node).
        size_of::<SyntaxFile>()
            + 2 * size_of::<usize>()
            + 3 * size_of::<(ContentHash, Revision)>()
            + syntax.source.capacity()
            + allocation(&syntax.items)
            + allocation(&syntax.generated_origins)
            + allocation(&syntax.tree.tokens)
            + allocation(&syntax.tree.nodes)
            + allocation(&syntax.tree.edges)
            + allocation(&syntax.tree.canonical)
            + allocation(&syntax.tree.canonical_offsets)
            + std::mem::size_of_val(&*self.relocations)
            + std::mem::size_of_val(&*self.bindings)
            + std::mem::size_of_val(&*self.names)
            + self.names.iter().map(|s| s.len()).sum::<usize>()
    }
}

impl ParseCache {
    pub fn new(budget: usize) -> Self {
        Self {
            parsed: BTreeMap::new(),
            clock: 0,
            bytes: 0,
            budget,
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.clock
    }

    pub(crate) fn finish_revision(&mut self, start: u64) {
        self.parsed.retain(|_, rev| {
            if rev.used > start {
                return true;
            }
            self.bytes -= rev.bytes;
            false
        });
    }

    pub fn retained_bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn parse(
        &mut self,
        symbols: &mut Symbols,
        hash: ContentHash,
        bytes: &[u8],
        mode: ParseMode,
        derive: Option<&Derive>,
    ) -> io::Result<(Bound, bool)> {
        let key = key(hash, mode, derive)?;
        self.clock += 1;
        if let Some(revision) = self.parsed.get_mut(&key) {
            revision.used = self.clock;
            return Ok((revision.parsed.attach(symbols), false));
        }
        let (bound, parsed) = LocalParse::read(bytes, mode, derive, symbols);
        if let Some(parsed) = parsed {
            let bytes = parsed.bytes();
            if bytes <= self.budget {
                while self.bytes > self.budget - bytes {
                    let oldest = *self.parsed.iter().min_by_key(|(_, r)| r.used).unwrap().0;
                    self.bytes -= self.parsed.remove(&oldest).unwrap().bytes;
                }
                self.bytes += bytes;
                self.parsed.insert(
                    key,
                    Revision {
                        parsed,
                        bytes,
                        used: self.clock,
                    },
                );
            }
        }
        Ok((bound, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attached_revisions_equal_clean_parses() {
        let mut cache = ParseCache::new(128 << 20);
        let derive = Derive {
            codec: "std.codec".into(),
            package: "app@1".into(),
            path: "app@1/main".into(),
        };
        let derived = "type Record: codec { value: u64 }";
        let shadow = "fn read(value: u64) -> u64 { let temporary = value; { let value = temporary; value } }";
        let deep = format!("fn nest() {{ {}0{} }}", "(".repeat(1024), ")".repeat(1024));
        let mut attach = |files: &[(&str, ParseMode, Option<&Derive>, bool)]| {
            let mut clean = Symbols::default();
            let mut bound = Symbols::default();
            for &(text, mode, derive, miss) in files {
                let bytes = text.as_bytes();
                let expected = hirsel_core_resolve::parse_module(bytes, mode, &mut clean, derive);
                let (output, parsed) = cache
                    .parse(
                        &mut bound,
                        ContentHash::of_bytes(bytes),
                        bytes,
                        mode,
                        derive,
                    )
                    .unwrap();
                assert_eq!(parsed, miss, "{text}");
                assert_eq!(*output.syntax, expected.syntax, "{text}");
                assert_eq!(output.diagnostics, expected.diagnostics);
                assert_eq!(output.resource_refusal, expected.resource_refusal);
                assert_eq!(bound.len(), clean.len());
                for id in 0..bound.len() {
                    let id = Symbol(id as u32);
                    assert_eq!(bound.text(id), clean.text(id));
                }
            }
        };
        use ParseMode::Source;
        attach(&[
            (derived, Source, Some(&derive), true),
            (shadow, Source, None, true),
        ]);
        // Delete the first file, insert an earlier name, then restore it after
        // its former sibling. The derive emits identifiers absent in source.
        attach(&[(shadow, Source, None, false)]);
        attach(&[
            ("fn earlier() {}", Source, None, true),
            (shadow, Source, None, false),
            (derived, Source, Some(&derive), false),
        ]);
        let other = Derive {
            path: "app@1/other".into(),
            ..derive.clone()
        };
        attach(&[
            (derived, Source, Some(&other), true),
            (derived, Source, None, true),
        ]);
        attach(&[
            ("// shared", Source, None, true),
            ("// shared", ParseMode::Signatures, None, true),
        ]);
        for _ in 0..2 {
            attach(&[
                ("fn broken(", Source, None, true),
                (&deep, Source, None, true),
            ]);
        }
    }
    #[test]
    fn hundred_revisions_keep_only_the_live_parse_working_set() {
        let mut cache = ParseCache::new(128 << 20);
        let mut initial = 0;
        let mut peak = 0;
        for revision in 0..100 {
            let mut symbols = Symbols::default();
            let start = cache.revision();
            let edit = format!(
                "fn read() -> u64 {{ let local_{revision:02} = 9u64; local_{revision:02} }}"
            );
            for (source, miss) in [
                (edit.as_str(), true),
                ("fn tail() -> u64 { 7u64 }", revision == 0),
            ] {
                let (output, parsed) = cache
                    .parse(
                        &mut symbols,
                        ContentHash::of_bytes(source.as_bytes()),
                        source.as_bytes(),
                        ParseMode::Source,
                        None,
                    )
                    .unwrap();
                assert!(output.diagnostics.is_empty());
                assert_eq!(parsed, miss);
            }
            cache.finish_revision(start);
            if revision == 0 {
                initial = cache.retained_bytes();
            }
            peak = peak.max(cache.retained_bytes());
            assert_eq!(
                cache.retained_bytes(),
                initial,
                "equal-width names on revision {revision}"
            );
        }
        eprintln!("100 fresh names: {peak} peak retained parse bytes");
    }
}

#[cfg(test)]
#[path = "parse_cache/dev_parity.rs"]
mod dev_parity;
