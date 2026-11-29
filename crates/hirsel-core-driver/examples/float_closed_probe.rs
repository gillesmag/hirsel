//! Link a native FMA probe with private helper objects using the PACK-2 module linker.
//! The control module supplies the host ABI, target and program-root signature.
use hirsel_native_link::module_link;
hirsel_guard::install!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [control, output, objects @ ..] = args.as_slice() else {
        return Err("expected a control module, output module and probe objects".into());
    };
    if objects.is_empty() {
        return Err("expected a probe object defining the program root named probe".into());
    }
    let control = std::fs::read(control)?;
    let module =
        hirsel_mod::Module::parse(&control).map_err(|e| format!("control module: {e:?}"))?;
    let mut entries = module.entries();
    if entries.len() != 1 {
        return Err("expected a single program root in the control module".into());
    }
    let entry = entries.next().ok_or("missing program root")?;
    let inputs = objects
        .iter()
        .map(std::fs::read)
        .collect::<Result<Vec<_>, _>>()?;
    let inputs: Vec<_> = inputs.iter().map(Vec::as_slice).collect();
    let mut header = module.header;
    header.coreir = hirsel_core_ids::ContentHash::of_parts("float probe", inputs.iter().copied());
    let root = module_link::Root {
        role: entry.role,
        identity: Some(entry.identity),
        symbol: "probe",
        descriptor: None,
        signature: entry.signature,
        waits: false,
    };
    let image =
        module_link::link(header, &inputs, &[root], module.sites().to_vec(), None)?.encode();
    let linked = hirsel_mod::Module::parse(&image).map_err(|e| format!("linked probe: {e:?}"))?;
    if linked.imports().len() != 0 {
        return Err("FMA probe has host imports".into());
    }
    std::fs::write(output, image)?;
    Ok(())
}
