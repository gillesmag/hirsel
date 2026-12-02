//! The effect-relevant links of a checked body, with its type binders still rigid.
//! They are computed once, when the body is checked, and kept in its record.
use super::codec_glue::{CodecOp, Format};
use super::key_glue::KeyOp;
use super::templates::{CallOperation, CodecRecipe, GenericTemplate};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::{Callee, FuncId, Inst, InstanceKey, Module, RtOp, TypeId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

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

/// The links while they are collected, before calls are numbered.
#[derive(Default)]
struct Collected {
    calls: BTreeSet<Call>,
    bound: BTreeSet<BoundUse>,
}

impl Collected {
    fn number(self, calls: &[Call]) -> Links {
        Links {
            calls: self
                .calls
                .iter()
                .map(|call| calls.binary_search(call).unwrap() as u32)
                .collect(),
            bound: self.bound.into_iter().collect(),
        }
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
    let mut pending: Vec<_> = template
        .into_iter()
        .map(|template| (root, template))
        .collect();
    while let Some((function, template)) = pending.pop() {
        templates.insert(function, template);
        pending.extend(
            template
                .nested
                .iter()
                .map(|(&function, template)| (function, template)),
        );
    }
    let mut numeric = BTreeSet::new();
    let mut runtime = Vec::new();
    let reach = hirsel_core_ir::normal::RetainedReach::visit(module, root, |func, body, blocks| {
        for site in templates
            .get(&func)
            .into_iter()
            .flat_map(|t| &t.numeric_sites)
        {
            if let Callee::Direct(function) = body.calls[site.call.index()].callee {
                numeric.insert(function);
            }
        }
        for &block in blocks {
            for inst in body.blocks[block].insts.get(&body.insts).unwrap() {
                if let Inst::Call { call } = inst
                    && let Callee::Runtime(op) = body.calls[call.index()].callee
                    && !runtime.contains(&op)
                {
                    runtime.push(op);
                }
            }
        }
    });
    let mut body = Collected::default();
    let mut types = BTreeSet::new();
    for func in reach.external_functions().chain(reach.finalizers()) {
        if !numeric.contains(&func) {
            let targets = module
                .placement_targets
                .get(&func)
                .map_or(std::slice::from_ref(&func), Vec::as_slice);
            for &target in targets {
                source.function(target, &mut body, &mut types);
            }
        }
    }
    // The normal planner reaches finalizers through the layouts it retains.
    // At a rigid type row that link is supplied by the argument instead.
    body.bound.extend(reach.layouts().filter_map(|ty| {
        source.parameter(ty).map(|parameter| BoundUse {
            parameter,
            hook: Hook::Finalizer,
        })
    }));
    let mut arguments = BTreeMap::new();
    let mut seen = BTreeSet::new();
    while let Some(ty) = types.pop_first() {
        if !seen.insert(ty) {
            continue;
        }
        for hook in Hook::ALL {
            let mut links = Collected::default();
            source.hook(ty, hook, &mut links, &mut types);
            if !links.calls.is_empty() || !links.bound.is_empty() {
                arguments.insert((ty, hook), links);
            }
        }
    }
    let calls: Vec<Call> = arguments
        .values()
        .flat_map(|links| &links.calls)
        .chain(&body.calls)
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Dependencies {
        runtime,
        body: body.number(&calls),
        arguments: arguments
            .into_iter()
            .map(|(row, links)| (row, links.number(&calls)))
            .collect(),
        calls,
    }
}

struct Source<'a> {
    module: &'a Module,
    template: Option<&'a GenericTemplate>,
}

impl Source<'_> {
    fn parameter(&self, ty: TypeId) -> Option<u32> {
        self.template?
            .parameters
            .iter()
            .position(|row| *row == Some(ty))
            .map(|parameter| parameter as u32)
    }

    fn function(&self, func: FuncId, links: &mut Collected, types: &mut BTreeSet<TypeId>) {
        let key = &self.module.instances[self.module.functions[func.index()].instance.index()];
        let operation = self.template.and_then(|t| t.calls.get(&func)?.operation);
        match operation {
            Some(CallOperation::CodecOf(ty)) => self.hook(ty, Hook::Codec, links, types),
            Some(CallOperation::KeyCodecOf(ty)) => self.hook(ty, Hook::KeyCodec, links, types),
            Some(CallOperation::OrderedSort) => {
                self.instance(key, links, types);
                Self::call(
                    &DefPath::core(super::templates::dispatch::ORDERED_SORT_INTEGER),
                    &key.arguments,
                    links,
                    types,
                );
            }
            Some(CallOperation::Key(..)) | None => self.instance(key, links, types),
        }
    }

    fn instance(&self, key: &InstanceKey, links: &mut Collected, types: &mut BTreeSet<TypeId>) {
        if let Some((op, ty)) = KeyOp::of(key) {
            match op {
                KeyOp::Clone => self.hook(ty, Hook::Clone, links, types),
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
                self.hook(part.ty, Hook::codec(rows.format), links, types);
            }
        } else {
            Self::call(&key.definition, &key.arguments, links, types);
        }
    }

    fn call(
        definition: &DefPath,
        arguments: &[TypeId],
        links: &mut Collected,
        types: &mut BTreeSet<TypeId>,
    ) {
        types.extend(arguments.iter().copied());
        links.calls.insert(Call {
            definition: definition.clone(),
            arguments: arguments.to_vec(),
        });
    }

    fn hook(&self, ty: TypeId, hook: Hook, links: &mut Collected, types: &mut BTreeSet<TypeId>) {
        let mut visited = BTreeSet::new();
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            if !visited.insert(ty) {
                continue;
            }
            if let Some(parameter) = self.parameter(ty) {
                links.bound.insert(BoundUse { parameter, hook });
                continue;
            }
            let row = &self.module.types[ty.index()];
            let function = match hook {
                Hook::Finalizer => {
                    let mut shape = (**row).clone();
                    shape.map_refs(&mut |field| {
                        pending.push(TypeId(field.0));
                        field
                    });
                    row.finalizer
                }
                Hook::Clone => {
                    pending.extend(super::clone_glue::owned_edges(self.module, ty));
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
                                Self::call(definition, arguments, links, types);
                            }
                            CodecRecipe::Tuple { rows, .. } => {
                                pending.extend(rows.parts.iter().map(|p| p.ty));
                            }
                        }
                        continue;
                    }
                    row.codec
                }
                Hook::KeyCodec => {
                    if let Some((_, rows)) = self.template.and_then(|t| t.key_codecs.get(&ty)) {
                        pending.extend(rows.parts.iter().map(|p| p.ty));
                        continue;
                    }
                    row.key_codec
                }
            };
            if let Some(func) = function {
                let key =
                    &self.module.instances[self.module.functions[func.0 as usize].instance.index()];
                if let Some((_, rows)) = CodecOp::of(key) {
                    pending.extend(rows.parts.iter().map(|p| p.ty));
                } else {
                    Self::call(&key.definition, &key.arguments, links, types);
                }
            }
        }
    }
}
