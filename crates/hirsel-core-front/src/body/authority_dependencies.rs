//! The effect-relevant links of a checked body, with its type binders still rigid.
use super::codec_glue::{CodecOp, Format};
use super::key_glue::KeyOp;
use super::templates::{CallOperation, CodecRecipe, GenericTemplate};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::{Callee, FuncId, Inst, InstanceKey, Module, RtOp, TypeId};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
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

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct BoundUse {
    pub parameter: usize,
    pub hook: Hook,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Call {
    pub definition: DefPath,
    pub arguments: Vec<TypeId>,
}

#[derive(Default, Eq, PartialEq)]
pub struct Links {
    pub calls: BTreeSet<Call>,
    pub bound: BTreeSet<BoundUse>,
}

#[derive(Default, Eq, PartialEq)]
pub struct Dependencies {
    pub runtime: Vec<RtOp>,
    pub body: Links,
    pub arguments: BTreeMap<(TypeId, Hook), Links>,
}

pub fn dependencies(
    module: &Module,
    root: FuncId,
    template: Option<&GenericTemplate>,
) -> Dependencies {
    let mut result = Dependencies::default();
    if template.is_some_and(|template| !template.admits_arguments) {
        return result;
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
                {
                    result.runtime.push(op);
                }
            }
        }
    });
    let mut types = BTreeSet::new();
    for func in reach.external_functions().chain(reach.finalizers()) {
        if !numeric.contains(&func) {
            source.function(func, &mut result.body, &mut types);
        }
    }
    // The normal planner reaches finalizers through the layouts it retains.
    // At a rigid type row that link is supplied by the argument instead.
    result.body.bound.extend(reach.layouts().filter_map(|ty| {
        source.parameter(ty).map(|parameter| BoundUse {
            parameter,
            hook: Hook::Finalizer,
        })
    }));
    let mut seen = BTreeSet::new();
    while let Some(ty) = types.pop_first() {
        if !seen.insert(ty) {
            continue;
        }
        for hook in Hook::ALL {
            let mut links = Links::default();
            source.hook(ty, hook, &mut links, &mut types);
            result.arguments.insert((ty, hook), links);
        }
    }
    result
}

struct Source<'a> {
    module: &'a Module,
    template: Option<&'a GenericTemplate>,
}

impl Source<'_> {
    fn parameter(&self, ty: TypeId) -> Option<usize> {
        self.template?
            .parameters
            .iter()
            .position(|row| *row == Some(ty))
    }

    fn function(&self, func: FuncId, links: &mut Links, types: &mut BTreeSet<TypeId>) {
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

    fn instance(&self, key: &InstanceKey, links: &mut Links, types: &mut BTreeSet<TypeId>) {
        if let Some((op, ty)) = KeyOp::of(key) {
            match op {
                KeyOp::Clone => self.hook(ty, Hook::Clone, links, types),
                KeyOp::Hash
                | KeyOp::Fold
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
        links: &mut Links,
        types: &mut BTreeSet<TypeId>,
    ) {
        types.extend(arguments.iter().copied());
        links.calls.insert(Call {
            definition: definition.clone(),
            arguments: arguments.to_vec(),
        });
    }

    fn hook(&self, ty: TypeId, hook: Hook, links: &mut Links, types: &mut BTreeSet<TypeId>) {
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
