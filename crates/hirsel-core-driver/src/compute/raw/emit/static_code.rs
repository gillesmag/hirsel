use super::*;

pub(super) fn emit(module: &Module, revisions: &Revisions, out: &mut String) -> Result<()> {
    // The revision word is the carrier's distance from the descriptor, as in
    // every engine. The code word stays the function itself: C has no constant
    // for a function's distance from data, and this engine reads it back plainly.
    out.push_str(
        "typedef struct { word length; unsigned char bytes[32]; } Revision;\n\
         typedef struct { void (*code)(word); unsigned pad; word length, revision; } CodePrefix;\n\
         _Static_assert(sizeof(CodePrefix) == 24 && sizeof(Revision) == 40, \"described code layout\");\n",
    );
    let mut descriptors = BTreeMap::new();
    for body in module.functions.iter().filter_map(|f| f.body.as_ref()) {
        for inst in &body.insts {
            if let Inst::DescriptorRef {
                function, identity, ..
            } = *inst
            {
                descriptors.insert(function, identity);
            }
        }
    }
    for (function, identity) in descriptors {
        let n = function.0;
        let bytes = module.statics[identity.index()]
            .literal_bytes()
            .ok_or_else(|| io::Error::other("compute code identity has no literal bytes"))?;
        let root = module.revision_root(function);
        let revision = match root {
            RevisionRoot::Item(root) => revisions.get(&root).copied().ok_or_else(|| {
                io::Error::other(format!(
                    "compute code revision unavailable for {}",
                    root.definition
                ))
            })?,
            RevisionRoot::Intrinsic(root) => intrinsic_revision(&root),
        };
        let identity = bytes.len().max(1);
        // The carrier follows the identity at the next word boundary.
        let carrier = 24 + identity.next_multiple_of(8);
        write!(
            out,
            "static const struct {{ CodePrefix prefix; unsigned char identity[{identity}]; Revision carrier; }} descriptor{n} = {{{{enter{n}, 0, {}u, {carrier}u}}, ",
            bytes.len()
        )
        .unwrap();
        // Each literal is sized exactly, so it carries no NUL; an empty
        // identity keeps its one zero byte.
        literal(out, &bytes);
        write!(out, ", {{32u, ").unwrap();
        literal(out, &revision.0);
        writeln!(
            out,
            "}}}};\n_Static_assert(__builtin_offsetof(__typeof__(descriptor{n}), carrier) == {carrier}, \"revision carrier distance\");"
        )
        .unwrap();
    }
    Ok(())
}
