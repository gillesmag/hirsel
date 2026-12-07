//! Decode the checked Result recipe, then clean its owned result exactly once.
use super::*;
use cranelift_codegen::ir::{InstBuilder, condcodes::IntCC};
use hirsel_core_layout::abi_layout as abi;

pub(super) fn emit(
    object: &mut ObjectModule,
    unwind: &mut Unwind,
    plan: &Plan<'_>,
    entry: FuncId,
    signature: ir::Signature,
    preflight: Option<&str>,
) -> Result<()> {
    let mut context = object.make_context();
    context.func.signature = signature;
    let mut frontend = FunctionBuilderContext::new();
    let mut f = Code {
        object,
        b: FunctionBuilder::new(&mut context.func, &mut frontend),
    };
    let block = f.b.create_block();
    f.b.append_block_params_for_function_params(block);
    f.b.switch_to_block(block);
    let params = f.b.block_params(block).to_vec();
    let size = u32::try_from(plan.layout.size.max(1))
        .map_err(|_| "entry result exceeds native stack-slot representation")?;
    let result = f.stack(size, plan.layout.align.trailing_zeros() as u8);
    let done = f.b.create_block();
    if let Some(check) = preflight {
        let site = f.constant(0);
        let status = f.value_call(check, I8, &[params[0], result, site])?;
        let (failed, returned) = f.if_nonzero(status);
        f.b.switch_to_block(failed);
        f.b.ins().return_(&[status]);
        f.b.switch_to_block(returned);
        let is_error = result_is_error(&mut f, plan, result)?;
        let setup = f.b.create_block();
        f.b.ins().brif(is_error, done, &[], setup, &[]);
        f.b.switch_to_block(setup);
    }
    let mut args = vec![params[0], result];
    if !plan.parameters.is_empty() {
        let grants = f.load(I64, params[1], abi::PROCESS_CONFIG_GRANTS);
        let clock_kind = grant_kind("Clock").unwrap();
        let random_kind = grant_kind("Random").unwrap();
        let telemetry_kind = grant_kind("Telemetry").unwrap();
        for (i, param) in plan.parameters.iter().enumerate() {
            let provider = plan.entry_providers.get(i);
            let sim_clock = if param.kind == clock_kind {
                provider.and_then(|p| p.as_sim_clock()).or_else(|| {
                    plan.entry_providers
                        .is_empty()
                        .then_some(plan.sim_providers.clock)
                        .flatten()
                })
            } else {
                None
            };
            let sim_random = param.kind == random_kind
                && (provider.is_some_and(|p| p.is_sim_random())
                    || plan.entry_providers.is_empty() && plan.sim_providers.random.is_some());
            let sim_telemetry = param.kind == telemetry_kind
                && (provider.is_some_and(|p| p.is_sim_telemetry())
                    || plan.entry_providers.is_empty() && plan.sim_providers.telemetry.is_some());
            let arg = if let Some(clock) = sim_clock {
                let mono = f.constant(clock.start_mono_ns);
                let wall = f.constant(clock.start_wall_ms);
                f.value_call("hirsel_core_entry_sim_clock", I64, &[params[0], mono, wall])?
            } else if sim_random {
                let ordinal = f.constant(i as u64);
                f.value_call("hirsel_core_entry_sim_random", I64, &[params[0], ordinal])?
            } else if sim_telemetry {
                // Telemetry operations ignore the value: the host grant passes through
                // once the process's records go to the in-memory sim sink.
                let host = f.load(I64, grants, (i * 8) as i32);
                f.value_call("hirsel_core_entry_sim_telemetry", I64, &[params[0], host])?
            } else {
                f.load(I64, grants, (i * 8) as i32)
            };
            args.push(arg);
        }
    }
    args.push(f.constant(0));
    let failed = match &plan.activation {
        None => f.value_call(&plan.symbol, I8, &args)?,
        Some(place) => entered(&mut f, plan, place, &args)?,
    };
    let (failure, success) = f.if_nonzero(failed);
    f.b.switch_to_block(failure);
    f.b.ins().return_(&[failed]);
    f.b.switch_to_block(success);
    f.b.ins().jump(done, &[]);
    f.b.switch_to_block(done);
    let is_error = result_is_error(&mut f, plan, result)?;
    let (error_case, cleaned) = f.if_nonzero(is_error);
    f.b.switch_to_block(error_case);
    let kind =
        f.b.ins()
            .iconst(I8, if plan.exit_offset.is_some() { 2 } else { 1 });
    f.store(kind, params[2], abi::MAIN_RESULT_KIND);
    if let Some(offset) = plan.exit_offset {
        let status = f.load(
            I8,
            result,
            i32::try_from(offset).map_err(|_| "Exit offset exceeds native representation")?,
        );
        f.store(status, params[2], abi::MAIN_RESULT_EXIT);
    }
    // PROG-3: the value's text is taken before its cleanup; the run prints it
    // after the cleanup has ended without a failure.
    if let Some(text) = &plan.error_text {
        let len = f.constant(text.len() as u64);
        let program = data::bytes(f.object, None, text.clone(), 8)?;
        let program = f.address(program);
        f.void_call(
            "hirsel_core_main_error",
            &[params[0], result, program, len, params[2]],
        )?;
    }
    f.b.ins().jump(cleaned, &[]);
    f.b.switch_to_block(cleaned);
    let status = if let Some(cleanup) = &plan.cleanup {
        let site = f.constant(0);
        f.value_call(cleanup, I8, &[params[0], result, site])?
    } else {
        f.b.ins().iconst(I8, 0)
    };
    f.b.ins().return_(&[status]);
    f.b.seal_all_blocks();
    f.b.finalize(f.object.target_config());
    unwind.define(object, entry, &mut context).map_err(error)
}

fn result_is_error(f: &mut Code<'_, '_>, plan: &Plan<'_>, result: ir::Value) -> Result<ir::Value> {
    let tag = plan.layout.tag.expect("checked Result is a variant");
    let ty = match tag.width {
        1 => I8,
        2 => ir::types::I16,
        4 => I32,
        8 => I64,
        _ => unreachable!("fixed tag width"),
    };
    let word = f.load(
        ty,
        result,
        i32::try_from(tag.offset).map_err(|_| "entry tag offset exceeds native representation")?,
    );
    let word = if ty == I64 {
        word
    } else {
        f.b.ins().uextend(I64, word)
    };
    let case = hirsel_core_layout::read_case(&tag, f, word);
    Ok(f.b.ins().icmp_imm_u(IntCC::Equal, case, 1))
}

/// PACK-17: a Place a host serves through its Front registers once, here, and
/// enters its named factory; the runtime holds the table until that returns.
/// Any other launch of the executable runs `main`.
fn entered(
    f: &mut Code<'_, '_>,
    plan: &Plan<'_>,
    place: &Activation,
    args: &[ir::Value],
) -> Result<ir::Value> {
    let context = args[0];
    let choice = f.stack(1, 0);
    let activation = f.function(&place.symbol, &[I64, I64, I64])?;
    let layout = [place.size, place.align, place.fact, place.release].map(|n| f.constant(n));
    let mut enter = vec![context, choice, activation];
    enter.extend(layout);
    let refused = f.value_call("hirsel_core_place_enter", I8, &enter)?;
    let done = f.b.create_block();
    f.b.append_block_param(done, I8);
    let (stopped, activated) = f.if_nonzero(refused);
    f.b.switch_to_block(stopped);
    f.b.ins().jump(done, &[refused.into()]);
    f.b.switch_to_block(activated);
    let hosted = f.load(I8, choice, 0);
    let (factory, main) = f.if_nonzero(hosted);
    f.b.switch_to_block(main);
    let status = f.value_call(&plan.symbol, I8, args)?;
    f.b.ins().jump(done, &[status.into()]);
    f.b.switch_to_block(factory);
    let status = f.value_call(&place.factory, I8, args)?;
    let (failed, returned) = f.if_nonzero(status);
    f.b.switch_to_block(failed);
    f.b.ins().jump(done, &[status.into()]);
    f.b.switch_to_block(returned);
    let status = f.value_call("hirsel_core_place_leave", I8, &[context])?;
    f.b.ins().jump(done, &[status.into()]);
    f.b.switch_to_block(done);
    Ok(f.b.block_params(done)[0])
}
