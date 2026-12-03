use super::*;

impl Program<'_> {
    pub(super) fn named_ty(
        &mut self,
        at: ItemRef,
        path: NodeId,
        args: &[(TyId, Site)],
        generics: &[Generic],
    ) -> TyId {
        let site = self.site(at, path);
        let target = self.target(at, path).copied();
        let decl = match target {
            Some(Target::Builtin(name)) => {
                use hirsel_core_syntax::sym;
                let scalar_ty = match name {
                    sym::BOOL => Some(Scalar::Bool),
                    sym::CHAR => Some(Scalar::Char),
                    sym::I8 => Some(Scalar::I8),
                    sym::I16 => Some(Scalar::I16),
                    sym::I32 => Some(Scalar::I32),
                    sym::I64 => Some(Scalar::I64),
                    sym::U8 => Some(Scalar::U8),
                    sym::U16 => Some(Scalar::U16),
                    sym::U32 => Some(Scalar::U32),
                    sym::U64 => Some(Scalar::U64),
                    sym::F32 => Some(Scalar::F32),
                    sym::F64 => Some(Scalar::F64),
                    _ => None,
                };
                let Some(s) = scalar_ty else {
                    if name == sym::SIMD {
                        self.refusals.push(refusal(
                            "SEM-11",
                            site,
                            "Simd takes a numeric lane type and a literal lane count",
                        ));
                        return ERROR;
                    }
                    self.gaps
                        .push(Gap::new(site, "inline array types are not built"));
                    return ERROR;
                };
                return self.no_args(scalar(s), args, &site);
            }
            Some(Target::Definition(p)) if self.is_core_never(p) => {
                return self.no_args(NEVER, args, &site);
            }
            Some(Target::Binder(b)) => {
                let name = &self.items[at.module as usize][at.item as usize]
                    .resolution
                    .binders[b as usize]
                    .name;
                return match generics.iter().position(|g| &g.name == name) {
                    Some(i) => {
                        let t = self.types.intern(TyKind::Param(i as u32));
                        self.no_args(t, args, &site)
                    }
                    None => {
                        self.gaps
                            .push(Gap::new(site, "this type parameter is not built"));
                        ERROR
                    }
                };
            }
            Some(Target::Definition(p)) => match self.by_definition[p.0 as usize].as_ref() {
                Some(Def::Type(d)) => *d,
                _ => {
                    self.refusals.push(refusal(
                        "LANG-7",
                        site,
                        format!("`{}` is not a type", self.index.definition_path(p)),
                    ));
                    return ERROR;
                }
            },
            // The resolver already refused a missing name.
            _ => return ERROR,
        };
        let d = &self.decls[decl.index()];
        let generic_count = d.generics.len();
        if args.len() != generic_count {
            self.refusals.push(
                refusal(
                    "LANG-12",
                    site,
                    format!(
                        "`{}` takes {generic_count} type arguments, {} written",
                        d.path.0.name,
                        args.len()
                    ),
                )
                .with_comparison(
                    counted(args.len(), "type argument"),
                    counted(generic_count, "type argument"),
                ),
            );
            return ERROR;
        }
        let arg_tys: Vec<TyId> = args.iter().map(|a| a.0).collect();
        let role = d.role;
        if let [ty] = arg_tys.as_slice()
            && let Some(marker) = crate::foreign::Marker::of(d)
        {
            self.pending.push(Pending::ForeignMarker {
                marker,
                ty: *ty,
                site,
            });
        }
        if !d.structural {
            let check_element = role == Some(Role::Cell)
                && !crate::element::exempt(self.index, self.modules[at.module as usize].id);
            for (i, (t, s)) in args.iter().enumerate() {
                if d.generics[i].region {
                    if !matches!(self.types.kind(*t), TyKind::Region(_)) && *t != ERROR {
                        self.refusals.push(refusal(
                            "MEM-6",
                            *s,
                            "a region parameter takes an `in r` argument",
                        ));
                    }
                    continue;
                }
                if check_element || t.0 >= HOLE.0 {
                    let element =
                        check_element.then(|| generics.iter().map(|g| g.bounds).collect());
                    self.pending.push(Pending::NotScoped {
                        ty: *t,
                        site: *s,
                        element,
                    });
                }
                if t.0 >= HOLE.0 && matches!(self.types.kind(*t), TyKind::Region(_)) {
                    self.refusals.push(
                        refusal("LANG-12", *s, "a type parameter takes a type, not a region")
                            .with_comparison("region", "type"),
                    );
                    continue;
                }
                let need = d.generics[i].bounds;
                if need != 0 {
                    self.pending.push(Pending::Bound {
                        ty: *t,
                        bounds: need,
                        params: generics.iter().map(|g| g.bounds).collect(),
                        site: *s,
                        // LANG-12: a written type argument lacking its parameter's bound
                        // (`Rc[HostFile]`) is refused at that argument.
                        rule: if matches!(
                            role,
                            Some(
                                Role::FixedSpan
                                    | Role::SeqSpan
                                    | Role::IndexedSpan
                                    | Role::SeqIndex
                            )
                        ) {
                            "MEM-12"
                        } else {
                            "LANG-12"
                        },
                    });
                }
            }
        }
        if self.invalid_pack_carrier(decl, &arg_tys, site) {
            return ERROR;
        }
        let d = &self.decls[decl.index()];
        if role == Some(Role::View) {
            return self.types.intern(TyKind::View(arg_tys[0]));
        }
        let alias = self.is_alias(decl, d);
        if alias && let Some(top) = self.alias_stack.last_mut() {
            top.1 = Some(site);
        }
        if alias && self.alias_visit(decl) == Visit::Open as u8 {
            self.alias_cycle(decl);
            return ERROR;
        }
        let check_columns = alias
            || decl.index() >= self.decls.base_len()
            || role == Some(Role::Columns)
            || d.summary.has_columns;
        let ty = if alias {
            self.lower_decl(decl);
            if let DeclBody::Alias(t) = self.decls[decl.index()].body {
                subst(&mut self.types, t, &arg_tys)
            } else {
                return ERROR;
            }
        } else {
            self.types.intern(TyKind::Adt(decl, arg_tys))
        };
        if check_columns {
            self.pending.push(Pending::ColumnsType { ty, site });
        }
        ty
    }

    fn no_args(&mut self, t: TyId, args: &[(TyId, Site)], site: &Site) -> TyId {
        if !args.is_empty() {
            self.refusals.push(
                refusal("LANG-12", *site, "this type takes no arguments").with_comparison(
                    counted(args.len(), "type argument"),
                    counted(0, "type argument"),
                ),
            );
            return ERROR;
        }
        t
    }
}
