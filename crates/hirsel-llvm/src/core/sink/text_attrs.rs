use super::*;

pub(super) fn parameter(out: &mut String, p: &Parameter) {
    write!(out, "{}{}", p.ty, p.extension.text()).unwrap();
    if p.noalias {
        out.push_str(" noalias nofree");
    }
    if p.readonly {
        out.push_str(" readonly");
    }
    if p.dereferenceable != 0 {
        write!(out, " dereferenceable({})", p.dereferenceable).unwrap();
    }
    if let Some(ty) = &p.sret {
        write!(out, " sret({ty})").unwrap();
    }
    if let Some(ty) = &p.byval {
        write!(out, " byval({ty})").unwrap();
    }
    if p.align != 0 {
        write!(out, " align {}", p.align).unwrap();
    }
}
pub(super) fn function_parameter(out: &mut String, p: &Parameter) {
    parameter(out, p);
    if p.task_context {
        write!(out, " \"{TASK_CONTEXT_ATTRIBUTE}\"").unwrap();
    }
}
pub(super) fn call_attrs(out: &mut String, attrs: &CallAttrs) {
    match attrs.inline {
        Inline::Default => {}
        Inline::Always => out.push_str(" alwaysinline"),
        Inline::Never => out.push_str(" noinline"),
    }
    if attrs.cold {
        out.push_str(" cold");
    }
    if attrs.step_neutral {
        out.push_str(" \"hirsel-step-neutral\"");
    }
    if let Some(tag) = attrs.tbaa {
        write!(out, ", !tbaa !{tag}").unwrap();
    }
    scopes(out, &attrs.scopes);
}
pub(super) fn function_attrs(out: &mut String, attrs: &FnAttrs, no_jump_tables: bool) {
    match attrs.inline {
        Inline::Default => {}
        Inline::Always => out.push_str(" alwaysinline"),
        Inline::Never => out.push_str(" noinline"),
    }
    if attrs.cold {
        out.push_str(" cold");
    }
    if attrs.minsize {
        out.push_str(" minsize");
    }
    if attrs.noreturn {
        out.push_str(" noreturn");
    }
    if attrs.nounwind {
        out.push_str(" nounwind");
    }
    if attrs.argmem_read {
        out.push_str(" memory(argmem: read)");
    }
    if let Some(reg) = attrs.context_register {
        write!(out, " \"hirsel-context-register\"=\"{reg}\"").unwrap();
    }
    if attrs.map_probe {
        out.push_str(" \"hirsel-map-probe\"");
    }
    if no_jump_tables || attrs.no_jump_tables {
        out.push_str(" \"no-jump-tables\"=\"true\"");
    }
    if !attrs.carriers.is_empty() {
        write!(out, " \"hirsel-carriers\"=\"{}\"", attrs.carriers).unwrap();
    }
    if let Some(level) = attrs.level {
        write!(
            out,
            " \"target-features\"=\"{}\"",
            level.llvm_function_features()
        )
        .unwrap();
    }
    if let Some(scope) = attrs.subprogram {
        write!(out, " !dbg !{scope}").unwrap();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(in crate::core) enum Linkage {
    External,
    Internal,
    Private,
    /// A body every unit that carries it defines by its code identity; the linker keeps one.
    WeakOdr,
    /// A placeholder another object may define over: its contents are never folded into a use.
    Weak,
    /// A release partition's own body: global for the unit's other partitions, never exported.
    Hidden,
    /// Another release partition's body, lowered here only for the always-inliner and
    /// dropped after it: each call it leaves reaches the defining partition's body.
    AvailableExternally,
}

impl Linkage {
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::External => "",
            Self::Internal => "internal ",
            Self::Private => "private ",
            Self::WeakOdr => "weak_odr ",
            Self::Weak => "weak ",
            Self::Hidden => "hidden ",
            Self::AvailableExternally => "available_externally hidden ",
        }
    }
}

pub(in crate::core) fn result_type(out: &mut String, sig: &FnSig) {
    if sig.preserve_most {
        out.push_str("preserve_mostcc ");
    }
    out.push_str(sig.extension.text().trim_start());
    if sig.extension != Extension::None {
        out.push(' ');
    }
    if sig.nonnull {
        out.push_str("nonnull ");
    }
    write!(out, "{}", sig.result).unwrap();
}
