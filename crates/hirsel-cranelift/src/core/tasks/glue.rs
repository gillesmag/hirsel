//! The glue worklist rows (FAIL-17): a context's stack of pending walk entries.
use super::*;

impl Function<'_, '_, '_> {
    /// Lowers `rt.glue_mark`, `rt.glue_push`, `rt.glue_pop` and `rt.glue_cut`, and
    /// returns how many outputs it wrote.
    pub(super) fn glue_worklist(
        &mut self,
        op: RtOp,
        args: &[Value],
        outputs: &mut [Value],
    ) -> Result<usize> {
        let ctx = self.context;
        let frame_meta = |f: &mut Self, frame: c::TypeId| {
            let size = match &f.layouts[frame.index()].layout {
                hirsel_core_layout::Layout::Fixed(fx) => fx.size,
                _ => unreachable!("glue worklist frame is fixed"),
            };
            let hash = f.input.abi_closure(frame).hash.0;
            let mut hs = [Value::from_u32(0); 4];
            for (slot, chunk) in hs.iter_mut().zip(hash.chunks_exact(8)) {
                let word = u64::from_le_bytes(chunk.try_into().unwrap());
                *slot = f.b.ins().iconst(types::I64, word as i64);
            }
            (f.b.ins().iconst(types::I32, size as i64), hs)
        };
        let (name, params, results, words): (_, &[Ty], &[Ty], Vec<Value>) = match op {
            RtOp::GlueMark => (hirsel_core_glue_mark, &[P], &[U], vec![ctx]),
            RtOp::GluePush { frame } => {
                let (size, [h0, h1, h2, h3]) = frame_meta(self, frame);
                (
                    hirsel_core_glue_push,
                    &[P, P, W, U, U, U, U],
                    &[],
                    vec![ctx, args[0], size, h0, h1, h2, h3],
                )
            }
            RtOp::GluePop { frame } => {
                let (size, [h0, h1, h2, h3]) = frame_meta(self, frame);
                (
                    hirsel_core_glue_pop,
                    &[P, U, P, W, U, U, U, U],
                    &[B],
                    vec![ctx, args[0], args[1], size, h0, h1, h2, h3],
                )
            }
            RtOp::GlueCut => (hirsel_core_glue_cut, &[P, U], &[], vec![ctx, args[0]]),
            _ => unreachable!("only the glue worklist rows"),
        };
        let values = self.c_call(name, params, results, &words)?;
        if !results.is_empty() {
            outputs[0] = values[0];
        }
        Ok(results.len())
    }
}
