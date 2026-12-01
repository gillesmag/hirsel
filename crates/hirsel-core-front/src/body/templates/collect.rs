//! Collect the substitution and signature recipes for a checked body or adapter.
use super::*;

/// The PROG-9 texts a generic body renders once per instance: each described
/// function's identity, and each `code.type_text` whose type names the body's
/// type parameters.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct IdentityRecipes {
    pub functions: BTreeMap<FuncId, crate::identity::DescriptorRecipe>,
    pub type_texts: Vec<TypeTextSite>,
}

/// A `code.type_text` site: the static read at `data` and the length constant at
/// `length` hold its instance's text.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TypeTextSite {
    pub data: ValueId,
    pub length: ValueId,
    pub recipe: crate::identity::DescriptorRecipe,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GenericTemplate {
    pub signatures: BTreeMap<SigId, scalar_abi::SignatureAbi>,
    pub parameters: Vec<Option<TypeId>>,
    pub(in crate::body) admits_arguments: bool,
    pub copies: Vec<CopySize>,
    pub(super) matches: Vec<patterns::MatchArms>,
    pub allocations: Vec<AllocationLayout>,
    pub numeric_sites: Vec<scalar_abi::NumericSite>,
    pub nested: BTreeMap<FuncId, GenericTemplate>,
    pub descriptor_adapter: Option<FuncId>,
    pub descriptors: IdentityRecipes,
    pub types: BTreeMap<TypeId, NameRecipe>,
    pub calls: BTreeMap<FuncId, GenericCall>,
    pub codecs: BTreeMap<TypeId, CodecRecipe>,
    pub key_codecs: BTreeMap<TypeId, (DefPath, codec_glue::Rows)>,
}

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn take_template(&mut self, f: FuncId) -> GenericTemplate {
        let mut parameters = vec![];
        for i in 0..self.fd.generics.len() {
            let ty = self.t.mk(TyKind::Param(i as u32));
            parameters.push(self.e.type_row(self.p, &mut self.t, ty));
        }
        let body = self.e.module.functions[f.index()].body.as_ref().unwrap();
        let mut signatures = std::collections::BTreeMap::new();
        let ids = std::iter::once(self.e.source_signature(f))
            .chain(body.calls.iter().map(|c| c.signature))
            .chain(body.insts.iter().filter_map(|i| match i {
                Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                    Some(self.e.source_signature(*function))
                }
                _ => None,
            }));
        for id in ids {
            if let Some(abi) = self.e.source_signatures.abis.get(&id) {
                signatures.entry(id).or_insert_with(|| abi.clone());
            }
        }
        // A numeric family admits only its scalars. Each family has uniform
        // bounds, so one representative of each can witness an allowed argument.
        let admits_arguments = self.fd.generics.iter().all(|generic| {
            generic.bounds & (INTEGER | FLOAT) == 0
                || [Scalar::U64, Scalar::F64].into_iter().any(|scalar| {
                    let ty = self.t.mk(TyKind::Scalar(scalar));
                    crate::decls::missing_bounds(&self.p.decls, &self.t, ty, &[], generic.bounds)
                        == 0
                })
        });
        GenericTemplate {
            signatures,
            parameters,
            admits_arguments,
            copies: std::mem::take(&mut self.copies),
            matches: std::mem::take(&mut self.patterns.erasures),
            allocations: std::mem::take(&mut self.allocations),
            numeric_sites: std::mem::take(&mut self.numeric_sites),
            nested: std::mem::take(&mut self.nested),
            descriptor_adapter: None,
            descriptors: std::mem::take(&mut self.descriptor_recipes),
            types: self.e.generic_names.clone(),
            calls: self.e.generic_calls.clone(),
            codecs: self.e.generic_codecs.clone(),
            key_codecs: self.e.generic_key_codecs.clone(),
        }
    }
}

/// Whether instance `key` names a template's rigid parameter (`$i`).
fn rigid(module: &Module, key: &InstanceKey) -> bool {
    key.arguments
        .iter()
        .any(|t| module.types[t.index()].name.contains('$'))
}

/// A shape at a template's rigid parameters (`$i`) is dead once substituted; its
/// finalizer's or clone body's rigid instance must not become a dependency of the
/// unit. Closures are taken only after this clear.
pub(super) fn clear_rigid(module: &mut Module) {
    let rigid = |module: &Module, f: Option<FuncRef>| {
        f.is_some_and(|f| {
            rigid(
                module,
                &module.instances[module.functions[f.0 as usize].instance.index()],
            )
        })
    };
    for t in 0..module.types.len() {
        if rigid(module, module.types[t].finalizer) {
            std::sync::Arc::make_mut(&mut module.types[t]).finalizer = None;
        }
        if rigid(module, module.types[t].clone) {
            std::sync::Arc::make_mut(&mut module.types[t]).clone = None;
        }
        if rigid(module, module.types[t].codec) {
            std::sync::Arc::make_mut(&mut module.types[t]).codec = None;
        }
    }
}
