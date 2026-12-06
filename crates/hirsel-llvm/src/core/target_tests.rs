//! Executed C ABI oracle, including padding, mixed classes and ARM HFAs.
use super::*;
use hirsel_core_layout::Target;
use std::path::PathBuf;
use std::process::Command;

fn native_input(name: &str) -> std::result::Result<PathBuf, String> {
    let purpose = match name {
        "HIRSEL_AARCH64_CC" => "the AArch64 C compiler executable",
        "HIRSEL_QEMU_AARCH64" => "the QEMU AArch64 user executable",
        "HIRSEL_AARCH64_SYSROOT" => "the AArch64 runtime sysroot directory",
        "LLVM_SYS_231_PREFIX" => "the pinned LLVM installation directory",
        _ => unreachable!("native test input name"),
    };
    let path = std::env::var_os(name).map(PathBuf::from).ok_or_else(|| {
        format!("native test input unavailable: {name} is unset; set {name} to {purpose}. Buck native aliases declare these through native_tool_inputs().")
    })?;
    if !path
        .try_exists()
        .map_err(|e| format!("native test input {name}: {e}"))?
    {
        return Err(format!(
            "native test input unavailable: {name}={} does not exist; set {name} to {purpose}",
            path.display()
        ));
    }
    Ok(path)
}

fn run(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {output:?}");
}

fn executable_targets() -> &'static [Target] {
    if std::env::consts::OS == "macos" {
        &[Target::Aarch64Darwin]
    } else {
        &[Target::X86_64Linux, Target::Aarch64Linux]
    }
}

fn c_probe(target: Target, llvm_prefix: &std::path::Path) -> std::result::Result<Command, String> {
    Ok(match target {
        Target::X86_64Linux => Command::new(llvm_prefix.join("bin/clang")),
        Target::Aarch64Linux => Command::new(native_input("HIRSEL_AARCH64_CC")?),
        Target::Aarch64Darwin => {
            Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()))
        }
        Target::Aarch64Ios | Target::Aarch64IosSim => {
            return Err(format!("no native C probe for {}", target.triple()));
        }
    })
}

fn run_probe(target: Target, binary: PathBuf) -> std::result::Result<(), String> {
    match target {
        Target::X86_64Linux | Target::Aarch64Darwin => run(&mut Command::new(binary)),
        Target::Aarch64Linux => run(Command::new(native_input("HIRSEL_QEMU_AARCH64")?)
            .arg("-L")
            .arg(native_input("HIRSEL_AARCH64_SYSROOT")?)
            .arg(binary)),
        Target::Aarch64Ios | Target::Aarch64IosSim => {
            return Err(format!("no native C probe for {}", target.triple()));
        }
    }
    Ok(())
}

#[test]
fn linux_c_results_execute_with_mixed_fields_padding_and_hfas() -> std::result::Result<(), String> {
    let llvm_prefix = native_input("LLVM_SYS_231_PREFIX")?;
    use Scalar::*;
    let shapes: &[&[Scalar]] = &[
        &[Bool],
        &[Char],
        &[I8],
        &[U8],
        &[I16],
        &[U16],
        &[U32],
        &[U64],
        &[F32],
        &[F64],
        &[F32, U8],
        &[U8, F32],
        &[F64, U8],
        &[U8, F64],
        &[F64, U64],
        &[U64, F64],
        &[U8, U64, U8],
        &[U64, U64, U64],
        &[F32, F32],
        &[F32, F32, F32],
        &[F32, F32, F32, F32],
        &[F64, F64],
        &[F64, F64, F64],
        &[F64, F64, F64, F64],
    ];
    let module = Module::default();
    let body = Body::default();
    let failures = failure::Failures::new(&module);
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    for &target in executable_targets() {
        let mut text = sink::TextSink::default();
        let mut items = Items::new(&module);
        let mut c =
            String::from("#include <stdint.h>\n#include <stdbool.h>\n#include <assert.h>\n");
        let mut checks = String::new();
        for (i, shape) in shapes.iter().enumerate() {
            let fields = shape.iter().copied().map(Ty::Scalar).collect::<Vec<_>>();
            let abi = abi::Return::on_target(target, &fields);
            let (mut params, mut locals) = (Vec::new(), Vec::new());
            if abi.indirect {
                params.push(Parameter::sret(abi.storage.clone()));
                locals.push(Local::SRET);
            }
            params.push(Parameter::plain(Type::Ptr));
            locals.push(Local::CONTEXT);
            text.begin_function(
                &format!("probe_{i}"),
                &abi.signature(params),
                &locals,
                &FnAttrs::default(),
            );
            let mut e = cleanup::glue_emitter(
                &module,
                &[],
                &failures,
                false,
                &body,
                abi,
                false,
                int(0),
                &mut text,
                &mut items,
            );
            let incoming = e.call_c_symbol(&format!("produce_{i}"), &fields, &[ptr(CONTEXT)]);
            let values = incoming
                .iter()
                .zip(&fields)
                .map(|(x, &t)| match t {
                    Ty::Scalar(Bool) => e.bin(Binary::Xor, &ty(t), x, &int(1)),
                    Ty::Scalar(F32) => e.bin(
                        Binary::FAdd,
                        &ty(t),
                        x,
                        &Value::Bitcast {
                            from: Type::I32,
                            bits: u64::from(1.5f32.to_bits()),
                            to: Type::Float,
                        },
                    ),
                    Ty::Scalar(F64) => e.bin(
                        Binary::FAdd,
                        &ty(t),
                        x,
                        &Value::Bitcast {
                            from: Type::I64,
                            bits: 1.5f64.to_bits(),
                            to: Type::Double,
                        },
                    ),
                    _ => e.bin(Binary::Add, &ty(t), x, &int(3)),
                })
                .collect::<Vec<_>>();
            e.return_values(&values);
            drop(e);
            text.end_function();
            let c_ty = |s: Scalar| match s {
                Bool => "bool",
                I8 => "int8_t",
                U8 => "uint8_t",
                I16 => "int16_t",
                U16 => "uint16_t",
                I32 => "int32_t",
                U32 | Char => "uint32_t",
                I64 => "int64_t",
                U64 => "uint64_t",
                F32 => "float",
                F64 => "double",
            };
            if shape.len() == 1 {
                writeln!(c, "typedef {} R{i};", c_ty(shape[0])).unwrap();
            } else {
                writeln!(
                    c,
                    "typedef struct {{ {} }} R{i};",
                    shape
                        .iter()
                        .enumerate()
                        .map(|(j, s)| format!("{} f{j};", c_ty(*s)))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
                .unwrap();
            }
            let initials = shape
                .iter()
                .enumerate()
                .map(|(j, s)| match s {
                    Bool => "true".into(),
                    F32 | F64 => format!("{}.25", j + 2),
                    I8 | I16 | I32 | I64 => format!("-{}", j + 17),
                    U64 => format!("UINT64_C(0x80000000000000{:02x})", j + 17),
                    _ => format!("{}", j + 129),
                })
                .collect::<Vec<_>>();
            writeln!(c, "R{i} produce_{i}(void *context) {{ assert((uintptr_t)context == UINT64_C(0x12345678)); return (R{i}){{ {} }}; }}\nextern R{i} probe_{i}(void *);", initials.join(", ")).unwrap();
            writeln!(
                checks,
                "R{i} r{i}=probe_{i}((void *)(uintptr_t)0x12345678);"
            )
            .unwrap();
            for (j, s) in shape.iter().enumerate() {
                let field = if shape.len() == 1 {
                    format!("r{i}")
                } else {
                    format!("r{i}.f{j}")
                };
                let expected = match s {
                    Bool => "false".into(),
                    F32 | F64 => format!("{}.75", j + 3),
                    _ => format!("({})(({}) + 3)", c_ty(*s), initials[j]),
                };
                writeln!(checks, "assert({field} == {expected});").unwrap();
            }
        }
        items.emit(&mut text);
        let ir = text.finish();
        writeln!(c, "int main(void) {{ {checks} return 0; }}").unwrap();
        std::fs::write(dir.join("probe.c"), c).unwrap();
        for speed in [false, true] {
            let machine = TargetMachine::core(target, speed).unwrap();
            let context = Context::new();
            let llvm = LlvmModule::parse(&context, "hirsel-core", &ir).unwrap();
            llvm.set_target(&machine);
            llvm.verify().unwrap();
            if speed {
                llvm.run_core_passes(&machine).unwrap();
            }
            let direct = llvm.emit_object(&machine).unwrap();
            let lazy = hirsel_llvm_lazy::compile_ir_for_target(&ir, speed, target).unwrap();
            assert_eq!(direct, lazy, "eager/lazy bytes: {target:?}, speed={speed}");
            let exports = (0..shapes.len())
                .map(|i| format!("probe_{i}"))
                .collect::<Vec<_>>();
            let mut objects = vec![lazy];
            if speed {
                objects.push(
                    hirsel_llvm_lazy::emit_program_for_target(
                        &[hirsel_llvm_lazy::Unit::Text(&ir)],
                        &exports,
                        target,
                    )
                    .unwrap(),
                );
            }
            for object in objects {
                std::fs::write(dir.join("probe.o"), object).unwrap();
                run(c_probe(target, &llvm_prefix)?
                    .arg(dir.join("probe.c"))
                    .arg(dir.join("probe.o"))
                    .arg("-o")
                    .arg(dir.join("probe")));
                run_probe(target, dir.join("probe"))?;
            }
        }
    }
    Ok(())
}

#[test]
fn checked_arithmetic_preserves_status_context_and_cause_copies() -> std::result::Result<(), String>
{
    let llvm_prefix = native_input("LLVM_SYS_231_PREFIX")?;
    let module =
        hirsel_core_ir::text::parse(include_str!("../../../hirsel-core-ir/samples/arith.core"))
            .unwrap();
    let add = symbol(&module, FuncId(1));
    let divide = symbol(&module, FuncId(7));
    let c = format!(
        r#"
#include <stdint.h>
#include <assert.h>
#include "hirsel_core_rt.h"
static unsigned raised, kind;
void hirsel_core_raise(HirselCoreContext *context, HirselCoreCause cause) {{
    assert((uintptr_t)context == UINT64_C(0x12345678));
    ++raised; kind=hirsel_core_cause_kind(&cause);
    /* Force writes to the C callee's private copy, even at O0. */
    volatile HirselCoreCause *copy=&cause;
    copy->site=123; copy->message.capacity=0;
}}
/* As in the runtime: a built-in kind and site, recorded through the by-value entry. */
void hirsel_core_raise_builtin(HirselCoreContext *context, uint8_t kind, uint64_t site) {{
    hirsel_core_raise(context, hirsel_core_cause_new(kind, site));
}}
typedef struct {{ int32_t value; uint8_t status; }} Add;
typedef struct {{ int64_t quotient, remainder; uint8_t status; }} Divide;
extern Add {add}(HirselCoreContext *, int32_t, int32_t, uint64_t);
extern Divide {divide}(HirselCoreContext *, int64_t, int64_t, uint64_t);
int main(void) {{
    HirselCoreContext *context=(void *)(uintptr_t)0x12345678;
    Add a={add}(context,2,3,0); assert(a.value==5 && a.status==0 && raised==0);
    a={add}(context,INT32_MAX,1,0); assert(a.status==1 && raised==1 && kind==0);
    a={add}(context,INT32_MIN,-1,0); assert(a.status==1 && raised==2 && kind==0);
    Divide d={divide}(context,-7,2,0); assert(d.quotient==-3 && d.remainder==-1 && d.status==0 && raised==2);
    d={divide}(context,1,0,0); assert(d.status==1 && raised==3 && kind==2);
    d={divide}(context,INT64_MIN,-1,0); assert(d.status==1 && raised==4 && kind==0);
    return 0;
}}
"#
    );
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    std::fs::write(dir.join("probe.c"), c).unwrap();
    let include = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../hirsel-core-rt/include");
    for &target in executable_targets() {
        for speed in [false, true] {
            for facts in [false, true] {
                let ir = emit_ir_target_with_facts(
                    &module,
                    target,
                    false,
                    facts,
                    SourceEmission {
                        batch_steps: true,
                        test_hooks: true,
                        relocatable_sites: false,
                        debug_lines: true,
                        fixed_sites: &[],
                    },
                )
                .unwrap();
                let object = hirsel_llvm_lazy::compile_ir_for_target(&ir, speed, target).unwrap();
                std::fs::write(dir.join("probe.o"), object).unwrap();
                run(c_probe(target, &llvm_prefix)?
                    .arg("-O0")
                    .arg("-I")
                    .arg(&include)
                    .arg(dir.join("probe.c"))
                    .arg(dir.join("probe.o"))
                    .arg("-lm")
                    .arg("-o")
                    .arg(dir.join("probe")));
                run_probe(target, dir.join("probe"))?;
            }
        }
    }
    Ok(())
}

/// The `+`/`-` names of a Wasm object's `target_features` section. LLVM only
/// warns on an unknown feature name, so the section is what the object requires.
fn wasm_target_features(object: &[u8]) -> Vec<String> {
    fn leb(bytes: &[u8], at: &mut usize) -> usize {
        let (mut value, mut shift) = (0, 0);
        loop {
            let byte = bytes[*at];
            *at += 1;
            value |= usize::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return value;
            }
            shift += 7;
        }
    }
    assert_eq!(&object[..8], b"\0asm\x01\0\0\0", "not a Wasm 1 module");
    let mut at = 8;
    while at < object.len() {
        let id = object[at];
        at += 1;
        let end = leb(object, &mut at) + at;
        if id == 0 && {
            let name = leb(object, &mut at);
            at += name;
            &object[at - name..at] == b"target_features"
        } {
            let mut features = (0..leb(object, &mut at))
                .map(|_| {
                    let prefix = char::from(object[at]);
                    at += 1;
                    let len = leb(object, &mut at);
                    at += len;
                    format!(
                        "{prefix}{}",
                        std::str::from_utf8(&object[at - len..at]).unwrap()
                    )
                })
                .collect::<Vec<_>>();
            features.sort();
            return features;
        }
        at = end;
    }
    panic!("the Wasm object has no target_features section");
}

#[test]
fn wasm32_object_requires_exactly_the_compute_features() {
    // A vector add needs simd128 and a guaranteed tail call needs tail-call;
    // without them LLVM scalarises the add or refuses the call.
    let ir = "define <4 x i32> @add(<4 x i32> %a, <4 x i32> %b) {
  %sum = add <4 x i32> %a, %b
  ret <4 x i32> %sum
}
declare i32 @land(i32)
define i32 @hop(i32 %x) {
  %r = musttail call i32 @land(i32 %x)
  ret i32 %r
}
";
    let machine = TargetMachine::core(hirsel_core_layout::BuildTarget::Wasm32, true).unwrap();
    let context = Context::new();
    let llvm = LlvmModule::parse(&context, "hirsel-compute", ir).unwrap();
    llvm.set_target(&machine);
    llvm.verify().unwrap();
    let object = llvm.emit_object(&machine).unwrap();
    // W12's five features; LLVM 23 implies bulk-memory-opt from bulk-memory.
    assert_eq!(
        wasm_target_features(&object),
        [
            "+bulk-memory",
            "+bulk-memory-opt",
            "+nontrapping-fptoint",
            "+sign-ext",
            "+simd128",
            "+tail-call",
        ]
    );
}
