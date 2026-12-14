//! Module generation: the module worker that emits native code. Evaluation
//! runs in the engine-free `hirsel-worker`.
use hirsel_compiler::grant::module::Submission;
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{
    Driver, Meter, NativeStop, native::Backend, native::Link, native::NativeOptions,
};
use hirsel_worker::module::{Failure, Serve, checked, prepare, serve};
use std::path::PathBuf;

pub(super) fn run_worker(compiler: hirsel_core_ids::CompilerIdentity) -> i32 {
    serve(compiler, Serve::Build(build))
}

fn build(
    compiler: hirsel_core_ids::CompilerIdentity,
    s: Submission<'_>,
    archive_limit: usize,
    meter: &mut Meter,
) -> Result<Vec<u8>, Failure> {
    let (request, selection, _) = prepare(&s, archive_limit, false, meter)?;
    let product = checked(&mut Driver::new(compiler), request, &selection, &s, meter)?;
    let exports = std::slice::from_ref(&selection);
    let mut options = NativeOptions::development(
        compiler,
        hirsel_core_driver::host::HOST_TARGET.triple().into(),
        PathBuf::new(),
        Link::Driver(PathBuf::new()),
        PathBuf::new(),
        hirsel_store::collect::user()?,
    );
    options.backend = Backend::Cranelift;
    options.output_kind = hirsel_core_layout::OutputKind::Module;
    product
        .build_pack_module(exports, &options, meter)
        .map_err(|err| match err {
            NativeStop::Module(reason) | NativeStop::Entry(reason) => Failure::Unsupported(reason),
            other => Failure::Service(format!("{other:?}")),
        })
}
