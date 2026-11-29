use super::*;

pub(in super::super) const FUNCTIONS: &[&str] = &[
    "hc_control",
    "hc_begin",
    "hc_run",
    "hc_detail",
    "hc_release",
];

pub(super) fn emit(
    out: &mut String,
    roots: &[(usize, &Signature)],
    input_bytes: u32,
) -> Result<()> {
    writeln!(out, "#define ENTRY_COUNT {}u", roots.len()).unwrap();
    writeln!(out, "#define WIRE_INPUT_BYTES {input_bytes}u").unwrap();
    out.push_str(include_str!("../abi.h"));
    out.push_str(
        "typedef struct { addr data; unsigned pad; word length, capacity; } FrameBytes;\n\
         static enum Status run_entry(unsigned entry, addr input, unsigned length, addr *out, unsigned *size) {\n\
         FrameBytes source = { .data = input, .length = length }, result = {0};\n\
         word detail = 0;\n\
         exchange[0] = (uintptr_t)&source; exchange[1] = WIRE_INPUT_BYTES;\n\
         exchange[2] = (uintptr_t)&result; exchange[3] = (uintptr_t)&detail;\n\
         switch(entry) {\n",
    );
    for (id, (function, _)) in roots.iter().enumerate() {
        writeln!(out, "case {id}: enter{function}(0); break;").unwrap();
    }
    out.push_str(
        "default: __builtin_unreachable(); }\n\
         while (invocation.top && !stopped()) invocation.top->resume(invocation.top);\n\
         if (stopped() || invocation.failed) return OK;\n\
         unsigned kind = exchange[0];\n\
         if (kind == WIRE_LIMIT) return WIRE_LIMIT;\n\
         if (kind) { boundary.refusal = (DetailRecord){.kind = kind, .a = detail}; return BAD_FRAME; }\n\
         *out = result.length ? result.data : 0; *size = (unsigned)result.length; return OK; }\n",
    );
    Ok(())
}
