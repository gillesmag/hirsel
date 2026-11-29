//! Emit independently callable 128-bit legalization probes before the frontend accepts packets.
//! float_packet <target triple> <operation> <32|64> <object>; stdout carries the checked CLIF.
use cranelift_codegen::{
    ir::{AbiParam, InstBuilder, MemFlagsData, condcodes::FloatCC, types},
    isa,
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use hirsel_core_layout::{Arch, Target};

hirsel_guard::install!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [triple, operation, precision, path] = args.as_slice() else {
        return Err("expected a target, operation, precision and output object".into());
    };
    let target = Target::from_triple(triple).ok_or("unsupported target")?;
    let mut flags = settings::builder();
    flags.set("is_pic", "true")?;
    flags.set("opt_level", "speed")?;
    flags.set("enable_verifier", "true")?;
    let mut isa = isa::lookup_by_name(target.cranelift_triple())?;
    match target.arch() {
        Arch::X86_64 => {
            for feature in hirsel_core_layout::isa::X86_64_BASE.cranelift_features() {
                isa.enable(feature)?;
            }
        }
        Arch::Aarch64 => {
            if let Some(apple) = target.apple() {
                for feature in apple.cranelift_features {
                    isa.enable(feature)?;
                }
            }
        }
    }
    let isa = isa.finish(settings::Flags::new(flags))?;
    let mut module = ObjectModule::new(ObjectBuilder::new(isa, "packet", default_libcall_names())?);
    let mut ctx = module.make_context();
    ctx.func.signature = module.make_signature();
    ctx.func
        .signature
        .params
        .extend([AbiParam::new(types::I64); 4]);
    let name = format!("{operation}{precision}");
    let symbol = module.declare_function(&name, Linkage::Export, &ctx.func.signature)?;
    let mut frontend = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut frontend);
    let block = b.create_block();
    b.append_block_params_for_function_params(block);
    b.switch_to_block(block);
    b.seal_block(block);
    let ptrs = b.block_params(block).to_vec();
    let (ty, integer) = match precision.as_str() {
        "32" => (types::F32X4, types::I32X4),
        "64" => (types::F64X2, types::I64X2),
        _ => return Err("expected 32 or 64".into()),
    };
    let mem = MemFlagsData::new();
    let x = b.ins().load(ty, mem, ptrs[0], 0);
    let y = b.ins().load(ty, mem, ptrs[1], 0);
    let z = b.ins().load(ty, mem, ptrs[2], 0);
    let value = match operation.as_str() {
        "mul_add" => b.ins().fma(x, y, z),
        "mul_then_add" => {
            let product = b.ins().fmul(x, y);
            b.ins().fadd(product, z)
        }
        "lt" => b.ins().fcmp(FloatCC::LessThan, x, y),
        "select" => {
            let mask = b.ins().bitcast(integer, mem, x);
            let signs = b.ins().sshr_imm(mask, precision.parse::<i64>()? - 1);
            let signs = b.ins().bitcast(ty, mem, signs);
            b.ins().bitselect(signs, y, z)
        }
        "shuffle" => {
            // Swap the outer lanes of two distinct 128-bit parts.
            let lane = b.ins().extractlane(y, ty.lane_count() as u8 - 1);
            b.ins().insertlane(x, lane, 0)
        }
        "from_u64" if precision == "64" => {
            let words = b.ins().bitcast(integer, mem, x);
            b.ins().fcvt_from_uint(ty, words)
        }
        "from_u64_lanes" if precision == "64" => {
            let words = b.ins().bitcast(integer, mem, x);
            let lo = b.ins().extractlane(words, 0);
            let hi = b.ins().extractlane(words, 1);
            let lo = b.ins().fcvt_from_uint(types::F64, lo);
            let hi = b.ins().fcvt_from_uint(types::F64, hi);
            let packed = b.ins().splat(ty, lo);
            b.ins().insertlane(packed, hi, 1)
        }
        _ => return Err("unknown operation or precision".into()),
    };
    let word = if matches!(
        operation.as_str(),
        "mul_add" | "mul_then_add" | "select" | "shuffle"
    ) {
        let mask = b.ins().fcmp(FloatCC::Unordered, value, value);
        let nan = match precision.as_str() {
            "32" => 0x7fc0_0000,
            _ => 0x7ff8_0000_0000_0000,
        };
        let canonical = b.ins().iconst(integer.lane_type(), nan);
        let canonical = b.ins().splat(integer, canonical);
        let bits = b.ins().bitcast(integer, mem, value);
        b.ins().bitselect(mask, canonical, bits)
    } else {
        value
    };
    b.ins().store(mem, word, ptrs[3], 0);
    b.ins().return_(&[]);
    b.finalize(module.target_config());
    println!("{}", ctx.func.display());
    module.define_function(symbol, &mut ctx)?;
    std::fs::write(path, module.finish().emit()?)?;
    Ok(())
}
