use super::*;

pub(super) fn verify() {
    let source = include_str!("../../../../bench/float-simd/entry/main.hirsel");
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let function = &program.functions[names["fp_checks"].index()];
    let symbol = program.identity(function.instance).symbol();
    let scratch = NativeArtifacts::new();
    fs::write(
        scratch.path().join("input.o"),
        program.verified_cranelift_object(NATIVE, None),
    )
    .unwrap();
    let caller = format!(
        r#"
#include <stdint.h>
#include <stdio.h>
#include "hirsel_core_rt.h"
{sites}
typedef struct {{ uint8_t status_bits, failure; }} ProbeResult;
extern ProbeResult {symbol}(HirselCoreContext *, uint64_t, uint64_t);
static uint8_t enter(HirselCoreContext *ctx, const HirselCoreProcessConfig *cfg, HirselCoreMainResult *out) {{
    ProbeResult probe = {symbol}(ctx, hirsel_core_entry_grant(cfg, 2, 0), 0);
    out->kind = probe.status_bits ? 2 : 0;
    out->exit = probe.status_bits;
    return probe.failure;
}}
static uint64_t fpcr(void) {{
    uint64_t value;
    __asm__ volatile("mrs %0, fpcr" : "=r"(value));
    return value;
}}
int main(void) {{
    uint64_t hostile = 0x01c00000;
    __asm__ volatile("msr fpcr, %0\n\tisb" : : "r"(hostile));
    HirselCoreEntryRequirement clock = {{.kind = 2}};
    HirselCoreOsConfig cfg = {{
        .root_limit = 1 << 20, .grant_mask = 1 << 2, .parameters = &clock, .parameters_len = 1
    }};
    HirselCoreView name = {{ (const uint8_t *)"clock", 5 }};
    uint8_t status = hirsel_core_os_run(&cfg, &name, enter);
    uint64_t after = fpcr();
    printf("guest exit %u, caller FPCR %08llx\n", status, (unsigned long long)after);
    return after == hostile ? status : 16;
}}
"#,
        sites = program.site_bindings(),
    );
    let binary = link_program(&scratch, &caller);
    let output = native_command(&binary, false).output().unwrap();
    print!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "hostile FPCR: {:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}
