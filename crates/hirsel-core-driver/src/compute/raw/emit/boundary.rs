use super::*;

pub(in super::super) const FUNCTIONS: &[&str] = &[
    "hc_control",
    "hc_begin",
    "hc_run",
    "hc_detail",
    "hc_release",
    "hc_close",
];

/// The frame adapter of a call takes the transport's four words. An open, step
/// or view takes the state slot as a fifth: `roles` holds each entry's `Role`
/// code of `abi.h`.
pub(super) fn emit(
    out: &mut String,
    roots: &[(usize, &Signature)],
    roles: &[u8],
    input_bytes: u32,
    packet_fixture: bool,
) -> Result<()> {
    writeln!(out, "#define ENTRY_COUNT {}u", roots.len()).unwrap();
    writeln!(out, "#define WIRE_INPUT_BYTES {input_bytes}u").unwrap();
    write!(
        out,
        "static const unsigned char entry_roles[ENTRY_COUNT] = {{"
    )
    .unwrap();
    for role in roles {
        write!(out, "{role},").unwrap();
    }
    out.push_str("};\n");
    out.push_str(include_str!("../abi.h"));
    out.push_str(
        "static enum Status run_entry(unsigned entry, addr input, unsigned length) {\n\
         FrameBytes source = { .data = input, .length = length };\n\
         word detail = 0;\n\
         exchange[0] = (uintptr_t)&source; exchange[1] = WIRE_INPUT_BYTES;\n\
         exchange[2] = (uintptr_t)&result_bytes; exchange[3] = (uintptr_t)&detail;\n",
    );
    if roles.iter().any(|&role| role != 0) {
        out.push_str("exchange[4] = (uintptr_t)&state_slot;\n");
    }
    if packet_fixture {
        out.push_str(
            "word send = (uintptr_t)&packet_grants[0], receive = (uintptr_t)&packet_grants[1];\n\
             if (entry_roles[entry] == OPEN) {\n\
                 if (packet_grants[0].live != 1 || packet_grants[1].live != 1) return BAD_ARGUMENT;\n\
                 exchange[5] = (uintptr_t)&send; exchange[6] = (uintptr_t)&receive;\n\
             }\n",
        );
    }
    out.push_str("switch(entry) {\n");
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
         return OK; }\n",
    );
    Ok(())
}
