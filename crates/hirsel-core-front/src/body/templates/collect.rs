use super::*;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct IdentityRecipes {
    pub functions: BTreeMap<FuncId, crate::identity::DescriptorRecipe>,
    pub type_texts: BTreeMap<AddressId, crate::identity::DescriptorRecipe>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct TypeRecipe {
    pub name: NameRecipe,
    pub(super) structural: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GenericTemplate {
    pub signatures: BTreeMap<SigId, scalar_abi::SignatureAbi>,
    pub code_param_sigs: BTreeMap<SigId, crate::layout::ParamSigKind>,
    pub parameters: Vec<Option<TypeId>>,
    pub(in crate::body) admits_arguments: bool,
    pub copies: Vec<CopySize>,
    pub(super) matches: Vec<patterns::MatchArms>,
    pub allocations: Vec<AllocationLayout>,
    pub numeric_sites: Vec<scalar_abi::NumericSite>,
    pub nested: BTreeMap<FuncId, GenericTemplate>,
    pub descriptor_adapter: Option<FuncId>,
    pub descriptors: IdentityRecipes,
    pub types: BTreeMap<TypeId, TypeRecipe>,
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
        let mut ids: Vec<SigId> = std::iter::once(self.e.source_signature(f))
            .chain(body.calls.iter().map(|c| c.signature))
            .chain(body.insts.iter().filter_map(|i| match i {
                Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                    Some(self.e.source_signature(*function))
                }
                _ => None,
            }))
            .collect();
        struct CollectSigs<'a>(&'a mut Vec<SigId>);
        impl hirsel_core_layout::RefVisit for CollectSigs<'_> {
            fn ty(&mut self, _: TypeRef) {}
            fn sig(&mut self, s: hirsel_core_layout::SigRef) {
                self.0.push(SigId(s.0));
            }
            fn pointee(&mut self, _: hirsel_core_layout::PtRef) {}
        }
        let mut collect = CollectSigs(&mut ids);
        for row in &self.e.module.types {
            row.for_each_ref(&mut collect);
        }
        for pt in &self.e.module.pointees {
            pt.for_each_ref(&mut collect);
        }
        for inst in &body.insts {
            match inst {
                Inst::LayoutConst { query, .. } => query.for_each_ref(&mut collect),
                Inst::Alloc {
                    kind: AllocKind::Own { edge },
                    ..
                } => edge.for_each_ref(&mut collect),
                _ => {}
            }
        }
        for id in ids {
            if let Some(abi) = self
                .e
                .source_signatures
                .conventions
                .get(id.index())
                .filter(|abi| abi.recorded())
            {
                signatures.entry(id).or_insert_with(|| abi.clone());
            }
        }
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
            code_param_sigs: self.e.code_param_sigs.clone(),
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

fn rigid(module: &Module, key: &InstanceKey) -> bool {
    key.arguments
        .iter()
        .any(|t| module.types[t.index()].name.contains('$'))
}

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
        if rigid(module, module.types[t].key_codec) {
            std::sync::Arc::make_mut(&mut module.types[t]).key_codec = None;
        }
    }
}

impl Emitter {
    pub(in crate::body) fn remember_generic_types(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        mut ty: TyId,
    ) {
        crate::cost_scope!("query", "generic type names");
        if !has_param(t, ty) {
            return;
        }
        while let TyKind::Anchored(x, _) = *t.kind(ty) {
            ty = x;
            if !has_param(t, ty) {
                return;
            }
        }
        let row = crate::decls::with_layout_name(&p.decls, t, ty, |name| {
            self.types.get(name.as_ref()).copied()
        });
        let Some(row) = row else {
            let arguments = match t.kind(ty).clone() {
                TyKind::Tuple(xs) | TyKind::Adt(_, xs) => xs,
                TyKind::Array(x, _) | TyKind::View(x) => vec![x],
                TyKind::Fn(params, result, ..) => params
                    .into_iter()
                    .map(|(_, p)| p)
                    .chain(std::iter::once(result))
                    .collect(),
                _ => vec![],
            };
            for x in arguments {
                self.remember_generic_types(p, t, x);
            }
            return;
        };
        let row = TypeId(row.0);
        if self.generic_names.contains_key(&row) {
            return;
        }
        let structural = matches!(t.kind(ty), TyKind::Tuple(_))
            || matches!(t.kind(ty), TyKind::Adt(d, _) if p.decls[d.index()].structural);
        self.generic_names.insert(
            row,
            TypeRecipe {
                name: NameRecipe::of(p, t, ty),
                structural,
            },
        );
        if self.allow_key_codec_recipes
            && let Some(recipe) = self.ordered_codec_rows(p, t, ty, row)
        {
            self.generic_key_codecs.insert(row, recipe);
        }
        if self.allow_codec_recipes {
            let arity = self.generic_names[&row]
                .name
                .0
                .iter()
                .filter_map(|part| {
                    if let NamePart::Parameter(i) = part {
                        Some(*i as usize + 1)
                    } else {
                        None
                    }
                })
                .max()
                .unwrap_or(0);
            let possible =
                crate::decls::has_bounds(&p.decls, t, ty, &vec![crate::decls::CODEC; arity])
                    & crate::decls::CODEC
                    != 0;
            if possible {
                match t.kind(ty).clone() {
                    TyKind::Tuple(_) | TyKind::Array(..) | TyKind::Vector(_) => {
                        if let Some((of, rows)) = self.product_codec_rows(p, t, ty) {
                            self.generic_codecs
                                .insert(row, CodecRecipe::Tuple { of, rows });
                        }
                    }
                    TyKind::Adt(d, args) => {
                        if let Some((maker, args)) = p.structural_codecs().maker(&*t, d, &args) {
                            let arguments = args
                                .iter()
                                .map(|&x| self.type_row(p, t, x))
                                .collect::<Option<Vec<_>>>();
                            if let Some(arguments) = arguments
                                && let Ok((sig, abi)) =
                                    self.signature_inst(p, t, maker as usize, &args)
                            {
                                let signature = self.sig_abi(sig, abi);
                                let mut dictionaries = vec![];
                                for (generic, &arg) in
                                    p.fns[maker as usize].generics.iter().zip(&args)
                                {
                                    for bit in 0..u16::BITS {
                                        if generic.bounds & (1 << bit) != 0 {
                                            dictionaries.push(NameRecipe::dictionary(
                                                &crate::decls::bound_names(1 << bit),
                                                &NameRecipe::of(p, t, arg),
                                            ));
                                        }
                                    }
                                }
                                self.generic_codecs.insert(
                                    row,
                                    CodecRecipe::Structural {
                                        definition: p.fns[maker as usize].path.clone(),
                                        arguments,
                                        signature,
                                        dictionaries,
                                    },
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        match t.kind(ty).clone() {
            TyKind::Tuple(xs) => {
                for x in xs {
                    self.remember_generic_types(p, t, x);
                }
            }
            TyKind::Array(x, _) | TyKind::View(x) => self.remember_generic_types(p, t, x),
            TyKind::Fn(params, result, ..) => {
                for (_, x) in params {
                    self.remember_generic_types(p, t, x);
                }
                self.remember_generic_types(p, t, result);
            }
            TyKind::Adt(d, arguments) => {
                for &x in &arguments {
                    self.remember_generic_types(p, t, x);
                }
                for field in p.decls[d.index()].all_fields() {
                    let ty = subst(t, field.ty, &arguments);
                    self.remember_generic_types(p, t, ty);
                }
            }
            _ => {}
        }
    }
}
