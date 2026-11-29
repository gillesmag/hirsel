use super::*;

pub(super) fn emit(module: &Module, revisions: &Revisions, out: &mut String) -> Result<()> {
    out.push_str(
        "typedef struct { const unsigned char *data; unsigned pad; word length, capacity; } Revision;\n\
         typedef struct { void (*code)(word); unsigned pad; word length; const Revision *revision; } CodePrefix;\n\
         _Static_assert(sizeof(CodePrefix) == 24 && sizeof(Revision) == 24, \"described code layout\");\n",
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
        write!(out, "static const unsigned char revision{n}[32] = {{").unwrap();
        for byte in revision.0 {
            write!(out, "{byte},").unwrap();
        }
        writeln!(out, "}};").unwrap();
        writeln!(
            out,
            "static const Revision revision_carrier{n} = {{revision{n}, 0, 32, 0}};"
        )
        .unwrap();
        write!(
            out,
            "static const struct {{ CodePrefix prefix; unsigned char identity[{}]; }} descriptor{n} = {{{{enter{n}, 0, {}u, &revision_carrier{n}}}, {{",
            bytes.len().max(1),
            bytes.len()
        ).unwrap();
        if bytes.is_empty() {
            write!(out, "0").unwrap();
        }
        for byte in bytes {
            write!(out, "{byte},").unwrap();
        }
        writeln!(out, "}}}};").unwrap();
    }
    Ok(())
}
