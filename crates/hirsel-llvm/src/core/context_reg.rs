//! The register belongs to the running task. A C entry owns the switch to
//! its context and restores the caller's register before returning to C.
use super::*;

const READ: &str = "llvm.read_register.i64";
const WRITE: &str = "llvm.write_register.i64";
const SAVED: Local = Local::Named("caller.register");
const BITS: Local = Local::Named("context.bits");

fn signature(write: bool) -> FnSig {
    if write {
        FnSig::plain(Type::Void, [Type::Metadata, Type::I64])
    } else {
        FnSig::plain(Type::I64, [Type::Metadata])
    }
}

pub(super) fn declarations(items: &mut Items) {
    items.declare(READ, signature(false), FnAttrs::default());
    items.declare(WRITE, signature(true), FnAttrs::default());
}

fn read(sink: &mut dyn Sink, target: Target, destination: Local) {
    sink.instruction(
        Some(destination),
        Operation::Call(
            &signature(false),
            &Value::global(READ),
            &[Value::RegisterName(target.context_register())],
            &CallAttrs::default(),
        ),
        None,
    );
}

fn write(sink: &mut dyn Sink, target: Target, bits: Local) {
    sink.instruction(
        None,
        Operation::Call(
            &signature(true),
            &Value::global(WRITE),
            &[Value::RegisterName(target.context_register()), bits.into()],
            &CallAttrs::default(),
        ),
        None,
    );
}

pub(super) fn load(sink: &mut dyn Sink, target: Target) {
    read(sink, target, BITS);
    sink.instruction(
        Some(Local::CONTEXT),
        Operation::Cast(Cast::IntToPtr, &Type::I64, &BITS.into(), &Type::Ptr),
        None,
    );
}

pub(super) fn enter(sink: &mut dyn Sink, target: Target) {
    read(sink, target, SAVED);
    sink.instruction(
        Some(BITS),
        Operation::Cast(Cast::PtrToInt, &Type::Ptr, &CONTEXT, &Type::I64),
        None,
    );
    write(sink, target, BITS);
}

pub(super) fn leave(sink: &mut dyn Sink, target: Target) {
    write(sink, target, SAVED);
}

impl FunctionEmitter<'_> {
    /// A callback from C owns the pin up to each emitted return.
    pub(super) fn enter_context(&mut self) {
        enter(self.sink, self.abi.target);
        self.restore_context = true;
    }
}
