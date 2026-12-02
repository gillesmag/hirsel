//! Diagnostic hooks for exclusive backend measurements, absent from ordinary
//! emission after monomorphization. No instructions or products are validated.
use cranelift_codegen::{CodegenResult, Context, isa::TargetIsa};
use cranelift_module::FuncId;
use cranelift_object::ObjectModule;

pub trait Observer {
    type Span;
    fn enter(&self, stage: &'static str) -> Self::Span;
    /// Compile `context`, the body of `object`'s `function`, for `isa`. A dev
    /// body with a large spill area or a frame past FAIL-17's ceiling is compiled a
    /// second time, with the backtracking allocator; the last compilation is
    /// the one defined.
    fn compile(
        &self,
        object: &ObjectModule,
        function: FuncId,
        isa: &dyn TargetIsa,
        context: &mut Context,
    ) -> CodegenResult<()> {
        let _ = (object, function);
        context
            .compile(isa, &mut Default::default())
            .map(|_| ())
            .map_err(|e| e.inner)
    }
}
impl Observer for () {
    type Span = ();
    #[inline(always)]
    fn enter(&self, _: &'static str) {}
}
