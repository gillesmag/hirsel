//! SEM-11 has one source identity and, on x86-64, one body per psABI level.
use super::*;
use hirsel_core_layout::isa::{Level, X86_64_LEVELS};

pub(crate) struct Program {
    versioned: BTreeSet<hirsel_core_ids::ContentHash>,
    baseline: BTreeSet<hirsel_core_ids::ContentHash>,
}

impl Program {
    pub(super) fn is_empty(&self) -> bool {
        self.versioned.is_empty()
    }

    pub(super) fn includes(&self, module: &Module, id: FuncId) -> bool {
        let function = &module.functions[id.index()];
        !function.pack_export
            && (function.versioned || self.versioned.contains(&module.code_identity(id)))
            && (self.baseline.is_empty()
                || !self
                    .baseline
                    .contains(&module.identity(function.instance).digest()))
    }
}

#[cfg(hirsel_lazy_core)]
pub(super) fn program(modules: &[&Module]) -> Program {
    use std::collections::HashMap;

    let bodies = modules.iter().flat_map(|&module| {
        module
            .functions
            .iter()
            .enumerate()
            .filter_map(move |(i, f)| {
                Some((module, FuncId(i as u32), f.body.as_ref()?)).filter(|_| f.versioned)
            })
    });
    let versioned = bodies
        .clone()
        .map(|(module, id, _)| module.code_identity(id))
        .collect();
    let identity = |module: &Module, id: FuncId| {
        module
            .identity(module.functions[id.index()].instance)
            .digest()
    };
    let mut float_bodies: Vec<_> = bodies
        .clone()
        .filter(|(_, _, body)| {
            body.values
                .iter()
                .any(|t| matches!(t, Ty::Vector(v) if !v.is_integer()))
        })
        .map(|(module, id, _)| identity(module, id))
        .collect();
    let mut baseline = BTreeSet::new();
    if !float_bodies.is_empty() {
        let mut vector_calls = HashMap::<_, Vec<_>>::new();
        for (module, id, body) in bodies {
            let id = identity(module, id);
            for call in &body.calls {
                if let Callee::Direct(callee) = call.callee
                    && module.signatures[call.signature.index()].has_vectors()
                {
                    let callee = identity(module, callee);
                    vector_calls.entry(id).or_default().push(callee);
                    vector_calls.entry(callee).or_default().push(id);
                }
            }
        }
        // Float packets use baseline code in this release. Vector-bearing
        // calls need the same register convention at both ends.
        while let Some(id) = float_bodies.pop() {
            if baseline.insert(id) {
                float_bodies.extend(vector_calls.get(&id).into_iter().flatten().copied());
            }
        }
    }
    Program {
        versioned,
        baseline,
    }
}

pub(super) fn symbol(name: &str, level: Level) -> String {
    format!("{name}.isa{}", level.number)
}

pub(super) fn stub_attrs(linkage: Linkage) -> FnAttrs {
    FnAttrs {
        linkage,
        inline: Inline::Never,
        ..FnAttrs::default()
    }
}

pub(super) fn stub(
    sink: &mut dyn Sink,
    name: &str,
    signature: &FnSig,
    locals: &[Local],
    linkage: Linkage,
    suffix: &str,
) {
    let full_name = format!("{name}{suffix}");
    sink.begin_function(&full_name, signature, locals, &stub_attrs(linkage));
    let args: Vec<_> = locals.iter().copied().map(Value::from).collect();
    let active = Local::Named("isa.level");
    sink.instruction(
        Some(active),
        Operation::Load(
            &Type::I8,
            &Value::global("hirsel_core_isa_level"),
            &Memory {
                align: 1,
                ordering: Some(sink::Ordering::Monotonic),
                ..Memory::default()
            },
        ),
        None,
    );
    let choices: Vec<_> = X86_64_LEVELS
        .iter()
        .map(|level| {
            (
                i128::from(level.number),
                Label::new("isa", usize::from(level.number)),
            )
        })
        .collect();
    sink.instruction(
        None,
        Operation::Switch(&Type::I8, &active.into(), choices[0].1, &choices[1..]),
        None,
    );
    for (level, &(_, label)) in X86_64_LEVELS.iter().zip(&choices) {
        sink.block(label);
        let mut callee = symbol(name, *level);
        callee.push_str(suffix);
        let callee = Value::global(callee);
        let result = Local::Temp(usize::from(level.number));
        let attrs = CallAttrs {
            tail: true,
            inline: Inline::Never,
            ..CallAttrs::default()
        };
        let returns = !signature.result.is_void();
        sink.instruction(
            returns.then_some(result),
            Operation::Call(signature, &callee, &args, &attrs),
            None,
        );
        sink.instruction(
            None,
            Operation::Return(returns.then_some((&signature.result, &result.into()))),
            None,
        );
    }
    sink.end_function();
}
