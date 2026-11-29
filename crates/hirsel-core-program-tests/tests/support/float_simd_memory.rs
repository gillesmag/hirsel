use super::*;

pub(super) fn source(shape: Shape) -> String {
    let Shape { width, lanes } = shape;
    let packet = shape.packet('f');
    let extent = lanes + 1;
    format!(
        r#"
fn memory_load(backing: Inline[f{width}, {extent}], at: u64) -> u64 {{
    let packet: {packet} = inline.lanes(backing, at)
    {load_result}
}}

fn memory_store(mut backing: Inline[f{width}, {extent}], at: u64, again: u64) {{
    let packet: {packet} = simd.splat(float.from_bits{width}(100u{width}))
    inline.set_lanes(mut backing, at, packet)
    if again != 0 {{
        let other: {packet} = simd.splat(float.from_bits{width}(200u{width}))
        inline.set_lanes(mut backing, again, other)
    }}
}}

fn memory_metered(mut backing: Inline[f{width}, {extent}]) {{
    let packet: {packet} = simd.splat(1.0f{width})
    inline.set_lanes(mut backing, 1, packet)
}}
"#,
        load_result = {
            let bits = format!("float.to_bits{width}(simd.extract(packet, {}))", lanes - 1);
            if width == 32 {
                format!("int.widen({bits})")
            } else {
                bits
            }
        },
    )
}

pub(super) fn caller(
    program: &hirsel_core_program_tests::SourceProgram,
    names: &std::collections::HashMap<String, FuncId>,
    shape: Shape,
) -> String {
    let symbol = |name: &str| {
        program
            .identity(program.functions[names[name].index()].instance)
            .symbol()
    };
    format!(
        r#"
#include <sys/mman.h>
#include <unistd.h>
#include <string.h>
typedef uint{width}_t Word;
typedef struct {{ uint64_t value; uint8_t status; }} ResultWord;
extern ResultWord {load}(HirselCoreContext *, Word *, uint64_t, uint64_t);
extern uint8_t {store}(HirselCoreContext *, Word *, uint64_t, uint64_t, uint64_t);
extern uint8_t {metered}(HirselCoreContext *, Word *, uint64_t);

static void check_cause(HirselCoreContext *ctx, uint8_t kind) {{
    HirselCoreCauseCell *cell = hirsel_core_causes_take(ctx);
    assert(cell && !hirsel_core_cause_next(cell));
    const HirselCoreCause *cause = hirsel_core_cause_value(cell);
    assert(hirsel_core_cause_kind(cause) == kind && cause->site);
    hirsel_core_causes_drop(cell);
}}

static void check_memory(void) {{
    size_t page = sysconf(_SC_PAGESIZE);
    uint8_t *pages = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    assert(pages != MAP_FAILED && mprotect(pages + page, page, PROT_NONE) == 0);
    Word *backing = (Word *)(pages + page) - ({lanes} + 1);
    Word before[{lanes} + 1], after[{lanes} + 1];
    for (size_t i = 0; i <= {lanes}; i++) before[i] = i + 1;
    after[0] = before[0];
    for (size_t i = 1; i <= {lanes}; i++) after[i] = 100;
    memcpy(backing, before, sizeof before);

    HirselCoreContext *ctx = hirsel_core_test_context_new(4096);
    ResultWord observed = {load}(ctx, backing, 1, 0);
    assert(!observed.status && observed.value == {lanes} + 1);
    assert({store}(ctx, backing, UINT64_MAX, 0, 0) == 1);
    check_cause(ctx, 1);
    assert(memcmp(backing, before, sizeof before) == 0);
    hirsel_core_context_free(ctx);

    ctx = hirsel_core_test_context_new(4096);
    assert({store}(ctx, backing, 1, 2, 0) == 1);
    check_cause(ctx, 1);
    assert(memcmp(backing, after, sizeof before) == 0);
    hirsel_core_context_free(ctx);

    memcpy(backing, before, sizeof before);
    ctx = hirsel_core_test_context_new(4096);
    assert(hirsel_core_step_enter(ctx, 1));
    assert({metered}(ctx, backing, 0) == 1);
    check_cause(ctx, 7);
    hirsel_core_step_leave(ctx);
    assert(memcmp(backing, before, sizeof before) == 0);
    hirsel_core_context_free(ctx);

    ctx = hirsel_core_test_context_new(4096);
    assert(hirsel_core_step_enter(ctx, 2));
    assert({metered}(ctx, backing, 0) == 0);
    hirsel_core_step_leave(ctx);
    for (size_t i = 1; i <= {lanes}; i++) after[i] = UINT64_C({one_bits});
    assert(memcmp(backing, after, sizeof before) == 0);

    hirsel_core_context_free(ctx);
    assert(munmap(pages, 2 * page) == 0);
}}
"#,
        width = shape.width,
        one_bits = if shape.width == 32 {
            0x3f80_0000u64
        } else {
            0x3ff0_0000_0000_0000
        },
        lanes = shape.lanes,
        load = symbol("memory_load"),
        store = symbol("memory_store"),
        metered = symbol("memory_metered"),
    )
}
