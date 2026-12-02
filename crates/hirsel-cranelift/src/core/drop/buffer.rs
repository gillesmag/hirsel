//! Lower a buffer continuation and capture its cleanup plan.
use super::*;

impl Glues {
    pub(super) fn emit_buffer(
        &self,
        object: &mut ObjectModule,
        tables: &Tables<'_>,
        ty: &FieldTy,
        function: cranelift_module::FuncId,
        observer: &impl profile::Observer,
        scratch: &mut Compilation,
    ) -> Result<()> {
        let build = observer.enter("build_glue");
        let context = &mut scratch.codegen;
        object.clear_context(context);
        context.func.signature = abi::Signature::c(object, tables.c_abi, &[P, P, P, P], &[B]).clif;
        let mut b = FunctionBuilder::new(&mut context.func, &mut scratch.frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let args = b.block_params(entry).to_vec();
        let failed = b.ins().iconst(types::I8, 0);
        let (caller_site, caller_site_owner) =
            sites::worklist_site(&mut b, args[3], tables.input.track_pack_owners);
        let saved = Some(abi::install_context(&mut b, args[0]));
        let mut g = Glue {
            saved,
            b,
            object,
            tables,
            glues: self,
            ctx: args[0],
            caller_site,
            caller_site_owner,
            failed,
            track_status: true,
            calls: calls::Calls::new(tables, 0),
            point: None,
            rank: None,
            list: Some(args[3]),
        };
        g.resume_buffer(ty, args[1], args[2], args[3])?;
        let done = g.b.ins().iconst(types::I8, 1);
        g.return_status(done);
        g.b.seal_all_blocks();
        g.b.finalize(g.object.target_config());
        drop(build);
        let layout = c::source::cleanup_buffer_layout(tables.input, tables.layouts, ty);
        self.plan
            .borrow_mut()
            .code(function, "buffer", &layout, context);
        Ok(())
    }
}
