//! FFI-11 static import bindings: one walk over the binary's imports in order.
use hirsel_core_layout::abi_layout::contained_v3::Lane;
use std::collections::BTreeSet;
use wasmparser::{FuncType, Import, TypeRef, ValType};

/// The scalar signature of a bound target: its lanes after the guest memory,
/// and its result, `None` for `()` (FFI-12).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lanes {
    pub params: Vec<Lane>,
    pub result: Option<Lane>,
}

impl Lanes {
    fn core(&self) -> (Vec<ValType>, Vec<ValType>) {
        (
            self.params.iter().map(|&lane| core(lane)).collect(),
            self.result.map(core).into_iter().collect(),
        )
    }

    fn spelling(&self) -> String {
        let params = self.params.iter().map(|lane| lane.name());
        let result = self.result.map_or("()", Lane::name);
        format!("({}) -> {result}", params.collect::<Vec<_>>().join(", "))
    }
}

/// One row of a module's import table, in binary order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportRow<T> {
    pub namespace: String,
    pub field: String,
    pub lanes: Lanes,
    pub target: T,
}

/// The package side of FFI-11's walk. The driver answers from the checked
/// program; recipe admission answers from the recorded table.
pub trait Bindings {
    type Target;
    /// Whether the package maps this namespace.
    fn bound(&self, namespace: &str) -> bool;
    /// The public function that `field` names in the namespace's module, or the
    /// reason there is none: missing, private or of an unsupported shape.
    fn resolve(&mut self, namespace: &str, field: &str) -> Result<(Lanes, Self::Target), String>;
    /// The forbidden dependency of a bound target's checked body, if any.
    fn check(&mut self, target: &Self::Target) -> Result<(), String>;
    /// The mapped namespaces, in byte order.
    fn namespaces(&self) -> Vec<String>;
}

pub(super) fn walk<B: Bindings>(
    module: &str,
    pin: &str,
    imports: &[Import<'_>],
    function_type: impl Fn(u32) -> FuncType,
    bindings: &mut B,
) -> Result<Vec<ImportRow<B::Target>>, String> {
    let mut seen = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut rows = Vec::with_capacity(imports.len());
    for (ordinal, import) in imports.iter().enumerate() {
        let refuse = |reason: String| {
            format!(
                "{module} imports ({:?}, {:?}): {reason} (import {ordinal} of sha256 {pin})",
                import.module, import.name,
            )
        };
        let TypeRef::Func(index) = import.ty else {
            return Err(refuse("not a function".into()));
        };
        if !seen.insert((import.module, import.name)) {
            return Err(refuse("the pair is imported twice".into()));
        }
        let ty = function_type(index);
        if ty.results().len() > 1
            || !ty.params().iter().chain(ty.results()).all(|value| {
                matches!(
                    value,
                    ValType::I32 | ValType::I64 | ValType::F32 | ValType::F64
                )
            })
        {
            return Err(refuse(format!(
                "unsupported lanes in {}",
                super::admission::signature(ty.params(), ty.results())
            )));
        }
        if !bindings.bound(import.module) {
            return Err(refuse("the namespace is not bound".into()));
        }
        used.insert(import.module);
        let (lanes, target) = bindings
            .resolve(import.module, import.name)
            .map_err(&refuse)?;
        let (params, results) = lanes.core();
        if ty.params() != params || ty.results() != results {
            return Err(refuse(format!(
                "the binding expects {} as {}, but the import has type {}",
                lanes.spelling(),
                super::admission::signature(&params, &results),
                super::admission::signature(ty.params(), ty.results()),
            )));
        }
        bindings.check(&target).map_err(&refuse)?;
        rows.push(ImportRow {
            namespace: import.module.to_owned(),
            field: import.name.to_owned(),
            lanes,
            target,
        });
    }
    if let Some(unused) = bindings
        .namespaces()
        .into_iter()
        .find(|namespace| !used.contains(namespace.as_str()))
    {
        return Err(format!(
            "{module} binds the namespace {unused:?}, which it does not import"
        ));
    }
    Ok(rows)
}

fn core(lane: Lane) -> ValType {
    match lane {
        Lane::I32 | Lane::U32 => ValType::I32,
        Lane::I64 | Lane::U64 => ValType::I64,
        Lane::F32 => ValType::F32,
        Lane::F64 => ValType::F64,
    }
}
