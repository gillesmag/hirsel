#[test]
fn pqc_private_kernel_native_trace() {
    let source = r#"
@private_kernel
fn observe(left: Bytes, right: Bytes, table: Bytes, index: u8) -> u64 noalloc {
    let chosen = ct.select_u32(ct.eq_fixed(left, right), 7, 9)
    let upper: u64 = int.widen(ct.lookup_u8(table, index))
    ct.barrier_u64((upper << 32) | int.widen(chosen))
}
"#;
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let entry = names["observe"];
    let name = program
        .identity(program.functions[entry.index()].instance)
        .symbol();
    let caller = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <string.h>
#include <valgrind/memcheck.h>
#include "hirsel_core_rt.h"
#include "hirsel_core_rt_host.h"
{sites}
extern HirselCoreContext *hirsel_core_test_context_new(uint64_t);
typedef struct {{uint64_t value; uint8_t status;}} Word;
extern Word {name}(HirselCoreContext *, const HirselCoreBuffer *, const HirselCoreBuffer *, const HirselCoreBuffer *, uint8_t, uint64_t);
int main(int argc, char **argv) {{
    uint8_t x[32] = {{0}}, y[32] = {{0}}, t[256];
    for (unsigned i=0; i<256; ++i) t[i] = i ^ 0xa5;
    HirselCoreBuffer a = {{x,32,32}}, b = {{y,32,32}}, table = {{t,256,256}};
    HirselCoreContext *ctx = hirsel_core_test_context_new(65536);
    assert(ctx && hirsel_core_step_enter(ctx, 2000000));
    for (unsigned run=0; run<6; ++run) {{
        uint8_t idx = (uint8_t)(run * 51);
        y[run % 2 ? 31 : 0] = run & 1;
        uint64_t expected = ((uint64_t)t[idx]<<32) | (memcmp(x,y,32) ? 9 : 7);
        VALGRIND_MAKE_MEM_UNDEFINED(x,sizeof(x));
        VALGRIND_MAKE_MEM_UNDEFINED(y,sizeof(y));
        VALGRIND_MAKE_MEM_UNDEFINED(t,sizeof(t));
        VALGRIND_MAKE_MEM_UNDEFINED(&idx,sizeof(idx));
        if (argc > 1) {{
            volatile uint8_t *v = &idx;
            if (*v == 17) return 7;
        }}
        Word w = {name}(ctx,&a,&b,&table,idx,0);
        VALGRIND_MAKE_MEM_DEFINED(&w.value,sizeof(w.value));
        assert(w.status == 0 && w.value == expected);
        VALGRIND_MAKE_MEM_DEFINED(x,sizeof(x));
        VALGRIND_MAKE_MEM_DEFINED(y,sizeof(y));
        VALGRIND_MAKE_MEM_DEFINED(t,sizeof(t));
        memset(y,0,sizeof(y));
    }}
    hirsel_core_step_leave(ctx);
    hirsel_core_context_free(ctx);
    return 0;
}}"#,
        sites = program.site_bindings()
    );
    for object in [
        program.cranelift_object(NATIVE_TARGET, true, false, false),
        program.llvm_program(NATIVE, false, false, &[entry]),
    ] {
        let scratch = NativeArtifacts::new();
        fs::write(scratch.path().join("input.o"), object).unwrap();
        let valgrind = input_path("HIRSEL_VALGRIND");
        let mut cc = host_compiler(true);
        cc.arg("-I")
            .arg(valgrind.parent().unwrap().parent().unwrap().join("include"));
        let image = link_program_with(&scratch, &caller, cc);
        let control = native_command(&image, true)
            .arg("control")
            .output()
            .unwrap();
        assert_eq!(
            control.status.code(),
            Some(99),
            "{}",
            String::from_utf8_lossy(&control.stderr)
        );
        assert!(
            String::from_utf8_lossy(&control.stderr).contains("depends on uninitialised value")
        );
        let valid = native_command(&image, true).output().unwrap();
        assert!(
            valid.status.success(),
            "{}",
            String::from_utf8_lossy(&valid.stderr)
        );
    }
}

#[test]
fn pqc_private_kernel_refusals() {
    use hirsel_core_program_tests::Checked;
    let sources = [
        ("private conditional", "if x == 0 { x } else { 1 }"),
        (
            "private loop bound",
            "let mut r = 0u64\n for i in 0u64 .. x { r ^= i }\n r",
        ),
        ("private address", "int.widen(data[x])"),
        ("private division", "x / 3"),
        ("possible private overflow", "x + 1"),
        ("unchecked direct call", "ordinary(x)"),
    ];
    for (name, body) in sources {
        let source = format!(
            "fn ordinary(x: u64) -> u64 {{x}}\n@private_kernel\nfn probe(x: u64, data: Bytes) -> u64 {{ {body} }}"
        );
        let checked = Checked::source(&source, None);
        let refusals: Vec<_> = checked
            .product
            .diagnostics
            .iter()
            .filter(|r| {
                checked.product.index.module_path(r.primary.module).package
                    == hirsel_core_program_tests::package("app")
            })
            .collect();
        assert_eq!(refusals.len(), 1, "{name}: {refusals:?}");
        assert_eq!(refusals[0].rule, "CT-1", "{name}: {refusals:?}");
    }
}

#[test]
fn pqc_private_kernel_array_loans() {
    use hirsel_core_program_tests::Checked;

    let prelude = r#"
@private_kernel
fn fill(mut out: Inline[u32, 4], secret: u32) noalloc { out[1] = secret }
@private_kernel
fn forward(mut out: Inline[u32, 4], secret: u32) noalloc { fill(mut out, secret) }
@private_kernel
fn probe(secret: u32, table: Inline[u32, 4], mut scratch: Inline[u32, 4]) -> u32 noalloc {
    forward(mut scratch, secret)
"#;
    for (body, refusal) in [
        ("int.wrapping_add(scratch[1], table[0])", None),
        (
            "if scratch[1] == 0 { 0 } else { 1 }",
            Some("private branch"),
        ),
        ("table[int.widen(scratch[1])]", Some("private")),
        (
            "let mut copy_of_key = table\ncopy_of_key[0] = secret\nint.wrapping_add(table[0], copy_of_key[1])",
            Some("Copy"),
        ),
        (
            "scratch[int.widen(table[0])] = 1; scratch[0]",
            Some("private"),
        ),
    ] {
        let checked = Checked::source(&format!("{prelude}{body}\n}}"), None);
        let diagnostics: Vec<_> = checked
            .product
            .diagnostics
            .iter()
            .filter(|d| {
                checked.product.index.module_path(d.primary.module).package
                    == hirsel_core_program_tests::package("app")
            })
            .collect();
        if let Some(reason) = refusal {
            assert_eq!(diagnostics.len(), 1, "{body}: {diagnostics:?}");
            assert_eq!(diagnostics[0].rule, "CT-1", "{body}: {diagnostics:?}");
            assert!(
                diagnostics[0].message.contains(reason),
                "{body}: {diagnostics:?}"
            );
        } else {
            assert!(diagnostics.is_empty(), "{body}: {diagnostics:?}");
        }
    }
}

#[test]
fn pqc_private_storage_released_on_every_exit() {
    let source = r#"
fn run_case(mode: u64) -> u64 {
    let input: Bytes = [0x53; 17]
    let slot = result.unwrap(ct.from_bytes(input))
    if mode == 1 { fail("leave with a live private slot") }
    if mode == 2 { task.check_cancel() }
    let mut total = 0u64
    if mode == 3 {
        for i in 0u64 .. 4096 { total ^= i }
    }
    ct.wipe(take slot)
    total
}
fn child(take mode: u64) -> u64 { run_case(mode) }
fn cancel_case(tasks: Tasks) -> u64 waits {
    let mut h = task.spawn(tasks, bytes 65536, 2u64, child)
    task.cancel(mut h)
    match task.join(take h) {
        Ok(_) => 0,
        Error(Cancelled(take cause)) => { let _ = take cause; 1 },
        Error(Failed(take cause)) => { let _ = take cause; 2 },
    }
}
"#;
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let symbol = |f| {
        program
            .identity(program.functions[names[f].index()].instance)
            .symbol()
    };
    let caller = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <string.h>
#include "hirsel_core_rt.h"
{sites}
typedef struct {{uint64_t value; uint8_t status;}} Word;
extern Word {run}(HirselCoreContext *,uint64_t,uint64_t);
extern Word {cancel}(HirselCoreContext *,uint64_t,uint64_t);
extern HirselCoreContext *hirsel_core_test_context_new(uint64_t);
extern uint8_t hirsel_core_test_run(HirselCoreContext *,uint8_t (*)(HirselCoreContext*,void*,void*),void*,void*,size_t,size_t);
static unsigned wipes;
extern void __real_hirsel_core_ct_erase(uint8_t *,uint64_t);
void __wrap_hirsel_core_ct_erase(uint8_t *p,uint64_t n) {{
    assert(n == 17);
    for (unsigned i=0; i<n; ++i) assert(p[i] == 0x53);
    __real_hirsel_core_ct_erase(p,n);
    for (unsigned i=0; i<n; ++i) assert(p[i] == 0);
    ++wipes;
}}
static uint8_t cancelled(HirselCoreContext *ctx,void *out,void *in) {{
    *(Word*)out = {cancel}(ctx,0,0);
    return 0;
}}
int main(void) {{
    uint8_t adjacent[19];
    memset(adjacent,0x53,sizeof adjacent);
    __real_hirsel_core_ct_erase(adjacent+1,17);
    assert(adjacent[0] == 0x53 && adjacent[18] == 0x53);
    for(unsigned i=1;i<=17;++i) assert(adjacent[i] == 0);
    for(unsigned mode=0;mode<4;++mode) {{
        HirselCoreContext *ctx=hirsel_core_test_context_new(1u<<20);
        Word result;
        unsigned before=wipes;
        if(mode==2) {{
            uint64_t in=0;
            assert(hirsel_core_test_run(ctx,cancelled,&in,&result,sizeof in,sizeof result)==0);
            assert(result.status==0 && result.value==1);
        }} else {{
            assert(hirsel_core_step_enter(ctx,mode==3 ? 300 : 10000));
            result={run}(ctx,mode,0);
            assert((mode==0) == (result.status==0));
            hirsel_core_step_leave(ctx);
        }}
        assert(wipes == before+1);
        hirsel_core_context_free(ctx);
    }}
    return 0;
}}"#,
        sites = program.site_bindings(),
        run = symbol("run_case"),
        cancel = symbol("cancel_case"),
    );
    let exports = [names["run_case"], names["cancel_case"]];
    for object in [
        program.cranelift_object(NATIVE_TARGET, true, false, false),
        program.llvm_program(NATIVE, false, false, &exports),
    ] {
        let scratch = NativeArtifacts::new();
        fs::write(scratch.path().join("input.o"), object).unwrap();
        let mut cc = host_compiler(false);
        cc.arg("-Wl,--wrap=hirsel_core_ct_erase");
        let binary = link_program_with(&scratch, &caller, cc);
        let run = native_command(&binary, false).output().unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn pqc_private_kernel_kpke_decryption() {
    // ACVP-Server c719d09ba78c58c8a2083f0967c23fafb2e088bc,
    // ML-KEM-encapDecap-FIPS203/internalProjection.json, tgId 2, tcId 26.
    // The first 1152 dk bytes are dkPKE. The remaining fields are c and m.
    let input =
        hirsel_core_program_tests::repo().join("core/core/tests/vectors/mlkem/acvp-pke-26.bin");
    assert_eq!(fs::metadata(&input).unwrap().len(), 1152 + 1088 + 32);
    let (program, names) =
        hirsel_core_program_tests::SourceProgram::core_entries(&["core@1/mlkem_pke/decrypt"]);
    let entry = names["decrypt"];
    let name = program
        .identity(program.functions[entry.index()].instance)
        .symbol();
    let caller = format!(
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <valgrind/memcheck.h>
#include "hirsel_core_rt.h"
{sites}
extern HirselCoreContext *hirsel_core_test_context_new(uint64_t);
extern uint8_t {name}(HirselCoreContext *, const uint8_t *, const uint8_t *, const uint8_t *,
    const uint8_t *, const uint8_t *, const uint8_t *, const uint8_t *,
    uint32_t *, uint32_t *, uint32_t *, uint8_t *, uint64_t);
int main(int argc, char **argv) {{
    assert(argc == 2);
    FILE *f = fopen(argv[1], "rb");
    uint8_t key[1152], c[1088], expected[32], message[32];
    assert(f && fread(key, sizeof key, 1, f) == 1 && fread(c, sizeof c, 1, f) == 1);
    assert(fread(expected, sizeof expected, 1, f) == 1 && fgetc(f) == EOF);
    fclose(f);
    uint32_t product[256], s[256], u[256];
    HirselCoreContext *ctx = hirsel_core_test_context_new(1u << 20);
    assert(ctx && hirsel_core_step_enter(ctx, 2000000));
    VALGRIND_MAKE_MEM_UNDEFINED(key, sizeof key);
    assert({name}(ctx, key, key+384, key+768, c, c+320, c+640, c+960,
                  product, s, u, message, 0) == 0);
    VALGRIND_MAKE_MEM_DEFINED(message, sizeof message);
    assert(memcmp(expected, message, sizeof message) == 0);
    hirsel_core_step_leave(ctx);
    hirsel_core_context_free(ctx);
    return 0;
}}"#,
        sites = program.site_bindings()
    );
    for object in [
        program.cranelift_object(NATIVE_TARGET, true, false, false),
        program.llvm_program(NATIVE, false, false, &[entry]),
    ] {
        let scratch = NativeArtifacts::new();
        fs::write(scratch.path().join("input.o"), object).unwrap();
        let valgrind = input_path("HIRSEL_VALGRIND");
        let mut cc = host_compiler(true);
        cc.arg("-I")
            .arg(valgrind.parent().unwrap().parent().unwrap().join("include"));
        let image = link_program_with(&scratch, &caller, cc);
        let result = native_command(&image, true).arg(&input).output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn pqc_private_kernel_mlkem_vectors() {
    let paths = [
        "core@1/mlkem/keygen_vector",
        "core@1/mlkem/encap_vector",
        "core@1/mlkem/seeded_vector",
        "core@1/mlkem/expanded_vector",
        "core@1/mlkem/expanded_key_ok",
    ];
    let (program, names) = hirsel_core_program_tests::SourceProgram::core_fixture_entries(
        &paths,
        Some(("mlkem", include_str!("mlkem_vectors.hirsel"))),
    );
    let mut caller = program.site_bindings();
    let mut entries = Vec::new();
    for path in paths {
        let name = path.rsplit('/').next().unwrap();
        let entry = names[name];
        let symbol = program
            .identity(program.functions[entry.index()].instance)
            .symbol();
        caller.push_str(&format!("\n#define {name} {symbol}\n"));
        entries.push(entry);
    }
    caller.push_str(include_str!("pqc_mlkem.c"));
    let vectors = hirsel_core_program_tests::repo().join("core/core/tests/vectors/mlkem");
    let input = NativeArtifacts::new();
    let fixture = input.path().join("cases.bin");
    let mut cases = fs::File::create(&fixture).unwrap();
    for file in [
        "keygen.bin",
        "encapsulation.bin",
        "decapsulation.bin",
        "seed-decapsulation.bin",
        "expanded-key-check.bin",
    ] {
        std::io::copy(&mut fs::File::open(vectors.join(file)).unwrap(), &mut cases).unwrap();
    }
    drop(cases);
    for object in [
        program.cranelift_object(NATIVE_TARGET, true, false, false),
        program.llvm_program(NATIVE, false, false, &entries),
    ] {
        let scratch = NativeArtifacts::new();
        fs::write(scratch.path().join("input.o"), object).unwrap();
        let valgrind = input_path("HIRSEL_VALGRIND");
        let mut cc = host_compiler(true);
        cc.arg("-I")
            .arg(valgrind.parent().unwrap().parent().unwrap().join("include"));
        cc.arg("-Wl,--wrap=hirsel_core_ct_erase");
        let binary = link_program_with(&scratch, &caller, cc);
        for trace in [false, true] {
            let mut command = native_command(&binary, trace);
            command.arg(&fixture);
            if trace {
                command.arg("trace");
            }
            let result = command.output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
}
