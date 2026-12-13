//! The value schema consumed by the SDK and the checked functions that implement it.
use hirsel_core_front::Program;
use hirsel_core_front::{DeclBody, DeclId, Local, Repr, TyId, TyKind, TyRead};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::Identity;
use hirsel_core_layout::Scalar;
use hirsel_core_materialize::Resolver;
use hirsel_sdk::Schema;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const NOT_CODEC: &str = "is not declared codec";

pub(crate) fn refused(name: &str, why: &str) -> String {
    if why == NOT_CODEC {
        format!("{name} {why}")
    } else {
        format!("{name}: {why}")
    }
}

pub(crate) fn checked(
    program: &Program<'_>,
    ty: TyId,
    codecs: &mut BTreeSet<Identity>,
    resolver: &mut Resolver,
) -> Result<Schema, &'static str> {
    Builder::new(program, Some((codecs, resolver))).schema(ty)
}

/// Preserve both sides of a typed Hub slot before entry lowering erases its arguments.
pub(crate) fn hub_schemas(
    program: &Program<'_>,
    types: &[TyId],
) -> Result<hirsel_core_ir::normal::HubSchemas, &'static str> {
    let [argument, result] = types else {
        return Err("Hub requires its argument and result types");
    };
    let schema = |ty| {
        Builder::new(program, None)
            .schema(ty)?
            .to_bytes()
            .map_err(|_| "invalid Hub codec schema")
    };
    Ok(hirsel_core_ir::normal::HubSchemas {
        argument: schema(*argument)?,
        result: schema(*result)?,
    })
}

/// The frame an open returns: nothing, or `Result[(), E]` for an open that
/// returns `Result[S, E]`. The state itself never crosses the boundary.
pub(crate) fn opened(
    program: &Program<'_>,
    error: Option<(DeclId, TyId)>,
    codecs: &mut BTreeSet<Identity>,
    resolver: &mut Resolver,
) -> Result<Schema, &'static str> {
    let mut builder = Builder::new(program, Some((codecs, resolver)));
    let mut ty = builder.types.mk(TyKind::Unit);
    if let Some((result, error)) = error {
        ty = builder.types.mk(TyKind::Adt(result, vec![ty, error]));
    }
    builder.schema(ty)
}

struct Builder<'a, 'p> {
    program: &'a Program<'p>,
    implementations: Option<(&'a mut BTreeSet<Identity>, &'a mut Resolver)>,
    types: Local<'a>,
    depth: u32,
    indexes: BTreeMap<TyId, usize>,
    definitions: Vec<Value>,
}

impl<'a, 'p> Builder<'a, 'p> {
    fn new(
        program: &'a Program<'p>,
        implementations: Option<(&'a mut BTreeSet<Identity>, &'a mut Resolver)>,
    ) -> Self {
        Self {
            program,
            types: Local::new(&program.types),
            implementations,
            depth: 0,
            indexes: BTreeMap::new(),
            definitions: Vec::new(),
        }
    }

    fn schema(mut self, ty: TyId) -> Result<Schema, &'static str> {
        let root = self.ty(ty)?;
        Ok(Schema::value(root, self.definitions))
    }

    fn ty(&mut self, ty: TyId) -> Result<Value, &'static str> {
        if self.depth == hirsel_core_front::TYPE_DEPTH {
            return Err("compiler resource limit on value schema nesting");
        }
        self.depth += 1;
        let row = self.row(ty);
        self.depth -= 1;
        row
    }

    fn row(&mut self, ty: TyId) -> Result<Value, &'static str> {
        let p = self.program;
        let (name, row) = match self.types.kind(ty).clone() {
            TyKind::Unit => ("unit", json!([0])),
            TyKind::Never => {
                self.function(DefPath::from_full("std@1/codec/of_never").unwrap(), &[])?;
                return Ok(json!([20]));
            }
            TyKind::Scalar(scalar) => {
                let (name, opcode) = match scalar {
                    Scalar::Bool => ("bool", 1),
                    Scalar::Char => ("char", 2),
                    Scalar::U8 => ("u8", 3),
                    Scalar::U16 => ("u16", 4),
                    Scalar::U32 => ("u32", 5),
                    Scalar::U64 => ("u64", 6),
                    Scalar::I8 => ("i8", 7),
                    Scalar::I16 => ("i16", 8),
                    Scalar::I32 => ("i32", 9),
                    Scalar::I64 => ("i64", 10),
                    Scalar::F32 => ("f32", 11),
                    Scalar::F64 => ("f64", 12),
                };
                (name, json!([opcode]))
            }
            TyKind::Tuple(items) => {
                let items = items
                    .iter()
                    .map(|&t| self.ty(t))
                    .collect::<Result<Vec<_>, _>>()?;
                return Ok(json!([18, items]));
            }
            // `Inline[T, n]`, and `Simd[T, n]` whose codec is its (SEM-11): a tuple of n Ts.
            TyKind::Array(item, n) => {
                let item = self.ty(item)?;
                return Ok(json!([18, vec![item; n as usize]]));
            }
            TyKind::Vector(v) => {
                let lane = self.types.mk(TyKind::Scalar(v.lane()));
                let lane = self.ty(lane)?;
                return Ok(json!([18, vec![lane; v.lanes() as usize]]));
            }
            TyKind::Adt(id, args) => {
                let decl = &p.decls[id.index()];
                if decl.path.is_core("core.List") {
                    let [element] = args.as_slice() else {
                        return Err("invalid List specialization");
                    };
                    let row = self.ty(*element)?;
                    self.function(DefPath::from_full("std@1/codec/of_list").unwrap(), &args)?;
                    return Ok(json!([14, row]));
                } else if decl.path.is_core("core.String") {
                    ("string", json!([13]))
                } else if decl.path.is_core("core.Map") {
                    let [key, value] = args.as_slice() else {
                        return Err("invalid Map specialization");
                    };
                    self.function(DefPath::from_full("std@1/codec/of_map").unwrap(), &args)?;
                    return Ok(json!([15, self.ty(*key)?, self.ty(*value)?]));
                } else if decl.path.is_core("core.Option") {
                    let [element] = args.as_slice() else {
                        return Err("invalid Option specialization");
                    };
                    self.function(DefPath::from_full("std@1/codec/of_option").unwrap(), &args)?;
                    return Ok(json!([16, self.ty(*element)?]));
                } else if decl.path.is_core("core.Result") {
                    let [ok, error] = args.as_slice() else {
                        return Err("invalid Result specialization");
                    };
                    self.function(DefPath::from_full("std@1/codec/of_result").unwrap(), &args)?;
                    return Ok(json!([17, self.ty(*ok)?, self.ty(*error)?]));
                } else if decl.repr != Repr::Own {
                    return Err("resource or borrowed boundary type");
                } else if let DeclBody::Alias(inner) = decl.body {
                    return self.field(inner, &args);
                } else {
                    return self.nominal(ty, id, &args);
                }
            }
            _ => return Err("no owned value codec"),
        };
        let Some((codecs, _)) = &mut self.implementations else {
            return Ok(row);
        };
        for action in ["take", "put"] {
            let path = DefPath::from_full(&format!("std@1/codec/{action}_{name}")).unwrap();
            if p.function(&path).is_none() {
                return Err("missing toolchain value codec");
            }
            codecs.insert(Identity::plain(path));
        }
        Ok(row)
    }

    fn field(&mut self, ty: TyId, args: &[TyId]) -> Result<Value, &'static str> {
        let ty = self.types.substitute(ty, args);
        self.ty(ty)
    }

    fn function(&mut self, path: DefPath, args: &[TyId]) -> Result<(), &'static str> {
        let Some((codecs, resolver)) = &mut self.implementations else {
            return Ok(());
        };
        if args.is_empty() {
            codecs.insert(Identity::plain(path));
        } else {
            let mut emitter = hirsel_core_front::Emitter::new();
            let function = emitter.closed_function(self.program, &mut self.types, &path, args)?;
            emitter.seal();
            let children = hirsel_core_materialize::children_for_slots(
                &emitter.module,
                &[hirsel_core_ir::normal::Slot::External(function)],
            );
            resolver.add(&children);
            codecs.insert(children.into_iter().next().unwrap().identity);
        }
        Ok(())
    }

    fn nominal(&mut self, ty: TyId, id: DeclId, args: &[TyId]) -> Result<Value, &'static str> {
        if let Some(index) = self.indexes.get(&ty) {
            return Ok(json!([19, index]));
        }
        let decl = &self.program.decls[id.index()];
        let codec = decl
            .codec()
            .filter(|c| self.implementations.is_none() || c.maker.is_some())
            .ok_or(NOT_CODEC)?;
        let index = self.definitions.len();
        self.indexes.insert(ty, index);
        self.definitions.push(Value::Null);
        let path = &decl.path.0;
        let name = std::iter::once(&path.package.name)
            .chain(&path.modules)
            .chain([&path.name])
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(".");
        let arguments = args
            .iter()
            .map(|&t| self.ty(t))
            .collect::<Result<Vec<_>, _>>()?;
        let (kind, body) = if let Some(via) = &codec.via {
            for path in via
                .conversions
                .as_ref()
                .ok_or("unresolved via conversion")?
            {
                self.function(path.clone(), args)?;
            }
            (2, self.field(via.ty, args)?)
        } else {
            for suffix in ["$encode", "$decode"] {
                let mut function = decl.path.clone();
                function.item_mut().name.push_str(suffix);
                self.function(function, args)?;
            }
            let mut rows = Vec::new();
            let mut removed = codec.removed.iter().peekable();
            match &decl.body {
                DeclBody::Record(live) => {
                    let mut live = live.iter();
                    for i in 0..live.len() + removed.len() {
                        let absent = removed.next_if(|r| r.position as usize == i);
                        let field = match absent {
                            Some(r) => &r.fields[0],
                            None => live.next().ok_or("invalid field position")?,
                        };
                        rows.push(json!({"removed": absent.is_some(), "name": field.name, "type": self.field(field.ty, args)?}));
                    }
                    (0, json!(rows))
                }
                DeclBody::Variant(live) => {
                    let mut live = live.iter();
                    for i in 0..live.len() + removed.len() {
                        let absent = removed.next_if(|r| r.position as usize == i);
                        let (name, fields) = match absent {
                            Some(r) => (&r.name, &r.fields),
                            None => {
                                let case = live.next().ok_or("invalid variant position")?;
                                (&case.name, &case.fields)
                            }
                        };
                        let fields = fields
                            .iter()
                            .map(|f| self.field(f.ty, args))
                            .collect::<Result<Vec<_>, _>>()?;
                        rows.push(
                            json!({"removed": absent.is_some(), "name": name, "fields": fields}),
                        );
                    }
                    (1, json!(rows))
                }
                DeclBody::Alias(_) => unreachable!("aliases expand before nominal schemas"),
            }
        };
        self.definitions[index] =
            json!({"name": name, "arguments": arguments, "kind": kind, "body": body});
        Ok(json!([19, index]))
    }
}
