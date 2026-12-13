//! Admission and target precompilation of a pinned contained module.
use hirsel_code_admission::{
    AdmissionError,
    foreign_header::{Abi, Argument, Return},
};
use hirsel_core_contained::compile::{self, CheckedModule, Export, ValType, admit};
pub use hirsel_core_contained::compile::{Bindings, Lanes};
use hirsel_core_contained::wasmtime::Engine;
use hirsel_core_ir::release_recipe::{ContainedImports, ForeignLeaf, MemberBinding};
use hirsel_core_layout::{Arch, Scalar, Target, isa::X86_64_BASE};
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

/// FFI-15: the engine that precompiles for `target`, one per target.
fn engine(target: Target) -> Result<&'static Engine, AdmissionError> {
    static ENGINES: OnceLock<Mutex<BTreeMap<&'static str, &'static Engine>>> = OnceLock::new();
    let mut engines = ENGINES.get_or_init(Default::default).lock().unwrap();
    if let Some(engine) = engines.get(target.triple()) {
        return Ok(engine);
    }
    // SAFETY: These flags select the native backend's baseline for each target.
    let engine = unsafe {
        match target.arch() {
            Arch::X86_64 => compile::engine(target.triple(), X86_64_BASE.cranelift_features()),
            Arch::Aarch64 => compile::engine(target.triple(), []),
        }
    }
    .map_err(|error| AdmissionError::Refused(format!("FFI-15: {error}")))?;
    let engine = &*Box::leak(Box::new(engine));
    engines.insert(target.triple(), engine);
    Ok(engine)
}

pub fn supported_target(target: &str) -> Result<Target, AdmissionError> {
    let target = Target::from_triple(target)
        .ok_or_else(|| AdmissionError::Refused(format!("{target} is not a Hirsel target")))?;
    match target {
        Target::X86_64Linux | Target::Aarch64Linux | Target::Aarch64Darwin => {}
        Target::Aarch64Ios | Target::Aarch64IosSim => {
            return Err(AdmissionError::Refused(format!(
                "FFI-10: no contained foreign code for {}",
                target.triple()
            )));
        }
    }
    Ok(target)
}

/// FFI-11 against a recorded import table: the binary's imports must be the
/// table's rows, in order. The driver made the table from the checked program.
struct Recorded<'a> {
    table: &'a ContainedImports,
    next: usize,
}

impl<'a> Bindings for Recorded<'a> {
    type Target = &'a MemberBinding;

    fn bound(&self, namespace: &str) -> bool {
        self.table.rows.iter().any(|row| row.namespace == namespace)
    }

    fn resolve(&mut self, namespace: &str, field: &str) -> Result<(Lanes, Self::Target), String> {
        let row = self
            .table
            .rows
            .get(self.next)
            .filter(|row| row.namespace == namespace && row.field == field)
            .ok_or("the recorded import table has another row here")?;
        self.next += 1;
        Ok((
            Lanes {
                params: row.params.clone(),
                result: row.result,
            },
            &row.target,
        ))
    }

    fn check(&mut self, _: &Self::Target) -> Result<(), String> {
        Ok(())
    }

    fn namespaces(&self) -> Vec<String> {
        let names = self.table.rows.iter().map(|row| row.namespace.clone());
        names
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

pub fn admit_checked<'a, 'l>(
    leaf: &'l ForeignLeaf,
    pin: [u8; 32],
    path: &str,
    bytes: &'a [u8],
) -> Result<CheckedModule<'a, &'l MemberBinding>, AdmissionError> {
    let table = leaf.imports().ok_or(AdmissionError::Binding(
        "a native foreign leaf is not contained",
    ))?;
    let mut recorded = Recorded { table, next: 0 };
    let checked = admit_with(leaf, pin, path, bytes, &mut recorded)?;
    if recorded.next != table.rows.len() {
        return Err(AdmissionError::Refused(format!(
            "FFI-16: module {path} of {} has {} imports, but its recorded table has {} rows",
            leaf.module,
            recorded.next,
            table.rows.len()
        )));
    }
    Ok(checked)
}

/// FFI-11 admission of a contained leaf's module, its imports bound by
/// `bindings`: the recorded table on admission, the checked source when the
/// table is first made.
pub fn admit_with<'a, B: Bindings>(
    leaf: &ForeignLeaf,
    pin: [u8; 32],
    path: &str,
    bytes: &'a [u8],
    bindings: &mut B,
) -> Result<CheckedModule<'a, B::Target>, AdmissionError> {
    let headers = leaf
        .functions
        .iter()
        .map(|function| {
            let abi = Abi::parse(&function.header)
                .ok_or(AdmissionError::Binding("invalid foreign function header"))?;
            let symbol = format!("{}{}", leaf.symbols, function.identity.definition.0.name);
            let (params, results) = wasm_type(&abi);
            let loans = abi
                .arguments()
                .any(|argument| matches!(argument, Argument::List { .. }));
            Ok((
                symbol.clone(),
                params,
                results,
                abi.contained_line(&symbol),
                function.identity.definition.to_string(),
                loans,
            ))
        })
        .collect::<Result<Vec<_>, AdmissionError>>()?;
    let reached = headers
        .iter()
        .map(|(symbol, params, results, line, site, _)| Export {
            symbol,
            params,
            results,
            abi_line: line,
            site,
        })
        .collect::<Vec<_>>();
    let loans = headers.iter().any(|header| header.5);
    admit(
        bytes,
        pin,
        path,
        &leaf.module.to_string(),
        &leaf.symbols,
        &reached,
        loans,
        bindings,
    )
    .map_err(AdmissionError::Refused)
}

pub fn precompile<T>(
    target: Target,
    checked: &CheckedModule<'_, T>,
) -> Result<Vec<u8>, AdmissionError> {
    compile::precompile(engine(target)?, checked)
        .map_err(|error| AdmissionError::Refused(format!("FFI-15: {error}")))
}

fn wasm_type(abi: &Abi<'_>) -> (Vec<ValType>, Vec<ValType>) {
    let scalar = |s: Scalar| match s {
        Scalar::U64 | Scalar::I64 => ValType::I64,
        Scalar::F32 => ValType::F32,
        Scalar::F64 => ValType::F64,
        _ => ValType::I32,
    };
    let mut params = Vec::new();
    for argument in abi.arguments() {
        match argument {
            Argument::Scalar(s) => params.push(scalar(s)),
            Argument::List { .. } | Argument::Dir => {
                params.extend([ValType::I32, ValType::I32]);
            }
            Argument::Handle { .. } => params.push(ValType::I32),
        }
    }
    let results = match abi.result {
        Return::Unit => vec![],
        Return::Scalar(s) => vec![scalar(s)],
        Return::New(_) => vec![ValType::I32],
    };
    (params, results)
}
