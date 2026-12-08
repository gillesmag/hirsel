use crate::ContentHash;
use hirsel_core_syntax::{
    Derive, Diagnostic, ParseMode, ParseOutput, ResourceRefusal, Symbol, Symbols, SyntaxFile,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
};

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

struct Pending {
    output: ParseOutput,
    base: usize,
    names: Box<[Box<str>]>,
}

impl Pending {
    fn parse(bytes: &[u8], mode: ParseMode, derive: Option<&Derive>) -> Self {
        let mut local = Symbols::default();
        let base = local.len();
        let output = hirsel_core_resolve::parse_module(bytes, mode, &mut local, derive);
        let names = (base..local.len())
            .map(|i| Box::<str>::from(local.text(Symbol(i as u32))))
            .collect();
        Self {
            output,
            base,
            names,
        }
    }

    fn bind(mut self, symbols: &mut Symbols, retain: bool) -> (Bound, Option<LocalParse>) {
        let clean =
            retain && self.output.diagnostics.is_empty() && self.output.resource_refusal.is_none();
        let bindings: Box<[_]> = self.names.iter().map(|name| symbols.intern(name)).collect();
        let mut relocations = Vec::new();
        let file = &mut self.output.syntax;
        for (i, token) in file.tree.tokens.iter_mut().enumerate() {
            if let Some(slot) = (token.symbol.0 as usize).checked_sub(self.base) {
                token.symbol = bindings[slot];
                if clean {
                    relocations.push((i as u32, slot as u32));
                }
            }
        }
        if retain {
            // Do not charge builder growth slack to every retained revision.
            file.items.shrink_to_fit();
            file.generated_origins.shrink_to_fit();
            file.tree.tokens.shrink_to_fit();
            file.tree.nodes.shrink_to_fit();
            file.tree.edges.shrink_to_fit();
        }
        let bound = Bound::from(self.output);
        let parsed = clean.then(|| LocalParse {
            syntax: Arc::clone(&bound.syntax),
            names: self.names,
            bindings,
            relocations: relocations.into_boxed_slice(),
        });
        (bound, parsed)
    }
}

impl LocalParse {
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

    #[cfg(test)]
    fn parse(
        &mut self,
        symbols: &mut Symbols,
        hash: ContentHash,
        bytes: &[u8],
        mode: ParseMode,
        derive: Option<&Derive>,
    ) -> io::Result<(Bound, bool)> {
        Ok(self.bind(key(hash, mode, derive)?, symbols, || {
            Pending::parse(bytes, mode, derive)
        }))
    }

    fn bind(
        &mut self,
        key: ContentHash,
        symbols: &mut Symbols,
        pending: impl FnOnce() -> Pending,
    ) -> (Bound, bool) {
        self.clock += 1;
        if let Some(revision) = self.parsed.get_mut(&key) {
            revision.used = self.clock;
            return (revision.parsed.attach(symbols), false);
        }
        let (bound, parsed) = pending().bind(symbols, true);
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
        (bound, true)
    }
}

pub(super) enum SourcesCache<'a> {
    Uncached,
    Session(&'a mut ParseCache),
    Resident,
}

impl SourcesCache<'_> {
    fn contains(&self, key: &ContentHash) -> bool {
        match self {
            Self::Uncached => false,
            Self::Session(cache) => cache.parsed.contains_key(key),
            Self::Resident => crate::working_sets::parsed_file(key).is_some(),
        }
    }
}

struct Source<'a> {
    bytes: &'a [u8],
    mode: ParseMode,
    derive: Option<Derive>,
    key: Option<ContentHash>,
}

impl Source<'_> {
    fn parse(&self) -> Pending {
        Pending::parse(self.bytes, self.mode, self.derive.as_ref())
    }

    fn bind(
        self,
        symbols: &mut Symbols,
        cache: &mut SourcesCache<'_>,
        pending: Option<Pending>,
    ) -> (Bound, bool) {
        match cache {
            SourcesCache::Uncached => {
                let bound = match pending {
                    Some(pending) => pending.bind(symbols, false).0,
                    None => hirsel_core_resolve::parse_module(
                        self.bytes,
                        self.mode,
                        symbols,
                        self.derive.as_ref(),
                    )
                    .into(),
                };
                (bound, true)
            }
            SourcesCache::Session(cache) => cache.bind(self.key.unwrap(), symbols, || {
                pending.unwrap_or_else(|| self.parse())
            }),
            SourcesCache::Resident => {
                let key = self.key.unwrap();
                if let Some(hit) = crate::working_sets::parsed_file(&key) {
                    return (hit.lock().unwrap().attach(symbols), false);
                }
                let (bound, parsed) = pending.unwrap_or_else(|| self.parse()).bind(symbols, true);
                if let Some(parsed) = parsed {
                    crate::working_sets::remember_parsed(key, parsed);
                }
                (bound, true)
            }
        }
    }
}

/// Parse misses with file-local symbols, then attach every file in source
/// order. The ordered attachment owns cache aging, eviction and symbol IDs.
pub(super) fn parse_sources(
    sources: &[crate::checked::CapturedSource],
    symbols: &mut Symbols,
    mut cache: SourcesCache<'_>,
    has_std: bool,
    threads: usize,
) -> io::Result<(Vec<(Bound, bool)>, Vec<ContentHash>)> {
    fn source(
        (path, mode, bytes, hash, ..): &crate::checked::CapturedSource,
        has_std: bool,
        keyed: bool,
    ) -> io::Result<Source<'_>> {
        let derive = hirsel_core_resolve::codec_derive(&path.package, &path.modules, has_std);
        let key = keyed
            .then(|| key(*hash, *mode, derive.as_ref()))
            .transpose()?;
        Ok(Source {
            bytes,
            mode: *mode,
            derive,
            key,
        })
    }
    let keyed = !matches!(cache, SourcesCache::Uncached);
    let mut keys = Vec::new();
    let mut outputs = Vec::with_capacity(sources.len());
    if threads <= 1 || sources.len() <= 1 {
        for input in sources {
            let input = source(input, has_std, keyed)?;
            keys.extend(input.key);
            outputs.push(input.bind(symbols, &mut cache, None));
        }
        return Ok((outputs, keys));
    }
    let inputs = sources
        .iter()
        .map(|input| source(input, has_std, keyed))
        .collect::<io::Result<Vec<_>>>()?;
    let mut seen = BTreeSet::new();
    let tasks = inputs
        .iter()
        .enumerate()
        .filter(|(_, input)| {
            input
                .key
                .is_none_or(|key| seen.insert(key) && !cache.contains(&key))
        })
        .collect();
    let parent = hirsel_core_ids::ice::Parent::capture();
    let pending = hirsel_guard::in_order_on(
        hirsel_guard::Pool {
            threads,
            stack: hirsel_guard::JOB_STACK,
        },
        tasks,
        |(file, input)| {
            let _ice = parent.enter();
            Ok::<_, io::Error>((file, input.parse()))
        },
    )?;
    let mut pending = pending.into_iter().peekable();
    for (file, input) in inputs.into_iter().enumerate() {
        let local = pending
            .next_if(|(at, _)| *at == file)
            .map(|(_, local)| local);
        keys.extend(input.key);
        outputs.push(input.bind(symbols, &mut cache, local));
    }
    Ok((outputs, keys))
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
