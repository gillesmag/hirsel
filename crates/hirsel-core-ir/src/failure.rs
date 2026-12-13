use crate::{BinaryOp, Body, Callee, Inst, Module, RtOp, Terminator, Ty, TypeId};
use hirsel_core_layout::{FieldTy, Handle, RecipeRow, Repr};

pub fn field_drop_can_fail(ty: &FieldTy, row: &mut impl FnMut(TypeId)) -> bool {
    match ty {
        FieldTy::Inline(r)
        | FieldTy::Box(r)
        | FieldTy::Rc(r)
        | FieldTy::Arc(r)
        | FieldTy::Shared(r) => {
            row(TypeId(r.0));
            false
        }
        FieldTy::Seq(item) | FieldTy::Columns(item) => field_drop_can_fail(item, row),
        FieldTy::Array(item, n) => *n != 0 && field_drop_can_fail(item, row),
        FieldTy::Map(key, value) => {
            field_drop_can_fail(key, row) || field_drop_can_fail(value, row)
        }
        FieldTy::OwnFn(_) | FieldTy::Handle(Handle::Task | Handle::Receiver | Handle::Held) => true,
        FieldTy::Scalar(_)
        | FieldTy::Vector(_)
        | FieldTy::RegionRef(_)
        | FieldTy::Fn(_)
        | FieldTy::ScopedFn(_)
        | FieldTy::Dest
        | FieldTy::Writer
        | FieldTy::Code(_)
        | FieldTy::Ptr(_)
        | FieldTy::BorrowMut(_)
        | FieldTy::Descriptor(_)
        | FieldTy::CodeSlot(_)
        | FieldTy::View(_)
        | FieldTy::SealedBuilder(_)
        | FieldTy::Mut(_)
        | FieldTy::Handle(
            Handle::Sender
            | Handle::Latest
            | Handle::Client
            | Handle::Inbox
            | Handle::PostedPublisher
            | Handle::PostedReader
            | Handle::Capability
            | Handle::Causes
            | Handle::HostFile
            | Handle::Socket
            | Handle::Flow
            | Handle::Secret
            | Handle::Media
            | Handle::Cores,
        )
        | FieldTy::Text
        | FieldTy::FixedSpan(_)
        | FieldTy::SeqSpan(_)
        | FieldTy::IndexedSpan(_)
        | FieldTy::Link(_)
        | FieldTy::Locator(_)
        | FieldTy::FrozenBytes => false,
    }
}

pub struct Failures {
    pub may_fail: Vec<bool>,
    pub constants: Vec<Vec<Option<u64>>>,
    pub mechanical_drops: Vec<bool>,
}
impl Failures {
    pub fn new(module: &Module) -> Self {
        Self::analyze(module, Vec::new(), |_| false)
    }

    pub fn with_recipes(
        module: &Module,
        recipes: &[RecipeRow],
        extra_runtime_failure: impl Fn(RtOp) -> bool,
    ) -> Self {
        Self::analyze(
            module,
            mechanical_drops(module, recipes),
            extra_runtime_failure,
        )
    }

    pub fn call_is_infallible(&self, callee: Callee) -> bool {
        matches!(callee, Callee::Direct(f) if self.may_fail.get(f.index()) == Some(&false))
    }

    pub fn drop_is_mechanical(&self, ty: TypeId) -> bool {
        self.mechanical_drops
            .get(ty.index())
            .copied()
            .unwrap_or(false)
    }

    fn analyze(
        module: &Module,
        mechanical_drops: Vec<bool>,
        extra_runtime_failure: impl Fn(RtOp) -> bool,
    ) -> Self {
        let constants: Vec<_> = module
            .functions
            .iter()
            .map(|f| f.body.as_ref().map_or_else(Vec::new, constants))
            .collect();
        let mut may_fail = vec![false; module.functions.len()];
        let mut callers = vec![vec![]; module.functions.len()];
        let mut pending = vec![];
        for (i, function) in module.functions.iter().enumerate() {
            let Some(body) = &function.body else {
                may_fail[i] = true;
                pending.push(i);
                continue;
            };
            let injected_failure = module.store_teardown
                && crate::law::is_store_teardown_hook(
                    &module.instances[function.instance.index()].definition,
                );
            let mut fails = injected_failure
                || body
                    .terminators
                    .iter()
                    .any(|t| matches!(t, Terminator::Raise { .. } | Terminator::Propagate));
            for inst in &body.insts {
                match *inst {
                    Inst::Call { call } => match body.calls[call.index()].callee {
                        Callee::Direct(f) => callers[f.index()].push(i),
                        Callee::Indirect(_) | Callee::PackExport(_) | Callee::Closure(_) => {
                            fails = true
                        }
                        Callee::Runtime(op) => fails |= op.fails() || extra_runtime_failure(op),
                    },
                    Inst::Binary {
                        op, left, right, ..
                    } if constant_safe(
                        op,
                        body.values[left.index()],
                        constants[i][right.index()],
                    ) => {}
                    _ => fails |= inst.can_fail(body),
                }
            }
            if fails {
                may_fail[i] = true;
                pending.push(i);
            }
        }
        for (canonical, free) in module.step_free.iter().filter(|(_, s)| s.dispatch) {
            callers[canonical.index()].push(free.body.index());
            callers[free.body.index()].push(canonical.index());
        }
        while let Some(callee) = pending.pop() {
            for &caller in &callers[callee] {
                if !may_fail[caller] {
                    may_fail[caller] = true;
                    pending.push(caller);
                }
            }
        }
        Self {
            may_fail,
            constants,
            mechanical_drops,
        }
    }
}

fn mechanical_drops(module: &Module, recipes: &[RecipeRow]) -> Vec<bool> {
    let count = module.types.len();
    let mut mechanical = vec![false; count];
    let mut remaining = vec![0; count];
    let mut parents = vec![Vec::new(); count];
    let mut ready = Vec::new();
    for (index, (row, recipe)) in module.types.iter().zip(recipes).enumerate() {
        if row.repr == Repr::Resource
            || row.finalizer.is_some()
            || module.store_teardown && row.name == crate::law::STORE_DB_TYPE
        {
            continue;
        }
        let Some(drop) = &recipe.drop else {
            ready.push(index);
            continue;
        };
        if drop.finalizer.is_some() {
            continue;
        }
        let mut inline = Vec::new();
        let closed = drop.fields.iter().flatten().all(|field| {
            let mut ty = &field.ty;
            while let FieldTy::Array(elem, _) = ty {
                ty = elem;
            }
            match ty {
                FieldTy::Inline(child) => {
                    inline.push(child.index());
                    true
                }
                FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => {
                    hirsel_core_layout::terminal(&module.types, recipes, ty)
                }
                FieldTy::FrozenBytes => true,
                _ => false,
            }
        });
        if !closed {
            continue;
        }
        remaining[index] = inline.len();
        if inline.is_empty() {
            ready.push(index);
        }
        for child in inline {
            parents[child].push(index);
        }
    }
    while let Some(index) = ready.pop() {
        mechanical[index] = true;
        for &parent in &parents[index] {
            remaining[parent] -= 1;
            if remaining[parent] == 0 {
                ready.push(parent);
            }
        }
    }
    mechanical
}

pub fn constants(body: &Body) -> Vec<Option<u64>> {
    let mut values = vec![None; body.values.len()];
    for inst in &body.insts {
        if let Inst::Const { result, bits } = *inst {
            values[result.index()] = Some(bits);
        }
    }
    values
}
pub fn constant_safe(op: BinaryOp, ty: Ty, right: Option<u64>) -> bool {
    let (Some((signed, width)), Some(n)) = (ty.int(), right) else {
        return false;
    };
    let ones = u64::MAX >> (64 - width);
    match op {
        BinaryOp::Shl | BinaryOp::Shr => n < u64::from(width),
        BinaryOp::Rem => n & ones != 0,
        BinaryOp::Div => n & ones != 0 && !(signed && n & ones == ones),
        _ => false,
    }
}
