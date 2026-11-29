//! SEM-11 has one source identity and, on x86-64, one body per psABI level.
use super::*;
use hirsel_core_layout::isa::{Level, X86_64_LEVELS};

pub(crate) struct Program {
    versioned: BTreeSet<hirsel_core_ids::ContentHash>,
}

impl Program {
    pub(super) fn is_empty(&self) -> bool {
        self.versioned.is_empty()
    }

    pub(super) fn includes(&self, module: &Module, id: FuncId) -> bool {
        let function = &module.functions[id.index()];
        !function.pack_export
            && (function.versioned || self.versioned.contains(&module.code_identity(id)))
    }
}

#[cfg(hirsel_lazy_core)]
pub(super) fn program(modules: &[&Module]) -> Program {
    let versioned = modules
        .iter()
        .flat_map(|&module| {
            module
                .functions
                .iter()
                .enumerate()
                .filter(|(_, f)| f.versioned && f.body.is_some())
                .map(move |(i, _)| module.code_identity(FuncId(i as u32)))
        })
        .collect();
    Program { versioned }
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
            &Value::global(hirsel_core_isa_level.name()),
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
