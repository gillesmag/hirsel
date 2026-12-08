//! Mechanical specialization of a body checked once with rigid type parameters.
//! Rigid values use places while checking; instances use their concrete convention.
//! Layout rows and size constants are substituted, then scalar addresses become
//! values. Source is never opened here.
use super::*;
use hirsel_core_ir::{Closure, ClosureHook, Identity};
use hirsel_core_layout::{Body as ShapeBody, FieldTy, FuncRef};
use std::collections::BTreeMap;

mod collect;
pub use collect::{GenericTemplate, IdentityRecipes, TypeRecipe, TypeTextSite};

/// Potential codec hooks are recorded without creating a constrained function
/// instance. Once closed, a recipe is admitted only when all its arguments are codec.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum CodecRecipe {
    Structural {
        definition: DefPath,
        arguments: Vec<TypeId>,
        signature: SigId,
        dictionaries: Vec<NameRecipe>,
    },
    Tuple {
        of: DefPath,
        rows: super::codec_glue::Rows,
    },
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct CopySize {
    pub value: ValueId,
    pub ty: TypeId,
    pub logical: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AllocationLayout {
    pub result: ValueId,
    pub ty: TypeId,
}

mod descriptors;
pub(super) mod dispatch;
pub use dispatch::{CallOperation, GenericCall};
mod names;
mod signatures;
use names::names_of;
pub use names::{NamePart, NameRecipe};

/// The instance `identity` of the generic body `function` of `source`, whose type
/// arguments are `arguments` (the closure of each, in parameter order): the closures'
/// rows are imported into a copy of `source` and the body is substituted. No shape is
/// read from any other module, and none is found by a name alone.
pub fn materialize(
    source: &Module,
    function: FuncId,
    template: &GenericTemplate,
    identity: &Identity,
    arguments: &[&Closure],
) -> Result<(Module, FuncId), String> {
    crate::cost_scope!("instance", format!("{:?}", identity.definition));
    if arguments.len() != template.parameters.len() {
        return Err("the entry has undetermined generic type arguments".into());
    }
    let mut module = source.clone();
    let mut names = names_of(&module);
    let roots = arguments
        .iter()
        .map(|closure| import(&mut module, &mut names, closure))
        .collect::<Result<Vec<_>, _>>()?;
    let key = InstanceKey {
        definition: identity.definition.clone(),
        arguments: roots.clone(),
        dictionaries: identity.dictionaries.clone(),
    };
    // A body that calls its own instance (a region-only generic's recursion erases to
    // the instance's own key, MEM-6) already holds a signature-only row of that key:
    // the body fills it, so the unit defines one function per link name.
    let signature = source.functions[function.index()].signature;
    let target = match module
        .functions
        .iter()
        .position(|g| g.body.is_none() && module.instances[g.instance.index()] == key)
    {
        Some(row) => {
            module.functions[row].signature = signature;
            FuncId(row as u32)
        }
        None => {
            let instance = InstanceId(module.instances.len() as u32);
            module.instances.push(key);
            module.functions.push(Function {
                versioned: false,
                cold: false,
                pack_export: false,
                instance,
                signature,
                body: None,
            });
            FuncId(module.functions.len() as u32 - 1)
        }
    };
    let mut scoped_envs = HashMap::default();
    fill(
        &mut module,
        &mut names,
        function,
        target,
        template,
        &roots,
        &mut scoped_envs,
    )?;
    fn retire(module: &mut Module, source: FuncId, template: &GenericTemplate) {
        module.functions[source.index()].body = None;
        for (&nested, template) in &template.nested {
            retire(module, nested, template);
        }
    }
    retire(&mut module, function, template);
    collect::clear_rigid(&mut module);
    module.intern();
    Ok((module, target))
}

/// The glue instance `identity` (an operation of [`key_glue::KeyOp::of`]): a module
/// of its arguments' closures and the operation's one derived body. Every other
/// operation the body calls is a signature-only row, an instance of its own.
pub fn materialize_glue(
    identity: &Identity,
    arguments: &[&Closure],
) -> Result<(Module, FuncId), String> {
    let mut module = Module::default();
    let mut names = names_of(&module);
    let roots = arguments
        .iter()
        .map(|closure| import(&mut module, &mut names, closure))
        .collect::<Result<Vec<_>, _>>()?;
    let key = InstanceKey {
        definition: identity.definition.clone(),
        arguments: roots,
        dictionaries: identity.dictionaries.clone(),
    };
    if let Some((op, rows)) = codec_glue::CodecOp::of(&key) {
        let f = codec_glue::derive(&mut module, &key.definition, &rows, op)?;
        module.intern();
        return Ok((module, f));
    }
    let (op, ty) = key_glue::KeyOp::of(&key)
        .ok_or_else(|| format!("{} is not a glue operation", identity.definition))?;
    let f = key_glue::derive_glue(&mut module, ty, op).map_err(str::to_owned)?;
    module.intern();
    Ok((module, f))
}

/// The row of instance `identity` in `module`, its arguments' closures imported:
/// the module's row of that instance, or a new one. A row is never copied from
/// another module, whose type rows are numbered otherwise.
pub fn import_instance(
    module: &mut Module,
    identity: &Identity,
    arguments: &[&Closure],
) -> Result<InstanceId, String> {
    let mut names = names_of(module);
    let key = InstanceKey {
        definition: identity.definition.clone(),
        arguments: arguments
            .iter()
            .map(|closure| import(module, &mut names, closure))
            .collect::<Result<_, _>>()?,
        dictionaries: identity.dictionaries.clone(),
    };
    Ok(match module.instances.iter().position(|k| *k == key) {
        Some(row) => InstanceId(row as u32),
        None => {
            module.instances.push(key);
            InstanceId(module.instances.len() as u32 - 1)
        }
    })
}

/// The materialising module's own row names. A module's producer gives each name one
/// row (lowering's `of`); rows that enter from a closure are checked against the
/// module's row of their name before they share it ([`import`]).
mod import;
use import::{Names, import};

/// The codec maker `of[T]()` calls at T's closed row `ty` (EXPANSION 9.1), as a row of
/// `module` with `signature`, `of`'s at T and every maker's: `() -> Codec[T]`. A
/// built-in type's is std's `of_X` beside `of` (`of` names that package); any other
/// type has none, which a checked program never asks for, since `of` requires the
/// `codec` bound.
pub(super) fn codec_maker(
    module: &mut Module,
    of: &DefPath,
    ty: TypeId,
    signature: SigId,
) -> Result<FuncId, String> {
    let name = &module.types[ty.index()].name;
    let Some(maker) = builtin_codec(name) else {
        // A declared codec type's row carries its derived maker.
        return match module.types[ty.index()].codec {
            Some(maker) => Ok(FuncId(maker.0)),
            None => Err(format!("{name} has no codec maker")),
        };
    };
    let mut definition = of.clone();
    definition.item_mut().name = maker.into();
    Ok(codec_maker_row(module, definition, signature))
}

pub(super) fn codec_maker_row(
    module: &mut Module,
    definition: DefPath,
    signature: SigId,
) -> FuncId {
    let key = InstanceKey {
        definition,
        arguments: vec![],
        dictionaries: vec![],
    };
    if let Some(row) = module
        .functions
        .iter()
        .position(|f| module.instances[f.instance.index()] == key)
    {
        return FuncId(row as u32);
    }
    let instance = InstanceId(module.instances.len() as u32);
    module.instances.push(key);
    module.functions.push(Function {
        versioned: false,
        cold: false,
        pack_export: false,
        instance,
        signature,
        body: None,
    });
    FuncId(module.functions.len() as u32 - 1)
}

/// std's maker of each built-in type, by the type's row name: a scalar, `()`, String
/// Never or DecodeError. `of` and every maker are siblings in std's `codec` module.
const BUILTIN_CODECS: &[(&str, &str, bool)] = &[
    ("()", "of_unit", true),
    ("Never", "of_never", true),
    ("bool", "of_bool", true),
    ("char", "of_char", true),
    ("u8", "of_u8", true),
    ("u16", "of_u16", true),
    ("u32", "of_u32", true),
    ("u64", "of_u64", true),
    ("i8", "of_i8", true),
    ("i16", "of_i16", true),
    ("i32", "of_i32", true),
    ("i64", "of_i64", true),
    ("f32", "of_f32", true),
    ("f64", "of_f64", true),
    ("core@1/core/String", "of_string", true),
    ("std@1/codec/DecodeError", "of_decode_error", false),
];
/// The makers of [`BUILTIN_CODECS`], which a body naming `of` reads
/// ([`crate::SIBLING_READS`]).
pub const BUILTIN_CODEC_MAKERS: [&str; BUILTIN_CODECS.len()] = {
    let mut makers = [""; BUILTIN_CODECS.len()];
    let mut i = 0;
    while i < makers.len() {
        makers[i] = BUILTIN_CODECS[i].1;
        i += 1;
    }
    makers
};

/// std's maker of the built-in type whose row is named `name`.
pub(super) fn builtin_codec(name: &str) -> Option<&'static str> {
    BUILTIN_CODECS
        .iter()
        .find_map(|&(row, maker, _)| (row == name).then_some(maker))
}

/// Built-in makers witness their implicit codec bound. A legacy
/// protocol helper alone does not; nominal types get the bound from declarations.
fn builtin_codec_bound(name: &str) -> bool {
    BUILTIN_CODECS
        .iter()
        .any(|&(row, _, bound)| row == name && bound)
}

struct Substitution<'a> {
    module: &'a mut Module,
    rows: &'a mut Names,
    parameters: &'a [Option<TypeId>],
    arguments: &'a [TypeId],
    names: Vec<String>,
    type_names: &'a BTreeMap<TypeId, TypeRecipe>,
    call_names: &'a BTreeMap<FuncId, GenericCall>,
    nested: &'a BTreeMap<FuncId, GenericTemplate>,
    owner: FuncId,
    codecs: &'a BTreeMap<TypeId, CodecRecipe>,
    key_codecs: &'a BTreeMap<TypeId, (DefPath, codec_glue::Rows)>,
    error: Option<String>,
    types: HashMap<TypeId, TypeId>,
    scoped_envs: &'a mut HashMap<TypeId, TypeId>,
    functions: HashMap<FuncId, FuncId>,
    signatures: HashMap<SigId, SigId>,
    pointees: HashMap<PtId, PtId>,
    signature_abis: &'a BTreeMap<SigId, scalar_abi::SignatureAbi>,
    code_param_sigs: &'a BTreeMap<SigId, crate::layout::ParamSigKind>,
    plans: HashMap<SigId, scalar_abi::Plan>,
}
impl Substitution<'_> {
    fn pt(&mut self, old: PtId) -> PtId {
        if let Some(&pt) = self.pointees.get(&old) {
            return pt;
        }
        let orig = self.module.pointees[old.index()].clone();
        let mapped = match orig {
            Pointee::Place(mut p) => {
                self.place(&mut p);
                Pointee::Place(p)
            }
            Pointee::Node(f) => Pointee::Node(self.field(&f, false)),
            Pointee::Storage(f) => Pointee::Storage(self.field(&f, false)),
            Pointee::Env(t) => Pointee::Env(self.ty(t)),
            Pointee::Function(g) => Pointee::Function(self.signature(g)),
            Pointee::Descriptor(g) => Pointee::Descriptor(SigId(
                self.descriptor_sig_ref(hirsel_core_layout::SigRef(g.0)).0,
            )),
            Pointee::Pack(g) => {
                Pointee::Pack(SigId(self.code_sig_ref(hirsel_core_layout::SigRef(g.0)).0))
            }
            Pointee::PackSlot(g) => {
                Pointee::PackSlot(SigId(self.code_sig_ref(hirsel_core_layout::SigRef(g.0)).0))
            }
            Pointee::PackEntry(g) => {
                Pointee::PackEntry(SigId(self.code_sig_ref(hirsel_core_layout::SigRef(g.0)).0))
            }
            other @ (Pointee::Token(_) | Pointee::Static(_)) => other,
        };
        let id = match self.module.pointees.iter().position(|p| *p == mapped) {
            Some(i) => hirsel_core_layout::PtRef(i as u32),
            None => {
                let i = hirsel_core_layout::PtRef(self.module.pointees.len() as u32);
                self.module.pointees.push(mapped);
                i
            }
        };
        self.pointees.insert(old, id);
        id
    }
    fn ty_val(&mut self, ty: &mut Ty) {
        if let Ty::Ptr(pt) = ty {
            *pt = self.pt(*pt);
        }
    }
    fn ty(&mut self, old: TypeId) -> TypeId {
        if let Some(&ty) = self.types.get(&old) {
            return ty;
        }
        if let Some(i) = self.parameters.iter().position(|p| *p == Some(old)) {
            return self.arguments[i];
        }
        let Some(recipe) = self.type_names.get(&old) else {
            if let Some(&mapped) = self.scoped_envs.get(&old) {
                self.types.insert(old, mapped);
                return mapped;
            }
            let old_shape = &self.module.types[old.index()];
            if old_shape.repr == hirsel_core_layout::Repr::Scoped && old_shape.name.starts_with('$')
            {
                let mut shape = hirsel_core_layout::Shape::clone(old_shape);
                let mut changed = false;
                match &mut shape.body {
                    ShapeBody::Record(fields) => {
                        for f in fields {
                            let mapped = self.field(&f.ty, false);
                            if mapped != f.ty {
                                f.ty = mapped;
                                changed = true;
                            }
                        }
                    }
                    ShapeBody::Variant(cases) => {
                        for c in cases {
                            for f in &mut c.fields {
                                let mapped = self.field(&f.ty, false);
                                if mapped != f.ty {
                                    f.ty = mapped;
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                if changed {
                    shape.name = format!("{}$inst{}", shape.name, self.module.types.len());
                    let new_row = TypeId(self.module.types.len() as u32);
                    self.module.types.push(std::sync::Arc::new(shape));
                    self.types.insert(old, new_row);
                    self.scoped_envs.insert(old, new_row);
                    return new_row;
                }
            }
            return old;
        };
        if let Some(target) = crate::layout::view_target(&self.module.types[old.index()]) {
            let target = self.ty(TypeId(target.0));
            let row = crate::layout::view_row(&mut self.module.types, self.rows, TypeRef(target.0));
            self.types.insert(old, TypeId(row.0));
            return TypeId(row.0);
        }
        let mut shape = hirsel_core_layout::Shape::clone(&self.module.types[old.index()]);
        shape.name = recipe.name.render(&self.names);
        let (row, added) =
            crate::layout::intern_shape(&mut self.module.types, self.rows, shape.clone());
        let row = TypeId(row.0);
        self.types.insert(old, row);
        if !added {
            return row;
        }
        self.substitute_shape_fields(old, row, &mut shape);
        if let Carried::Value(Ty::Ptr(pt)) = &mut shape.carried {
            *pt = self.pt(*pt);
        }
        // Compute word_carriage before resolving hooks (`codec`, `key_codec`,
        // `clone`, `finalizer`) so any hook signature or `Codec[T]` descriptor
        // built for `row` sees its final scalar carriage (FORM #78).
        self.module.types[row.index()] = hirsel_core_layout::Row::new(shape.clone());
        crate::layout::word_carriage(&mut self.module.types, row.index());
        shape.carried = self.module.types[row.index()].carried;
        // A generic row's finalizer, clone body and codec maker are the instances at
        // the substituted arguments.
        shape.finalizer = shape
            .finalizer
            .map(|f| FuncRef(self.function(FuncId(f.0)).0));
        shape.clone = shape.clone.map(|f| FuncRef(self.function(FuncId(f.0)).0));
        shape.codec = shape.codec.map(|f| FuncRef(self.function(FuncId(f.0)).0));
        if shape.codec.is_none()
            && let Some(recipe) = self.codecs.get(&old).cloned()
        {
            shape.codec = self.codec(recipe).map(|f| FuncRef(f.0));
        }
        shape.key_codec = shape
            .key_codec
            .map(|f| FuncRef(self.function(FuncId(f.0)).0));
        if shape.key_codec.is_none()
            && let Some((of, rows)) = self.key_codecs.get(&old).cloned()
        {
            shape.key_codec = self
                .composite_codec(&of, rows, ordered_codec::available)
                .map(|f| FuncRef(f.0));
        }
        self.module.types[row.index()] = hirsel_core_layout::Row::new(shape);
        row
    }
    fn codec(&mut self, recipe: CodecRecipe) -> Option<FuncId> {
        let available = |module: &Module, ty: TypeId| {
            let shape = &module.types[ty.index()];
            shape.codec.is_some() || builtin_codec_bound(&shape.name)
        };
        match recipe {
            CodecRecipe::Structural {
                definition,
                arguments,
                signature,
                dictionaries,
            } => {
                let arguments = arguments
                    .into_iter()
                    .map(|a| self.ty(a))
                    .collect::<Vec<_>>();
                if !arguments.iter().all(|&a| available(self.module, a)) {
                    return None;
                }
                let mut dictionaries: Vec<String> =
                    dictionaries.iter().map(|d| d.render(&self.names)).collect();
                let (mut definition, mut arguments) = (definition, arguments);
                // A List reaching u8 by substitution takes the one byte-list codec,
                // as a closed List[u8] does (`StructuralCodecs::maker`).
                if definition.0.name == crate::STRUCTURAL_CODECS[0].1
                    && let [element] = arguments[..]
                    && self.module.types[element.index()].name == "u8"
                {
                    definition.item_mut().name = crate::BYTES_CODEC.into();
                    arguments.clear();
                    dictionaries.clear();
                }
                let key = InstanceKey {
                    definition,
                    arguments,
                    dictionaries,
                };
                if let Some(f) = self
                    .module
                    .functions
                    .iter()
                    .position(|f| self.module.instances[f.instance.index()] == key)
                {
                    return Some(FuncId(f as u32));
                }
                let signature = self.signature(signature);
                let instance = InstanceId(self.module.instances.len() as u32);
                self.module.instances.push(key);
                let f = FuncId(self.module.functions.len() as u32);
                self.module.functions.push(Function {
                    versioned: false,
                    cold: false,
                    pack_export: false,
                    instance,
                    signature,
                    body: None,
                });
                Some(f)
            }
            CodecRecipe::Tuple { of, rows } => self.composite_codec(&of, rows, available),
        }
    }

    /// The template field `ty` at the instance's arguments, written as a source row
    /// writes it (FORM #109): a row held inline whose type a holder writes otherwise
    /// (a parameter's scalar, list, box, region value, ..) becomes its `held` field,
    /// without the locator in a compact context (`compact`: a compact row's own
    /// fields, or a span's elements), so one name is one closure.
    fn field(&mut self, ty: &FieldTy, compact: bool) -> FieldTy {
        let row = |id: &TypeRef, s: &mut Self| TypeRef(s.ty(TypeId(id.0)).0);
        match ty {
            FieldTy::Inline(id) => {
                let id = row(id, self);
                match self.module.types[id.index()].held.clone() {
                    Some(FieldTy::Locator(x)) if compact => *x,
                    Some(FieldTy::RegionRef(x)) if compact => FieldTy::Inline(x),
                    Some(held) => held,
                    None => FieldTy::Inline(id),
                }
            }
            FieldTy::Box(id) => FieldTy::Box(row(id, self)),
            FieldTy::Rc(id) => FieldTy::Rc(row(id, self)),
            FieldTy::Arc(id) => FieldTy::Arc(row(id, self)),
            FieldTy::Shared(id) => FieldTy::Shared(row(id, self)),
            FieldTy::RegionRef(id) => FieldTy::RegionRef(row(id, self)),
            FieldTy::Link(id) => FieldTy::Link(row(id, self)),
            FieldTy::Seq(x) => FieldTy::Seq(Box::new(self.field(x, false))),
            FieldTy::Columns(x) => FieldTy::Columns(Box::new(self.field(x, false))),
            FieldTy::Array(x, n) => FieldTy::Array(Box::new(self.field(x, false)), *n),
            FieldTy::Map(k, v) => FieldTy::Map(
                Box::new(self.field(k, false)),
                Box::new(self.field(v, false)),
            ),
            FieldTy::View(x) => crate::layout::view_field(self.field(x, compact)),
            FieldTy::Locator(x) => FieldTy::Locator(Box::new(self.field(x, compact))),
            FieldTy::FixedSpan(x) => FieldTy::FixedSpan(Box::new(self.field(x, true))),
            FieldTy::SeqSpan(x) => FieldTy::SeqSpan(Box::new(self.field(x, true))),
            FieldTy::IndexedSpan(x) => FieldTy::IndexedSpan(Box::new(self.field(x, true))),
            FieldTy::Fn(s) => FieldTy::Fn(hirsel_core_layout::SigRef(self.signature(SigId(s.0)).0)),
            FieldTy::OwnFn(s) => {
                FieldTy::OwnFn(hirsel_core_layout::SigRef(self.signature(SigId(s.0)).0))
            }
            FieldTy::ScopedFn(s) => {
                FieldTy::ScopedFn(hirsel_core_layout::SigRef(self.signature(SigId(s.0)).0))
            }
            FieldTy::Code(s) => FieldTy::Code(self.code_sig_ref(*s)),
            FieldTy::CodeSlot(s) => FieldTy::CodeSlot(self.code_sig_ref(*s)),
            FieldTy::Descriptor(s) => FieldTy::Descriptor(self.descriptor_sig_ref(*s)),
            FieldTy::Ptr(pt) => FieldTy::Ptr(self.pt(*pt)),
            other => other.clone(),
        }
    }

    fn descriptor_sig_ref(
        &mut self,
        old: hirsel_core_layout::SigRef,
    ) -> hirsel_core_layout::SigRef {
        let old_id = SigId(old.0);
        if let Some(&crate::layout::ParamSigKind::Callable(param_row)) =
            self.code_param_sigs.get(&old_id)
        {
            let concrete_f = self.ty(param_row);
            if let Some(FieldTy::Fn(g)) = self.module.types[concrete_f.index()].held.clone() {
                return g;
            }
        }
        hirsel_core_layout::SigRef(self.signature(old_id).0)
    }

    fn scalar_row(&mut self, ty: Ty) -> TypeId {
        let (name, field) = match ty {
            Ty::Scalar(s) => (s.name().to_string(), FieldTy::Scalar(s)),
            Ty::Vector(v) => (
                format!("core@1/simd/Vec[{}, {}]", v.lane().name(), v.lanes()),
                FieldTy::Vector(v),
            ),
            Ty::Ptr(pt) => match self.module.pointees[pt.index()] {
                Pointee::Function(g) => (
                    format!("fn#{}", g.0),
                    FieldTy::Fn(hirsel_core_layout::SigRef(g.0)),
                ),
                Pointee::Descriptor(g) => (
                    format!("descriptor#{}", g.0),
                    FieldTy::Descriptor(hirsel_core_layout::SigRef(g.0)),
                ),
                _ => unreachable!("pack export result is never a bare pointer"),
            },
        };
        if let Some(&r) = self.rows.get(&name) {
            return TypeId(r.0);
        }
        let shape = hirsel_core_layout::Shape {
            presentation: Default::default(),
            name,
            repr: LRepr::Own,
            carried: Carried::Value(ty),
            body: ShapeBody::Record(vec![hirsel_core_layout::Field {
                name: "0".into(),
                ty: field.clone(),
            }]),
            finalizer: None,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: true,
            held: Some(field),
        };
        let (r, _) = crate::layout::intern_shape(&mut self.module.types, self.rows, shape);
        TypeId(r.0)
    }

    fn code_sig_ref(&mut self, old: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
        let old_id = SigId(old.0);
        if let Some(&crate::layout::ParamSigKind::Pack(param_row)) =
            self.code_param_sigs.get(&old_id)
        {
            let concrete_f = self.ty(param_row);
            if let Some(FieldTy::Fn(g)) = self.module.types[concrete_f.index()].held.clone() {
                let gsig = self.module.signatures[g.0 as usize].clone();
                let mut params = Vec::with_capacity(gsig.params.len().saturating_sub(1));
                for param in gsig.params.into_iter().skip(1) {
                    match param {
                        Param::Address {
                            place: PlaceTy::Value(v @ Ty::Vector(_)),
                            loan,
                        } if loan != Loan::Mut => params.push(Param::Value(v)),
                        other => params.push(other),
                    }
                }
                let dest = if let Some(d) = gsig.dest {
                    if matches!(self.module.types[d.index()].carried, Carried::Nothing) {
                        None
                    } else {
                        Some(d)
                    }
                } else if let Some(&t) = gsig.results.first() {
                    Some(self.scalar_row(t))
                } else {
                    None
                };
                let mut adapter = Signature::new(params, vec![], dest);
                adapter.never = gsig.never;
                let id = match self.module.signatures.iter().position(|s| *s == adapter) {
                    Some(i) => SigId(i as u32),
                    None => {
                        let i = SigId(self.module.signatures.len() as u32);
                        self.module.signatures.push(adapter);
                        i
                    }
                };
                return hirsel_core_layout::SigRef(id.0);
            }
        }
        let id = self.signature(old_id);
        if let Some(d) = self.module.signatures[id.index()].dest
            && matches!(self.module.types[d.index()].carried, Carried::Nothing)
        {
            let mut sig = self.module.signatures[id.index()].clone();
            sig.dest = None;
            let id = match self.module.signatures.iter().position(|s| *s == sig) {
                Some(i) => SigId(i as u32),
                None => {
                    let i = SigId(self.module.signatures.len() as u32);
                    self.module.signatures.push(sig);
                    i
                }
            };
            return hirsel_core_layout::SigRef(id.0);
        }
        hirsel_core_layout::SigRef(id.0)
    }

    fn place(&mut self, ty: &mut PlaceTy) {
        match ty {
            PlaceTy::Declared(id) => *id = self.ty(*id),
            PlaceTy::Value(v) => self.ty_val(v),
        }
    }
    fn call_key(&mut self, mut key: InstanceKey, call: &GenericCall) -> InstanceKey {
        for ty in &mut key.arguments {
            *ty = self.ty(*ty);
        }
        key.dictionaries = call
            .dictionaries
            .iter()
            .map(|name| name.render(&self.names))
            .collect();
        key
    }
    fn function(&mut self, old: FuncId) -> FuncId {
        if let Some(&id) = self.functions.get(&old) {
            return id;
        }
        let function = self.module.functions[old.index()].clone();
        let key = self.module.instances[function.instance.index()].clone();
        if let Some(template) = self.nested.get(&old) {
            let key = if let Some(raw) = template.descriptor_adapter {
                self.descriptor_adapter_key(raw, function.pack_export)
            } else {
                InstanceKey {
                    definition: key.definition.clone(),
                    arguments: self.arguments.to_vec(),
                    dictionaries: vec![],
                }
            };
            if let Some(i) = self
                .module
                .functions
                .iter()
                .position(|f| self.module.instances[f.instance.index()] == key)
            {
                let row = FuncId(i as u32);
                self.functions.insert(old, row);
                return row;
            }
            let instance = InstanceId(self.module.instances.len() as u32);
            self.module.instances.push(key);
            let row = FuncId(self.module.functions.len() as u32);
            self.module.functions.push(Function {
                versioned: function.versioned,
                cold: function.cold,
                pack_export: function.pack_export,
                instance,
                signature: function.signature,
                body: None,
            });
            self.functions.insert(old, row);
            if let Err(error) = fill(
                self.module,
                self.rows,
                old,
                row,
                template,
                self.arguments,
                self.scoped_envs,
            ) {
                self.error = Some(error);
            }
            return row;
        }
        let Some(call) = self.call_names.get(&old) else {
            return old;
        };
        let mut key = self.call_key(key, call);
        match call.operation {
            Some(CallOperation::OrderedSort) => dispatch::sort_ordered(self.module, &mut key),
            Some(CallOperation::Key(op, ty)) => {
                self.signature(function.signature);
                let ty = self.ty(ty);
                if !key_glue::inline_scalar(self.module, ty, op) {
                    let row = key_glue::glue_row(self.module, ty, op);
                    self.functions.insert(old, row);
                    return row;
                }
            }
            Some(operation @ (CallOperation::CodecOf(ty) | CallOperation::KeyCodecOf(ty))) => {
                let signature = self.signature(function.signature);
                let ty = self.ty(ty);
                let maker = match operation {
                    CallOperation::KeyCodecOf(_) => ordered_codec::maker,
                    _ => codec_maker,
                };
                return match maker(self.module, &key.definition, ty, signature) {
                    Ok(row) => {
                        self.functions.insert(old, row);
                        row
                    }
                    Err(error) => {
                        self.error = Some(error);
                        old
                    }
                };
            }
            None => {}
        }
        if let Some(id) = self
            .module
            .functions
            .iter()
            .position(|f| self.module.instances[f.instance.index()] == key)
        {
            let id = FuncId(id as u32);
            self.functions.insert(old, id);
            return id;
        }
        let signature = self.signature(function.signature);
        let instance = InstanceId(self.module.instances.len() as u32);
        self.module.instances.push(key);
        let id = FuncId(self.module.functions.len() as u32);
        self.module.functions.push(Function {
            versioned: false,
            cold: false,
            pack_export: false,
            instance,
            signature,
            body: None,
        });
        self.functions.insert(old, id);
        id
    }
}

fn fill(
    module: &mut Module,
    rows: &mut Names,
    source: FuncId,
    target: FuncId,
    template: &GenericTemplate,
    arguments: &[TypeId],
    scoped_envs: &mut HashMap<TypeId, TypeId>,
) -> Result<(), String> {
    let mut body = module.functions[source.index()]
        .body
        .as_ref()
        .ok_or("generic source body is incomplete")?
        .clone();
    let names = arguments
        .iter()
        .map(|ty| module.types[ty.index()].name.clone())
        .collect();
    let mut s = Substitution {
        module,
        rows,
        parameters: &template.parameters,
        arguments,
        names,
        type_names: &template.types,
        call_names: &template.calls,
        nested: &template.nested,
        owner: target,
        codecs: &template.codecs,
        key_codecs: &template.key_codecs,
        error: None,
        types: HashMap::default(),
        scoped_envs,
        functions: [(source, target)].into_iter().collect(),
        signatures: HashMap::default(),
        pointees: HashMap::default(),
        signature_abis: &template.signatures,
        code_param_sigs: &template.code_param_sigs,
        plans: HashMap::default(),
    };
    let old_signature = s.module.functions[source.index()].signature;
    let signature = s.signature(old_signature);
    s.module.functions[target.index()].signature = signature;
    let mut matches = template.matches.clone();
    for arms in &mut matches {
        arms.substitute(|ty| s.ty(ty));
    }
    patterns::erase_arms(&s.module.types, &mut body, &matches);
    for v in &mut body.values {
        s.ty_val(v);
    }
    for ty in &mut body.slots {
        s.place(ty);
    }
    for address in &mut body.addresses {
        s.place(&mut address.ty);
    }
    let mut old_calls = Vec::with_capacity(body.calls.len());
    for call in &mut body.calls {
        if let Callee::Runtime(op) = &mut call.callee {
            op.map_types(|ty| s.ty(ty));
            let id = s.raw_signature(call.signature);
            call.signature = id;
            old_calls.push(scalar_abi::CallPlan::fixed(s.module, id));
        } else {
            let old = call.signature;
            if let Callee::Direct(f) = call.callee {
                call.callee = Callee::Direct(s.function(f));
            }
            call.signature = s.signature(old);
            old_calls.push(scalar_abi::CallPlan {
                signature: old,
                conversion: s.plans[&old].clone(),
            });
        }
    }
    for inst in &mut body.insts {
        match inst {
            Inst::Carrier {
                kind: hirsel_core_ir::CarrierKind::Static { .. },
                ..
            }
            | Inst::Const { .. } => s.type_text(inst, template)?,
            Inst::LayoutConst { query, .. } => {
                struct MapQuery<'a, 'b>(&'a mut Substitution<'b>);
                impl hirsel_core_layout::RefMap for MapQuery<'_, '_> {
                    fn ty(&mut self, t: TypeRef) -> TypeRef {
                        TypeRef(self.0.ty(TypeId(t.0)).0)
                    }
                    fn sig(&mut self, s: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
                        hirsel_core_layout::SigRef(self.0.signature(SigId(s.0)).0)
                    }
                    fn pointee(
                        &mut self,
                        pt: hirsel_core_layout::PtRef,
                    ) -> hirsel_core_layout::PtRef {
                        self.0.pt(pt)
                    }
                }
                query.map_refs(&mut MapQuery(&mut s));
            }
            Inst::FunctionRef { function, .. } => *function = s.function(*function),
            Inst::DescriptorRef { .. } => s.descriptor_ref(inst, template)?,
            Inst::Drop { ty, .. } | Inst::Release { ty, .. } | Inst::CompactWidth { ty, .. } => {
                *ty = s.ty(*ty)
            }
            Inst::Mark { ty, .. } | Inst::Unmark { ty, .. } => s.place(ty),
            _ => {}
        }
    }
    for root in &mut body.compact_roots {
        root.ty = s.ty(root.ty);
    }
    let sizes = template
        .copies
        .iter()
        .map(|copy| (copy.value, (s.ty(copy.ty), copy.logical)))
        .collect::<HashMap<_, _>>();
    let allocations = template
        .allocations
        .iter()
        .map(|a| (a.result, s.ty(a.ty)))
        .collect::<HashMap<_, _>>();
    let recipes = hirsel_core_layout::compute(&s.module.types)
        .map_err(|e| format!("instance layout: {e:?}"))?;
    // A constructor allocates its block, rather than its carried holder. Its
    // requested charge is also returned by the Capacity handback on refusal.
    let mut allocation_constants = HashMap::default();
    for inst in &mut body.insts {
        let Inst::Alloc {
            result,
            charge,
            align,
            kind,
            overflow,
            ..
        } = inst
        else {
            continue;
        };
        // The alloc names its owning edge; its cleanup class is derived from the
        // instance's recipes wherever it is needed, so only the edge is remapped.
        match kind {
            AllocKind::Own { edge } => *edge = std::sync::Arc::new(s.field(edge, false)),
            AllocKind::Environment { ty } => {
                let FieldTy::Inline(row) = s.field(&FieldTy::Inline(*ty), false) else {
                    unreachable!("an inline row remaps to an inline row")
                };
                *ty = row;
                // The template's literal charge used the symbolic capture widths.
                // Admission and cleanup must both use the closed capture layout.
                let captures = recipes[row.index()]
                    .logical_size
                    .ok_or("a closure environment requires a logical capture size")?;
                let amount = hirsel_core_layout::charge::closure_env(captures)
                    .ok_or("a closure environment charge exceeds u64")?;
                allocation_constants.insert(*charge, amount);
            }
            _ => {}
        }
        let Some(&ty) = allocations.get(result) else {
            continue;
        };
        let recipe = &recipes[ty.index()];
        let Layout::Fixed(fixed) = &recipe.layout else {
            return Err("a generic constructor requires a fixed block layout".into());
        };
        let logical = recipe
            .logical_size
            .ok_or("a generic constructor requires a logical block size")?;
        let amount = match kind {
            AllocKind::Resource { grant, ty: row } => {
                *grant = s.module.types[ty.index()].grant;
                *row = TypeRef(ty.0);
                hirsel_core_layout::charge::resource(logical, *grant)
            }
            AllocKind::Region => logical.checked_add(7).map(|n| n & !7),
            _ => unreachable!("only typed resource and region constructors use block relocation"),
        };
        allocation_constants.insert(*charge, amount.unwrap_or(u64::MAX));
        allocation_constants.insert(overflow.unwrap(), u64::from(amount.is_none()));
        // The closed charge is known here. Keep only a true overflow operand;
        // an admitted resource uses its resource allocation and cause cell.
        if amount.is_some() {
            *overflow = None;
        }
        *align = fixed.align;
    }
    for inst in &mut body.insts {
        if let Inst::Const { result, bits } = inst {
            if let Some(value) = allocation_constants.get(result) {
                *bits = *value;
            }
            let Some(&(ty, logical)) = sizes.get(result) else {
                continue;
            };
            *bits = held_size(
                s.module.types[ty.index()].repr,
                &recipes[ty.index()],
                logical,
            )?;
        }
    }
    if let Some(error) = s.error {
        return Err(error);
    }
    scalar_abi::rewrite(
        s.module,
        &recipes,
        &mut body,
        old_signature,
        &s.plans[&old_signature],
        &old_calls,
        &template.numeric_sites,
    )?;
    let target_sig = s.module.functions[target.index()].signature;
    s.module.functions[target.index()].versioned = s.module.functions[source.index()].versioned
        || s.module.signatures[target_sig.index()].has_vectors()
        || body.values.iter().any(|t| matches!(t, Ty::Vector(_)));
    s.module.functions[target.index()].cold = s.module.functions[source.index()].cold;
    s.module.functions[target.index()].body = Some(body);
    Ok(())
}

#[cfg(test)]
mod tests;
