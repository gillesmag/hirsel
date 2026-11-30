use super::{CheckProduct, Path, R, coreir, write_output};

pub(super) fn write(
    product: &CheckProduct,
    module: &str,
    names: &[String],
    output: &Path,
) -> R<()> {
    let (linked, roots) = coreir::link(product, module, names)?;
    hirsel_core_ir::wf::module(&linked)?;
    let sources = product
        .native_sources(&linked.items)
        .map_err(|e| e.to_string())?;
    let positions = sources.positions();
    write_output(output, |file| {
        use std::io::Write;
        writeln!(
            file,
            "function\tloop_headers\tblock\tinstruction\tsite\tkind\tstatus\tfact"
        )
        .map_err(|e| e.to_string())?;
        hirsel_core_ir::residue::report(&linked, &roots, |row| {
            let site = row
                .anchor
                .and_then(|a| positions.position(&linked.items[a.item.index()], a.start))
                .map_or_else(|| "-".into(), |(f, l, c)| format!("{}:{l}:{c}", f.path));
            let name = linked.render_instance(linked.functions[row.function.index()].instance);
            let headers = row
                .headers
                .iter()
                .map(|h| format!("b{h}"))
                .collect::<Vec<_>>()
                .join(",");
            writeln!(
                file,
                "{name}\t{headers}\tb{}\t{}\t{site}\t{}\t{}\t{}",
                row.block,
                row.instruction
                    .map_or_else(|| "term".to_string(), |i| i.to_string()),
                row.kind,
                if row.proven { "implied" } else { "open" },
                row.fact
            )
        })
        .map_err(|e| e.to_string())
    })
}
