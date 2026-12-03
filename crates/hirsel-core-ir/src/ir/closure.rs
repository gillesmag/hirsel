//! A module row's closure: the rows a type reaches.
use super::*;

/// A hook of a closure row: its definition and dictionaries, each type argument as a
/// closure position, and its signature with every declared row and `dest` as a
/// position.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ClosureHook {
    pub definition: DefPath,
    pub dictionaries: Vec<String>,
    pub arguments: Vec<u32>,
    pub signature: Signature,
}

/// A row of a [`Closure`]: the shape with every row it names replaced by that row's
/// closure position and its hooks unset, and its finalizer, clone body and codec maker
/// as hooks.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ClosureRow {
    pub shape: Shape,
    pub hooks: [Option<ClosureHook>; 4],
}

/// The rows a root row reaches, independent of any module's numbering: positions are
/// first-visit order from the root (position 0), over fields, then `held`, then hook
/// type arguments, then hook signature rows. Two rows of two modules are one type
/// exactly when their closures are equal; `hash` names it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Closure {
    pub rows: Vec<ClosureRow>,
    pub hash: ContentHash,
}
impl Closure {
    /// The closure of `rows`, hashed over their encoding (the encoding the store
    /// hashes IR with).
    pub fn new(rows: Vec<ClosureRow>) -> Self {
        let hash = crate::normal::closure_hash(&rows);
        Self { rows, hash }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ClosureKind {
    Full,
    Abi,
}

impl ClosureKind {
    pub(crate) fn hooks(self, shape: &Shape) -> [Option<FuncRef>; 4] {
        let full = matches!(self, Self::Full);
        [
            shape.finalizer,
            shape.clone,
            shape.codec.filter(|_| full),
            shape.key_codec.filter(|_| full),
        ]
    }
}

/// First-visit numbering shared by the materialized closure and its wire projection.
pub(crate) struct ClosureOrder {
    pub(crate) rows: Vec<TypeId>,
    numbers: HashMap<u32, u32>,
}

impl ClosureOrder {
    pub(crate) fn number(&self, ty: u32) -> u32 {
        self.numbers[&ty]
    }

    pub(crate) fn build(
        module: &Module,
        root: TypeId,
        kind: ClosureKind,
        budget: &Debit<'_>,
    ) -> DecodeResult<Self> {
        let mut order = Self {
            rows: Vec::new(),
            numbers: HashMap::new(),
        };
        let mut pending = Vec::new();
        let mut table_bytes = 0;
        let mut visit =
            |id: TypeId, order: &mut Self, pending: &mut Vec<TypeId>| -> DecodeResult<()> {
                if order.numbers.contains_key(&id.0) {
                    return Ok(());
                }
                if order.numbers.len() == order.numbers.capacity() {
                    let bytes = order.numbers.capacity().max(4).saturating_mul(32);
                    budget.regrow(table_bytes, bytes, || order.numbers.try_reserve(1).is_ok())?;
                    table_bytes = bytes;
                }
                budget.reserve(&mut order.rows, 1)?;
                budget.reserve(pending, 1)?;
                order.numbers.insert(id.0, order.rows.len() as u32);
                order.rows.push(id);
                pending.push(id);
                Ok(())
            };
        visit(root, &mut order, &mut pending)?;
        while let Some(ty) = pending.pop() {
            budget.check()?;
            let shape = &module.types[ty.index()];
            let mut result = Ok(());
            shape.for_each_ref(&mut |r| {
                if result.is_ok() {
                    result = visit(TypeId(r.0), &mut order, &mut pending);
                }
            });
            result?;
            for hook in kind.hooks(shape).into_iter().flatten() {
                let f = &module.functions[hook.0 as usize];
                let key = &module.instances[f.instance.index()];
                let signature = &module.signatures[f.signature.index()];
                for &argument in &key.arguments {
                    visit(argument, &mut order, &mut pending)?;
                }
                for param in &signature.params {
                    if let Param::Address {
                        place: PlaceTy::Declared(ty),
                        ..
                    } = param
                    {
                        visit(*ty, &mut order, &mut pending)?;
                    }
                }
                if let Some(ty) = signature.dest {
                    visit(ty, &mut order, &mut pending)?;
                }
            }
        }
        Ok(order)
    }
}

impl Module {
    /// The closure of row `root` ([`Closure`]).
    pub fn closure(&self, root: TypeId) -> Closure {
        let order = ClosureOrder::build(self, root, ClosureKind::Full, &Debit::unlimited())
            .expect("unmetered closure");
        let hook = |f: FuncRef| {
            let f = &self.functions[f.0 as usize];
            let key = &self.instances[f.instance.index()];
            let mut signature = self.signatures[f.signature.index()].clone();
            for param in &mut signature.params {
                if let Param::Address {
                    place: PlaceTy::Declared(ty),
                    ..
                } = param
                {
                    ty.0 = order.number(ty.0);
                }
            }
            if let Some(ty) = &mut signature.dest {
                ty.0 = order.number(ty.0);
            }
            ClosureHook {
                definition: key.definition.clone(),
                dictionaries: key.dictionaries.clone(),
                arguments: key
                    .arguments
                    .iter()
                    .map(|arg| order.number(arg.0))
                    .collect(),
                signature,
            }
        };
        let rows = order
            .rows
            .iter()
            .map(|ty| {
                let mut shape = Shape::clone(&self.types[ty.index()]);
                shape.map_refs(&mut |r| TypeRef(order.number(r.0)));
                let hooks = [
                    shape.finalizer.take(),
                    shape.clone.take(),
                    shape.codec.take(),
                    shape.key_codec.take(),
                ]
                .map(|f| f.map(hook));
                ClosureRow { shape, hooks }
            })
            .collect();
        Closure::new(rows)
    }
}
