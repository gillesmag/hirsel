//! The effect-relevant links of a checked body, with its type binders still rigid.
//! They are computed once, when the body is checked, and kept in its record.
use super::codec_glue::{CodecOp, Format};
use super::key_glue::KeyOp;
use super::templates::{CallOperation, CodecRecipe, GenericTemplate};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::{Callee, FuncId, InstanceKey, Module, RtOp, TypeId};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum Hook {
    Finalizer,
    Clone,
    Codec,
    KeyCodec,
}

impl Hook {
    const ALL: [Self; 4] = [Self::Finalizer, Self::Clone, Self::Codec, Self::KeyCodec];

    fn codec(format: Format) -> Self {
        match format {
            Format::Value => Self::Codec,
            Format::Key | Format::Desc => Self::KeyCodec,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct BoundUse {
    pub parameter: u32,
    pub hook: Hook,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Call {
    pub definition: DefPath,
    pub arguments: Vec<TypeId>,
}

/// Calls by their position in [`Dependencies::calls`] and bound uses, each
/// sorted and distinct.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Links {
    pub calls: Vec<u32>,
    pub bound: Vec<BoundUse>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Dependencies {
    /// Each runtime operation the body reaches, once.
    pub runtime: Vec<RtOp>,
    /// Every call the body or an argument's hook makes, sorted and distinct.
    pub calls: Vec<Call>,
    pub body: Links,
    /// What a hook of an argument type adds; a pair absent here adds nothing.
    pub arguments: BTreeMap<(TypeId, Hook), Links>,
}

impl Dependencies {
    pub fn argument(&self, ty: TypeId, hook: Hook) -> Option<&Links> {
        self.arguments.get(&(ty, hook))
    }
}

/// The links while they are collected, before calls are numbered in sorted order.
#[derive(Default)]
struct Collected {
    calls: Vec<u32>,
    bound: Vec<BoundUse>,
}

impl Collected {
    fn remap(mut self, remap: &[u32]) -> Links {
        for id in &mut self.calls {
            *id = remap[*id as usize];
        }
        self.calls.sort_unstable();
        self.calls.dedup();
        self.bound.sort_unstable();
        self.bound.dedup();
        Links {
            calls: self.calls,
            bound: self.bound,
        }
    }
}

struct CallInterner<'a> {
    map: FxHashMap<(&'a DefPath, &'a [TypeId]), u32>,
    entries: Vec<(&'a DefPath, &'a [TypeId])>,
}

impl<'a> CallInterner<'a> {
    fn new() -> Self {
        Self {
            map: FxHashMap::default(),
            entries: Vec::new(),
        }
    }

    #[inline]
    fn intern(&mut self, definition: &'a DefPath, arguments: &'a [TypeId]) -> u32 {
        let key = (definition, arguments);
        if let Some(&id) = self.map.get(&key) {
            return id;
        }
        let id = self.entries.len() as u32;
        self.entries.push(key);
        self.map.insert(key, id);
        id
    }
}

static ORDERED_SORT_INTEGER_PATH: LazyLock<DefPath> =
    LazyLock::new(|| DefPath::core(super::templates::dispatch::ORDERED_SORT_INTEGER));

#[derive(Default)]
struct AuthScratch {
    hook: HookScratch,
    types_seen: Vec<u32>,
    types_epoch: u32,
    types_queue: Vec<TypeId>,
    order: Vec<u32>,
    remap: Vec<u32>,
}

impl AuthScratch {
    #[inline]
    fn begin(&mut self, types_len: usize) -> u32 {
        if self.hook.visited.len() < types_len {
            self.hook.visited.resize(types_len, 0);
        }
        if self.types_seen.len() < types_len {
            self.types_seen.resize(types_len, 0);
        }
        self.types_queue.clear();
        if self.types_epoch == u32::MAX {
            self.types_seen.fill(0);
            self.types_epoch = 1;
        } else {
            self.types_epoch += 1;
        }
        self.types_epoch
    }
}

#[derive(Default)]
struct HookScratch {
    visited: Vec<u32>,
    epoch: u32,
    pending: Vec<TypeId>,
}

impl HookScratch {
    #[inline]
    fn begin(&mut self) -> u32 {
        self.pending.clear();
        if self.epoch == u32::MAX {
            self.visited.fill(0);
            self.epoch = 1;
        } else {
            self.epoch += 1;
        }
        self.epoch
    }
}

pub fn dependencies(
    module: &Module,
    root: FuncId,
    template: Option<&GenericTemplate>,
) -> Dependencies {
    if template.is_some_and(|template| !template.admits_arguments) {
        return Dependencies::default();
    }
    let source = Source { module, template };
    let mut templates = BTreeMap::new();
    let numeric = std::cell::RefCell::new(BTreeSet::new());
    if let Some(tmpl) = template {
        let mut pending = vec![(root, tmpl)];
        while let Some((function, tmpl)) = pending.pop() {
            templates.insert(function, tmpl);
            pending.extend(tmpl.nested.iter().map(|(&function, tmpl)| (function, tmpl)));
        }
    }
    let has_param = template.is_some_and(|t| t.parameters.iter().any(Option::is_some));
    let mut has_finalizers = false;
    let mut has_clones = false;
    let mut has_codecs = template.is_some_and(|t| !t.codecs.is_empty());
    let mut has_key_codecs = template.is_some_and(|t| !t.key_codecs.is_empty());
    for s in &module.types {
        has_finalizers |= s.finalizer.is_some();
        has_clones |= s.clone.is_some();
        has_codecs |= s.codec.is_some();
        has_key_codecs |= s.key_codec.is_some();
    }
    let track_types = has_param || has_finalizers;
    let check_finalizer = has_param || has_finalizers;
    let check_clone = has_param || has_clones;
    let check_codec = has_param || has_codecs;
    let check_key_codec = has_param || has_key_codecs;
    let any_hook = check_finalizer || check_clone || check_codec || check_key_codec;
    let runtime = std::cell::RefCell::new(Vec::new());
    let mut deps = hirsel_core_ir::normal::FastReach::with_authority_visit(
        module,
        root,
        track_types,
        |func, body, _| {
            if !templates.is_empty()
                && let Some(tmpl) = templates.get(&func)
                && !tmpl.numeric_sites.is_empty()
            {
                let mut numeric = numeric.borrow_mut();
                for site in &tmpl.numeric_sites {
                    if let Callee::Direct(function) = body.calls[site.call.index()].callee {
                        numeric.insert(function);
                    }
                }
            }
        },
        |op| {
            let mut runtime = runtime.borrow_mut();
            if !runtime.contains(&op) {
                runtime.push(op);
            }
        },
        |reach| {
            thread_local! {
                static AUTH_SCRATCH: std::cell::RefCell<AuthScratch> =
                    std::cell::RefCell::new(AuthScratch::default());
            }
            AUTH_SCRATCH.with_borrow_mut(|scratch| {
                let numeric = numeric.borrow();
                let mut interner = CallInterner::new();
                let types_epoch = scratch.begin(module.types.len());
                let mut body = Collected::default();
                for func in reach.external_functions().chain(reach.finalizers()) {
                    if numeric.is_empty() || !numeric.contains(&func) {
                        let targets = module
                            .placement_targets
                            .get(&func)
                            .map_or(std::slice::from_ref(&func), Vec::as_slice);
                        for &target in targets {
                            source.function(
                                target,
                                &mut body,
                                &mut interner,
                                &mut scratch.types_seen,
                                types_epoch,
                                &mut scratch.types_queue,
                                &mut scratch.hook,
                            );
                        }
                    }
                }
                // The normal planner reaches finalizers through the layouts it retains.
                // At a rigid type row that link is supplied by the argument instead.
                if template.is_some() {
                    body.bound.extend(reach.layouts().filter_map(|ty| {
                        source.parameter(ty).map(|parameter| BoundUse {
                            parameter,
                            hook: Hook::Finalizer,
                        })
                    }));
                }
                if interner.entries.is_empty()
                    && body.bound.is_empty()
                    && scratch.types_queue.is_empty()
                {
                    return Dependencies::default();
                }
                let mut arguments = BTreeMap::new();
                if any_hook {
                    let mut next_type = 0;
                    while next_type < scratch.types_queue.len() {
                        let ty = scratch.types_queue[next_type];
                        next_type += 1;
                        for (enabled, hook) in [
                            (check_finalizer, Hook::Finalizer),
                            (check_clone, Hook::Clone),
                            (check_codec, Hook::Codec),
                            (check_key_codec, Hook::KeyCodec),
                        ] {
                            if !enabled {
                                continue;
                            }
                            let mut links = Collected::default();
                            source.hook(
                                ty,
                                hook,
                                &mut links,
                                &mut interner,
                                &mut scratch.types_seen,
                                types_epoch,
                                &mut scratch.types_queue,
                                &mut scratch.hook,
                            );
                            if !links.calls.is_empty() || !links.bound.is_empty() {
                                arguments.insert((ty, hook), links);
                            }
                        }
                    }
                }
                let n = interner.entries.len();
                scratch.order.clear();
                scratch.order.extend(0..n as u32);
                scratch.order.sort_unstable_by(|&a, &b| {
                    interner.entries[a as usize].cmp(&interner.entries[b as usize])
                });
                scratch.remap.resize(n, 0);
                let mut calls = Vec::with_capacity(n);
                for (sorted_idx, &orig_idx) in scratch.order.iter().enumerate() {
                    scratch.remap[orig_idx as usize] = sorted_idx as u32;
                    let (definition, arguments) = interner.entries[orig_idx as usize];
                    calls.push(Call {
                        definition: definition.clone(),
                        arguments: arguments.to_vec(),
                    });
                }
                let remap = &scratch.remap[..n];
                Dependencies {
                    runtime: Vec::new(),
                    body: body.remap(remap),
                    arguments: arguments
                        .into_iter()
                        .map(|(row, links)| (row, links.remap(remap)))
                        .collect(),
                    calls,
                }
            })
        },
    );
    deps.runtime = runtime.into_inner();
    deps
}

struct Source<'a> {
    module: &'a Module,
    template: Option<&'a GenericTemplate>,
}

impl<'a> Source<'a> {
    fn parameter(&self, ty: TypeId) -> Option<u32> {
        self.template?
            .parameters
            .iter()
            .position(|row| *row == Some(ty))
            .map(|parameter| parameter as u32)
    }

    #[allow(clippy::too_many_arguments)]
    fn function(
        &self,
        func: FuncId,
        links: &mut Collected,
        interner: &mut CallInterner<'a>,
        types_seen: &mut [u32],
        types_epoch: u32,
        types_queue: &mut Vec<TypeId>,
        scratch: &mut HookScratch,
    ) {
        let key = &self.module.instances[self.module.functions[func.index()].instance.index()];
        let operation = self.template.and_then(|t| t.calls.get(&func)?.operation);
        match operation {
            Some(CallOperation::CodecOf(ty)) => self.hook(
                ty,
                Hook::Codec,
                links,
                interner,
                types_seen,
                types_epoch,
                types_queue,
                scratch,
            ),
            Some(CallOperation::KeyCodecOf(ty)) => self.hook(
                ty,
                Hook::KeyCodec,
                links,
                interner,
                types_seen,
                types_epoch,
                types_queue,
                scratch,
            ),
            Some(CallOperation::OrderedSort) => {
                self.instance(
                    key,
                    links,
                    interner,
                    types_seen,
                    types_epoch,
                    types_queue,
                    scratch,
                );
                Self::call(
                    &ORDERED_SORT_INTEGER_PATH,
                    &key.arguments,
                    links,
                    interner,
                    types_seen,
                    types_epoch,
                    types_queue,
                );
            }
            Some(CallOperation::Key(..)) | None => self.instance(
                key,
                links,
                interner,
                types_seen,
                types_epoch,
                types_queue,
                scratch,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn instance(
        &self,
        key: &'a InstanceKey,
        links: &mut Collected,
        interner: &mut CallInterner<'a>,
        types_seen: &mut [u32],
        types_epoch: u32,
        types_queue: &mut Vec<TypeId>,
        scratch: &mut HookScratch,
    ) {
        if let Some((op, ty)) = KeyOp::of(key) {
            match op {
                KeyOp::Clone => self.hook(
                    ty,
                    Hook::Clone,
                    links,
                    interner,
                    types_seen,
                    types_epoch,
                    types_queue,
                    scratch,
                ),
                KeyOp::Hash
                | KeyOp::Fold
                | KeyOp::CandidateEqual
                | KeyOp::Equal
                | KeyOp::Order
                | KeyOp::Ordered(_)
                | KeyOp::Encode
                | KeyOp::NeedsDrop
                | KeyOp::Place
                | KeyOp::Strong
                | KeyOp::Class
                | KeyOp::Dims
                | KeyOp::Dim => {}
            }
        } else if let Some((_, rows)) = CodecOp::of(key) {
            for part in rows.parts {
                self.hook(
                    part.ty,
                    Hook::codec(rows.format),
                    links,
                    interner,
                    types_seen,
                    types_epoch,
                    types_queue,
                    scratch,
                );
            }
        } else {
            Self::call(
                &key.definition,
                &key.arguments,
                links,
                interner,
                types_seen,
                types_epoch,
                types_queue,
            );
        }
    }

    #[inline]
    fn call(
        definition: &'a DefPath,
        arguments: &'a [TypeId],
        links: &mut Collected,
        interner: &mut CallInterner<'a>,
        types_seen: &mut [u32],
        types_epoch: u32,
        types_queue: &mut Vec<TypeId>,
    ) {
        for &ty in arguments {
            let idx = ty.index();
            if types_seen[idx] != types_epoch {
                types_seen[idx] = types_epoch;
                types_queue.push(ty);
            }
        }
        links.calls.push(interner.intern(definition, arguments));
    }

    #[allow(clippy::too_many_arguments)]
    fn hook(
        &self,
        ty: TypeId,
        hook: Hook,
        links: &mut Collected,
        interner: &mut CallInterner<'a>,
        types_seen: &mut [u32],
        types_epoch: u32,
        types_queue: &mut Vec<TypeId>,
        scratch: &mut HookScratch,
    ) {
        let epoch = scratch.begin();
        scratch.pending.push(ty);
        while let Some(ty) = scratch.pending.pop() {
            let idx = ty.index();
            if scratch.visited[idx] == epoch {
                continue;
            }
            scratch.visited[idx] = epoch;
            if let Some(parameter) = self.parameter(ty) {
                links.bound.push(BoundUse { parameter, hook });
                continue;
            }
            let row = &self.module.types[idx];
            let function = match hook {
                Hook::Finalizer => {
                    struct Push<'a>(&'a mut Vec<TypeId>);
                    impl hirsel_core_layout::RefVisit for Push<'_> {
                        fn ty(&mut self, field: hirsel_core_layout::TypeRef) {
                            self.0.push(TypeId(field.0));
                        }
                        fn sig(&mut self, _: hirsel_core_layout::SigRef) {}
                        fn pointee(&mut self, _: hirsel_core_layout::PtRef) {}
                    }
                    row.for_each_ref(&mut Push(&mut scratch.pending));
                    row.finalizer
                }
                Hook::Clone => {
                    scratch
                        .pending
                        .extend(super::clone_glue::owned_edges(self.module, ty));
                    row.clone
                }
                Hook::Codec => {
                    if let Some(recipe) = self.template.and_then(|t| t.codecs.get(&ty)) {
                        match recipe {
                            CodecRecipe::Structural {
                                definition,
                                arguments,
                                ..
                            } => {
                                Self::call(
                                    definition,
                                    arguments,
                                    links,
                                    interner,
                                    types_seen,
                                    types_epoch,
                                    types_queue,
                                );
                            }
                            CodecRecipe::Tuple { rows, .. } => {
                                scratch.pending.extend(rows.parts.iter().map(|p| p.ty));
                            }
                        }
                        continue;
                    }
                    row.codec
                }
                Hook::KeyCodec => {
                    if let Some((_, rows)) = self.template.and_then(|t| t.key_codecs.get(&ty)) {
                        scratch.pending.extend(rows.parts.iter().map(|p| p.ty));
                        continue;
                    }
                    row.key_codec
                }
            };
            if let Some(func) = function {
                let key =
                    &self.module.instances[self.module.functions[func.0 as usize].instance.index()];
                if let Some((_, rows)) = CodecOp::of(key) {
                    scratch.pending.extend(rows.parts.iter().map(|p| p.ty));
                } else {
                    Self::call(
                        &key.definition,
                        &key.arguments,
                        links,
                        interner,
                        types_seen,
                        types_epoch,
                        types_queue,
                    );
                }
            }
        }
    }
}
