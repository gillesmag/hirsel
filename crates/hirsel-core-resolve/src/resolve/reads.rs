use super::*;

#[inline]
pub(super) fn lookup_key(
    scope: LookupScope,
    symbol: Symbol,
    ns: Namespace,
    construct: bool,
) -> u128 {
    let (tag, id) = match scope {
        LookupScope::Local(id) => (0u128, id),
        LookupScope::Bind(id) => (1, id),
        LookupScope::Label(id) => (2, id),
        LookupScope::Module(id) => (3, id.0),
        LookupScope::Prelude(id) => (4, id.0),
        LookupScope::Modules(id) => (5, id.0),
        LookupScope::Children(id) => (6, id.0),
        LookupScope::Variants(id) => (7, id.0),
        LookupScope::QualifiedVariants(id) => (8, id.0),
    };
    ((id as u128) << 43)
        | (tag << 39)
        | ((construct as u128) << 38)
        | (((ns == Namespace::Value) as u128) << 37)
        | symbol.0 as u128
}

#[derive(Clone, Copy, Default)]
struct ReadBucket {
    low: u64,
    high: u32,
    generation: u32,
}

#[derive(Default)]
pub(super) struct ReadSet {
    buckets: Vec<ReadBucket>,
    pub(super) generation: u32,
}

impl ReadSet {
    pub(super) fn reset(&mut self, bound: usize) {
        let capacity = bound.saturating_mul(2).max(16).next_power_of_two();
        if capacity > self.buckets.len() {
            self.buckets.resize(capacity, ReadBucket::default());
        }
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.buckets.fill(ReadBucket::default());
            self.generation = 1;
        }
    }
    #[inline]
    pub(super) fn insert(&mut self, key: u128) -> bool {
        let mixed = (key as u64) ^ ((key >> 64) as u64).wrapping_mul(0x517cc1b727220a95);
        let hash = mixed.rotate_left(26).wrapping_mul(0x517cc1b727220a95);
        let mask = self.buckets.len() - 1;
        let mut slot = (hash ^ (hash >> 32)) as usize & mask;
        loop {
            let b = &mut self.buckets[slot];
            if b.generation != self.generation {
                *b = ReadBucket {
                    low: key as u64,
                    high: (key >> 64) as u32,
                    generation: self.generation,
                };
                return true;
            }
            if b.low == key as u64 && b.high == (key >> 64) as u32 {
                return false;
            }
            slot = (slot + 1) & mask;
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct ReadWord {
    pub(super) bits: u64,
    pub(super) generation: u32,
}

/// Request-owned work tables reused across items. Results own only their output rows.
#[derive(Default)]
pub struct ResolutionScratch {
    pub(super) bindings: Vec<Binding>,
    pub(super) slots: Vec<u32>,
    pub(super) labels: Vec<(Symbol, u32, NodeKind)>,
    pub(super) loops: Vec<NodeKind>,
    pub(super) seen: ReadSet,
    pub(super) recorded: Vec<[u32; 10]>,
    pub(super) module_heads: Vec<Option<ModuleId>>,
    pub(super) local_words: Vec<ReadWord>,
    pub(super) local_stride: usize,
    pub(super) local_limit: usize,
    pub(super) paths1: Vec<Path1Entry>,
    pub(super) paths2: Vec<Path2Entry>,
    cached_index: (usize, usize, usize),
    write_sym: Option<Symbol>,
    pub(super) format_helpers: Option<Vec<(ModuleId, Symbol, LookupResult)>>,
}

impl ResolutionScratch {
    fn sync_index_cache(&mut self, index: &NameIndex) {
        let key = (
            index as *const NameIndex as usize,
            index.definitions.len(),
            index.symbols.len(),
        );
        if self.cached_index == key {
            return;
        }
        self.cached_index = key;
        self.write_sym = index.symbols.find("write");
        self.format_helpers = None;
    }

    pub fn resolve(
        &mut self,
        index: &NameIndex,
        module: ModuleId,
        source: SourceId,
        ordinal: u32,
        item: Item<'_>,
    ) -> Resolution {
        self.resolve_inner::<true>(index, module, source, ordinal, item)
    }

    /// Resolve one item recording only cross-item dependency reads (module,
    /// prelude, module-head, child, and variant scopes). Local/bind/label
    /// reads are omitted because incremental invalidation and body keys ignore
    /// them.
    pub fn resolve_external(
        &mut self,
        index: &NameIndex,
        module: ModuleId,
        source: SourceId,
        ordinal: u32,
        item: Item<'_>,
    ) -> Resolution {
        self.resolve_inner::<false>(index, module, source, ordinal, item)
    }

    fn resolve_inner<const RECORD_LOCAL: bool>(
        &mut self,
        index: &NameIndex,
        module: ModuleId,
        source: SourceId,
        ordinal: u32,
        item: Item<'_>,
    ) -> Resolution {
        self.sync_index_cache(index);
        let write_sym = self.write_sym;
        let size = item.range.resolution_size;
        let queries = size.names as usize
            + size.binders as usize
            + size.labels as usize
            + size.path_extra as usize
            + size.exits as usize;
        let read_capacity = if RECORD_LOCAL {
            queries * 6 + usize::from(size.format) * FormatFunction::ALL.len()
        } else {
            queries * 2 + usize::from(size.format) * FormatFunction::ALL.len()
        };
        let versions = size.scopes as usize + size.binders as usize + 1;
        let scope_keys = if RECORD_LOCAL {
            5 * versions + 6 * index.modules.len() + index.packages.len() + 5
        } else {
            6 * index.modules.len() + index.packages.len() + 5
        };
        let dedup_capacity = read_capacity.min(index.symbols.len().saturating_mul(scope_keys));
        self.slots.resize(index.symbols.len() * 2, u32::MAX);
        self.bindings.reserve(size.binders as usize);
        self.labels.reserve(size.labels as usize);
        self.loops.reserve(size.loops as usize);
        self.seen.reset(dedup_capacity);
        if RECORD_LOCAL {
            self.local_stride = index.symbols.len().div_ceil(64);
            let local_limit = self.local_stride.saturating_mul(versions).saturating_mul(2);
            self.local_limit = if local_limit <= LOCAL_READ_WORD_LIMIT {
                local_limit
            } else {
                0
            };
            if self.local_words.len() < self.local_limit {
                self.local_words
                    .resize(self.local_limit, ReadWord::default());
            }
            if self.seen.generation == 1 {
                self.local_words.fill(ReadWord::default());
            }
        }
        self.recorded.resize(index.symbols.len(), [0; 10]);
        self.module_heads.resize(index.symbols.len(), None);
        if self.paths1.is_empty() {
            self.paths1.resize(128, Path1Entry::default());
            self.paths2.resize(128, Path2Entry::default());
        }
        if self.seen.generation == 1 {
            self.recorded.fill([0; 10]);
            self.paths1.fill(Path1Entry::default());
            self.paths2.fill(Path2Entry::default());
        }
        let package = index.module_package(module);
        let initial_reads = if RECORD_LOCAL {
            (queries * 2).min(read_capacity).min(256)
                + usize::from(size.format) * FormatFunction::ALL.len()
        } else {
            queries.min(read_capacity).min(64)
                + usize::from(size.format) * FormatFunction::ALL.len()
        };
        let mut r = Resolver::<RECORD_LOCAL> {
            index,
            module,
            package,
            item,
            source,
            ordinal,
            scratch: self,
            label_base: 0,
            loop_base: 0,
            numeric_parameter: false,
            numeric_declaration: matches!(
                item.tree.node(item.root).kind,
                NodeKind::Function
                    | NodeKind::CloneHook
                    | NodeKind::TypeDecl
                    | NodeKind::ResourceType
                    | NodeKind::ScopedType
            ),
            lost: false,
            refused_bindings: Vec::new(),
            scope_id: 0,
            next_scope: 1,
            depth: 0,
            write_sym,
            out: Resolution {
                names: Vec::with_capacity(size.names as usize),
                binders: Vec::with_capacity(size.binders as usize),
                reads: Vec::with_capacity(initial_reads),
                ..Resolution::default()
            },
        };
        if Some(package) != index.core
            && item.tree.node(item.root).kind == NodeKind::Function
            && !item
                .tree
                .children(item.root)
                .iter()
                .any(|&c| item.tree.node(c).kind == NodeKind::Block)
            && !index.module_is_foreign(module)
        {
            let end = item.tree.node(item.root).origin.span.end;
            r.out.diagnostics.push(
                Refusal::new(
                    "LANG-5",
                    Site {
                        module,
                        source: Some(source),
                        item: ordinal,
                        span: Span { start: end, end },
                    },
                    "a function outside core requires a body",
                )
                .with_comparison(
                    "function without a body",
                    "function body outside package core",
                ),
            );
        }
        if size.format {
            r.read_format_helpers();
        }
        r.visit(item.root);
        while let Some(b) = r.scratch.bindings.pop() {
            r.scratch.slots[Resolver::<RECORD_LOCAL>::slot(b.symbol, b.namespace)] = b.previous;
        }
        r.scratch.labels.clear();
        r.scratch.loops.clear();
        r.out
    }
}

impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    pub(super) fn use_simple_path<
        const TYPE_CONTEXT: bool,
        const CONSTRUCT: bool,
        const CALLEE: bool,
    >(
        &mut self,
        n: NodeId,
        token: TokenId,
        flags: u8,
        generation: u32,
    ) {
        let name = self.name(token);
        if TYPE_CONTEXT && builtin(name) {
            self.out.names.push(ResolvedUse {
                node: n,
                target: Target::Builtin(name),
                projections: Span::default(),
            });
            return;
        }
        if !RECORD_LOCAL {
            let ns = if TYPE_CONTEXT {
                Namespace::Type
            } else {
                Namespace::Value
            };
            if let Some(target) = self.local_target(n, name, ns) {
                self.out.names.push(ResolvedUse {
                    node: n,
                    target,
                    projections: Span::default(),
                });
                return;
            }
        }
        let slot = name.0 as usize & 127;
        let cached = self.scratch.paths1[slot];
        if cached.generation == generation
            && (!RECORD_LOCAL || cached.scope == self.scope_id)
            && cached.name == name
            && cached.flags == flags
        {
            self.out.names.push(ResolvedUse {
                node: n,
                target: cached.target,
                projections: Span::default(),
            });
            return;
        }
        let before = self.out.diagnostics.len();
        let target = self.bare_target::<TYPE_CONTEXT, CONSTRUCT>(n, name);
        if CALLEE
            && target == Target::Missing
            && let Some(refusal) = self.out.diagnostics.get_mut(before)
            && refusal.rule == "LANG-7"
            && refusal.unresolved.is_none()
            && self
                .index
                .symbols
                .text(name)
                .starts_with(|c: char| c.is_ascii_lowercase())
        {
            refusal.detail = Some(Box::new(crate::RefusalDetail::MissingFunction));
        }
        let target = self.foreign_use(n, token, target, CALLEE);
        if !self.lost && self.out.diagnostics.len() == before && target != Target::Missing {
            self.scratch.paths1[slot] = Path1Entry {
                generation,
                scope: self.scope_id,
                name,
                flags,
                target,
            };
        }
        self.out.names.push(ResolvedUse {
            node: n,
            target,
            projections: Span::default(),
        });
    }
}
