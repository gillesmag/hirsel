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
        "static enum Status run_entry(unsigned entry, addr input, unsigned length, addr *out, unsigned *size) {\n\
         (void)input; (void)out; (void)size;\n\
         if (length) { boundary.refusal.kind = TRAILING; return BAD_FRAME; }\n\
         switch(entry) {\n",
    );
    for (id, (function, sig)) in roots.iter().enumerate() {
        if !sig.params.is_empty() || sig.dest.is_some() || !sig.results.is_empty() {
            return Err(io::Error::other(
                "compute frame codec is unavailable for this signature",
            ));
        }
        writeln!(out, "case {id}: enter{function}(0); break;").unwrap();
    }
    out.push_str(
        "default: __builtin_unreachable(); }\n\
         while (invocation.top && !stopped()) invocation.top->resume(invocation.top);\n\
         return OK; }\n",
    );
    Ok(())
}
