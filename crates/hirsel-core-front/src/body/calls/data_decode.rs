//! A data witness captures one concrete construction, including native field
//! offsets and niche tags. No function from an executable codec is consulted.
use super::*;
use crate::FieldDecl;
use hirsel_data::guest::{Construction, Field, Hook, Node, Plan};

impl Cx<'_, '_, '_> {
    /// A call of a `std.data` function the front lowers or checks itself: the
    /// witness and decode operations, and the literal selector of a place.
    pub(super) fn data_call(
        &mut self,
        f: usize,
        tys: &[TyId],
        args: &[NodeId],
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<(TyId, Option<ValueId>)> {
        let p = self.p;
        let g = &p.fns[f];
        if !(g.path.package_is("std", "1") && g.path.0.modules == ["data"]) {
            return None;
        }
        match g.path.0.name.as_str() {
            "witness" if f != self.definition => {
                Some((result, self.data_witness(tys[0], args[0], result, n)))
            }
            "decode" => {
                let types = std::array::from_fn(|i| subst(&mut self.t, g.params[i].ty, tys));
                Some((result, self.data_decode(types, vals, result, n)))
            }
            "path" | "path_at" => {
                let ordinals = usize::from(g.path.0.name == "path_at");
                self.data_selector(tys[0], args[1], ordinals);
                None
            }
            _ => None,
        }
    }

    fn data_witness(
        &mut self,
        root: TyId,
        alias: NodeId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let TyKind::Adt(decl, _) = self.t.kind(root) else {
            self.refuse(
                "LANG-12",
                n,
                "a data witness requires a concrete record type",
            );
            return None;
        };
        let path = &self.p.decls[decl.index()].path;
        let Some(alias_bytes) = self.string_literal_bytes(alias) else {
            self.refuse(
                "LANG-12",
                alias,
                "a data witness requires a literal module alias",
            );
            return None;
        };
        let alias = String::from_utf8(alias_bytes).ok()?;
        let (schema, owners) = match self.p.data_schema(path, &alias) {
            Ok(schema) => schema,
            Err(error) => {
                self.refuse(
                    "LANG-12",
                    n,
                    format!("cannot build a data witness for {path}: {error}"),
                );
                return None;
            }
        };
        let witness = self.p.decls[match self.t.kind(result) {
            TyKind::Adt(id, _) => id.index(),
            _ => return None,
        }]
        .path
        .clone();
        let mut decoder = witness.clone();
        decoder.item_mut().name = "decode".into();
        let output = self.p.fns[self.p.function_id(&decoder)?].result;
        let output = subst(&mut self.t, output, &[root]);
        let mut nodes = Vec::new();
        let mut seen = HashMap::default();
        let result_row = self.data_node(output, &mut nodes, &mut seen, n)?;
        // HCFG-VALIDATE-1: each hooked nominal's argument rows, and the rule
        // image entry naming its hook, in descriptor order.
        let mut hooks = Vec::new();
        let mut entries = Vec::new();
        for i in schema.hooks() {
            let d = owners[i];
            if d.index() < self.p.decls.base_len() {
                self.gap(n, "data witness of a library type with a validation hook");
                return None;
            }
            let decl = &self.p.decls[d.index()];
            let Some(hook) = decl.validate_hook().and_then(|hook| hook.function) else {
                // The authored descriptor includes hooks rejected at declaration checking.
                self.inherited_refusal = true;
                self.halt();
                return None;
            };
            let hook = &self.p.fns[hook as usize].path;
            entries.push(format!(
                "{}:{}:{}",
                decl.path.0.modules.join("."),
                decl.path.0.name,
                hook.0.name
            ));
            let value = self.t.mk(TyKind::Adt(d, vec![]));
            let mut check = witness.clone();
            check.item_mut().name = "Check".into();
            let Some(Def::Type(check)) = self.p.def(&check) else {
                return None;
            };
            let check = self.t.mk(TyKind::Adt(check, vec![value]));
            hooks.push(Hook {
                nominal: i,
                value: self.data_node(value, &mut nodes, &mut seen, n)?,
                check: self.data_node(check, &mut nodes, &mut seen, n)?,
            });
        }
        let bytes = Plan {
            nodes,
            result: result_row,
            hooks,
        }
        .witness(&schema);
        let dest = self.runtime_type(result, n)?;
        let dest = self.new_slot(PlaceTy::Declared(dest), n);
        let string = self.p.core_decl("String")?;
        let string = self.t.mk(TyKind::Adt(string, vec![]));
        let value = self.static_string(&bytes, string, true, n)?;
        let rep = self.rep_at(string, n)?;
        let field = self.runtime_field(dest, &[Step::Field(0)], string, n)?;
        self.install(field, rep, Some(value), n);
        let rules = if entries.is_empty() {
            self.static_string(&[], string, true, n)?
        } else {
            self.rule_image(path, &entries, string, n)?
        };
        let field = self.runtime_field(dest, &[Step::Field(1)], string, n)?;
        self.install(field, rep, Some(rules), n);
        let ptr = self.pointer(dest, n);
        self.temp(result, Some(ptr));
        Some(ptr)
    }

    /// The witness's rule image: a computed constant the driver builds from
    /// the hooks `entries` name (`hirsel_core_driver::validation::RULES`).
    fn rule_image(
        &mut self,
        root: &DefPath,
        entries: &[String],
        string: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let mut constant = root.clone();
        constant.item_mut().name = format!("#rules:{}", entries.join(","));
        let row = self.runtime_type(string, n)?;
        self.out.computed.insert(constant.clone());
        let data = hirsel_core_ir::StaticId(self.e.module.statics.len() as u32);
        self.e
            .module
            .statics
            .push(hirsel_core_ir::Static::Computed {
                ty: hirsel_core_layout::FieldTy::Inline(hirsel_core_layout::TypeRef(row.0)),
                constant,
            });
        let pointer = self.value(Ty::Ptr);
        self.inst(
            Inst::ReadStatic {
                result: pointer,
                data,
            },
            n,
        );
        self.computed_bytes(pointer, string, false, true, n)
    }

    /// HCFG-VALIDATE-1: check the literal selector of `data.path` or
    /// `data.path_at` against `root`, the type the sink validates. A selector
    /// is dot-separated steps from the hook's occurrence: a field name, a case
    /// name followed by a payload field name or slot, a tuple slot, or `[]`
    /// for the list element or map value whose ordinal the call supplies. An
    /// option is entered without a step. The empty selector is the occurrence.
    fn data_selector(&mut self, root: TyId, selector: NodeId, ordinals: usize) {
        let text = self
            .string_literal_bytes(selector)
            .and_then(|bytes| String::from_utf8(bytes).ok());
        let Some(text) = text else {
            self.refuse(
                "HCFG-VALIDATE-1",
                selector,
                "a path selector is a string literal",
            );
            return;
        };
        let mut ty = root;
        let mut payload: Option<Vec<FieldDecl>> = None;
        let mut holes = 0;
        let steps = text.split('.').filter(|_| !text.is_empty());
        for step in steps {
            let fields = match payload.take() {
                Some(fields) => Some(fields),
                None => loop {
                    match self.t.kind(ty).clone() {
                        TyKind::Adt(d, args) => {
                            let decl = &self.p.decls[d.index()];
                            if decl.structural && decl.path.0.name == "Option" {
                                ty = args[0];
                                continue;
                            }
                            match (decl.role, &decl.body) {
                                (Some(Role::List), _) if step == "[]" => {
                                    holes += 1;
                                    ty = args[0];
                                    break None;
                                }
                                (Some(Role::Map), _) if step == "[]" => {
                                    holes += 1;
                                    ty = args[1];
                                    break None;
                                }
                                (None, DeclBody::Record(fields)) if !decl.opaque => {
                                    break Some(
                                        fields
                                            .iter()
                                            .map(|f| FieldDecl {
                                                ty: subst(&mut self.t, f.ty, &args),
                                                ..f.clone()
                                            })
                                            .collect::<Vec<_>>(),
                                    );
                                }
                                (None, DeclBody::Variant(cases)) if !decl.opaque => {
                                    if let Some(case) = cases.iter().find(|c| c.name == step) {
                                        payload = Some(
                                            case.fields
                                                .iter()
                                                .map(|f| FieldDecl {
                                                    ty: subst(&mut self.t, f.ty, &args),
                                                    ..f.clone()
                                                })
                                                .collect(),
                                        );
                                        break None;
                                    }
                                }
                                _ => {}
                            }
                        }
                        TyKind::Tuple(items) => {
                            if let Some(&item) =
                                step.parse::<usize>().ok().and_then(|i| items.get(i))
                            {
                                ty = item;
                                break None;
                            }
                        }
                        _ => {}
                    }
                    let shown = crate::canonical(&self.p.decls, &self.t, ty);
                    self.refuse(
                        "HCFG-VALIDATE-1",
                        selector,
                        format!("selector `{text}` names no place: {shown} has no `{step}`"),
                    );
                    return;
                },
            };
            let Some(fields) = fields else { continue };
            let chosen = fields
                .iter()
                .position(|f| f.name == step)
                .or_else(|| step.parse::<usize>().ok().filter(|&i| i < fields.len()));
            let Some(i) = chosen else {
                self.refuse(
                    "HCFG-VALIDATE-1",
                    selector,
                    format!("selector `{text}` names no place: there is no field `{step}`"),
                );
                return;
            };
            ty = fields[i].ty;
        }
        if holes != ordinals {
            self.refuse(
                "HCFG-VALIDATE-1",
                selector,
                format!(
                    "selector `{text}` has {holes} `[]` steps and the call supplies {ordinals} ordinals"
                ),
            );
        }
    }

    fn data_node(
        &mut self,
        ty: TyId,
        nodes: &mut Vec<Node>,
        seen: &mut HashMap<TyId, usize>,
        n: NodeId,
    ) -> Option<usize> {
        if let Some(&row) = seen.get(&ty) {
            return Some(row);
        }
        let row = self.runtime_type(ty, n)?;
        let recipe = self.e.recipe(self.p, row, self.e.module.types.len())?;
        let hirsel_core_layout::Layout::Fixed(layout) = &recipe.layout else {
            self.refuse(
                "LANG-12",
                n,
                "a data witness requires an owned construction layout",
            );
            return None;
        };
        let layout = layout.clone();
        let idx = nodes.len();
        seen.insert(ty, idx);
        nodes.push(Node {
            size: layout.size,
            align: layout.align,
            logical: recipe.logical_size?,
            body: Construction::Unit,
        });
        let body = match self.t.kind(ty).clone() {
            TyKind::Unit => Construction::Unit,
            TyKind::Scalar(s) => Construction::Scalar(hirsel_data::Scalar::parse(s.name())?),
            TyKind::Tuple(items) => {
                let mut fields = vec![];
                for (i, item) in items.into_iter().enumerate() {
                    fields.push(Field {
                        offset: layout.offsets[0][i],
                        name: i.to_string(),
                        node: self.data_node(item, nodes, seen, n)?,
                    });
                }
                Construction::Record(fields)
            }
            TyKind::Adt(d, args) => {
                let decl = &self.p.decls[d.index()];
                match decl.role {
                    Some(Role::String) => Construction::Text,
                    Some(Role::List) => {
                        let item = self.data_node(args[0], nodes, seen, n)?;
                        let edge = self.e.field_ty(self.p, &mut self.t, ty)?;
                        let graph = !hirsel_core_layout::terminal(
                            &self.e.module.types,
                            &self.e.recipes,
                            &edge,
                        );
                        Construction::List { item, graph }
                    }
                    Some(Role::Map) => {
                        let key = self.e.field_ty(self.p, &mut self.t, args[0])?;
                        let value = self.e.field_ty(self.p, &mut self.t, args[1])?;
                        let item = self.data_node(args[1], nodes, seen, n)?;
                        let entry = hirsel_core_layout::map_entry(
                            &self.e.module.types,
                            &self.e.recipes,
                            &key,
                            &value,
                        );
                        Construction::Map {
                            item,
                            stride: entry.stride,
                            align: entry.align,
                            meta: entry.meta,
                            key: entry.key,
                            value: entry.value,
                        }
                    }
                    None => {
                        let mut fields = |row: usize, decls: &[FieldDecl]| -> Option<Vec<Field>> {
                            decls
                                .iter()
                                .enumerate()
                                .map(|(i, f)| {
                                    let part = subst(&mut self.t, f.ty, &args);
                                    Some(Field {
                                        offset: layout.offsets[row][i],
                                        name: f.name.clone(),
                                        node: self.data_node(part, nodes, seen, n)?,
                                    })
                                })
                                .collect()
                        };
                        match &decl.body {
                            DeclBody::Record(fs) => Construction::Record(fields(0, fs)?),
                            DeclBody::Variant(cases) => {
                                let cases = cases
                                    .iter()
                                    .enumerate()
                                    .map(|(i, c)| Some((c.name.clone(), fields(i, &c.fields)?)))
                                    .collect::<Option<_>>()?;
                                Construction::Sum {
                                    tag: layout.tag,
                                    cases,
                                }
                            }
                            DeclBody::Alias(_) => return None,
                        }
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        nodes[idx].body = body;
        Some(idx)
    }

    fn data_decode(
        &mut self,
        types: [TyId; 3],
        values: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let [w, input, limit_ty] = types;
        let witness = self.runtime_type(w, n)?;
        let bytes = self.runtime_type(input, n)?;
        let output = self.runtime_type(result, n)?;
        let view = |cx: &mut Self, val: Option<ValueId>, row| {
            Some(Arg::Address(cx.address(
                AddressBase::Value(val?),
                &[],
                PlaceTy::Declared(row),
                n,
            )))
        };
        let mut args = vec![
            view(self, values[0], witness)?,
            view(self, values[1], bytes)?,
        ];
        let limit_row = self.runtime_type(limit_ty, n)?;
        let limits = self.address(
            AddressBase::Value(values[2]?),
            &[],
            PlaceTy::Declared(limit_row),
            n,
        );
        let u = Ty::Scalar(Scalar::U64);
        for i in 0..9 {
            let at = self.address(
                AddressBase::Address(limits),
                &[Step::Field(i)],
                PlaceTy::Value(u),
                n,
            );
            args.push(Arg::Value(self.read_bits(at, u, n)));
        }
        let dest = self.new_slot(PlaceTy::Declared(output), n);
        args.push(Arg::Address(dest));
        self.runtime_row(
            hirsel_core_ir::RtOp::DataDecode {
                witness,
                bytes,
                output,
            },
            &args,
            n,
        )?;
        let ptr = self.pointer(dest, n);
        self.temp(result, Some(ptr));
        Some(ptr)
    }
}
