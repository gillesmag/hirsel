//! The partitions of a compute module (V2 P1-P7): the release cut over its
//! live functions, one object per partition and the closing unit last.
use super::*;

/// The bound, in Core instructions, above which a compute module lowers in
/// several partitions (V2 P1).
pub const COMPUTE_PARTITION_INSTRUCTIONS: usize = 32_000;

/// One object of a compute module as [`emit_compute_unit`] visits it: its
/// place in link order (the closing unit is last), its key, and its
/// compilation, which runs the selected [`compute::Pipeline`] and emits the object on the
/// calling thread. The key ([`compute::ObjectKey`]) is the hash of the
/// object's constructed module and of what compiles it, so equal keys compile
/// to equal bytes (V2 P2).
pub struct ComputeVisit<'a> {
    pub index: usize,
    pub key: hirsel_core_ids::ContentHash,
    pub compile: Box<dyn FnOnce() -> std::result::Result<Vec<u8>, String> + 'a>,
}

/// Cut the live functions of a compute module into partitions of at most
/// `bound` Core instructions by the release cut (one partition when
/// they fit), then construct each partition and the closing unit on up to
/// `workers` threads and hand each to `each`. What `each` made of them comes
/// back in link order, which no thread count changes (V2 P1, P3, P5, P6).
pub fn emit_compute_unit<R: Send>(
    input: &compute::Input<'_>,
    bound: usize,
    workers: usize,
    each: &(dyn Fn(ComputeVisit<'_>) -> std::result::Result<R, compute::Lowering> + Sync),
) -> std::result::Result<Vec<R>, compute::Lowering> {
    let module = input.module;
    let mut plan = compute::plan(input)?;
    let members: Vec<bool> = (0..module.functions.len())
        .map(|i| plan.live.contains(&FuncId(i as u32)))
        .collect();
    let owned = match input.exports.first() {
        Some(f) => owned(
            module,
            &module.instances[module.functions[f.index()].instance.index()]
                .definition
                .0
                .package,
        ),
        None => vec![true; module.functions.len()],
    };
    let mut parts = cut(module, plan.symbols(), &owned, Some(&members), bound);
    let total: usize = parts
        .iter()
        .flatten()
        .map(|f| {
            module.functions[f.index()]
                .body
                .as_ref()
                .unwrap()
                .insts
                .len()
        })
        .sum();
    if total <= bound {
        parts = vec![parts.concat()];
    }
    plan.share(input, &parts);
    let count = parts.len() + 1;
    let visit = |index: usize| {
        let context =
            std::rc::Rc::new(crate::construction::Context::new().map_err(compute::Lowering)?);
        let mut sink = sink::native::NativeSink::new(context);
        match parts.get(index) {
            Some(members) => compute::lower_part(input, &plan, members, &mut sink)?,
            None => compute::lower_closing(input, &plan, &mut sink)?,
        }
        let target = hirsel_core_layout::BuildTarget::Wasm32;
        let key = compute::ObjectKey {
            ir: &sink.print().map_err(compute::Lowering)?,
            triple: target.llvm_triple(),
            cpu: target.cpu(),
            features: &target.llvm_features(),
            pipeline: input.pipeline,
            toolchain: input.toolchain,
            max_transfer: plan.max_transfer(),
            site_rank: compute::SITE_RANK,
            drop_numbering: compute::DROP_NUMBERING,
        }
        .hash()?;
        each(ComputeVisit {
            index,
            key,
            compile: Box::new(move || crate::loader::compute(sink.finish()?, input.pipeline)),
        })
    };
    hirsel_guard::in_order_on(
        hirsel_guard::Pool {
            threads: workers.clamp(1, count),
            stack: WORKER_STACK,
        },
        (0..count).collect(),
        visit,
    )
}
