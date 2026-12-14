//! Diagnostic runner: profile instructions and export semantic results for comparison.
use hirsel_core_driver::{CheckRequest, Driver, LibraryInput, Meter, PackageProduct};
use hirsel_core_ids::cost;
use hirsel_intern::instructions::InstructionCounter;
use serde_json::json;
use std::path::{Path, PathBuf};
#[cfg(feature = "mimalloc")]
hirsel_guard::install!(hirsel_core_driver::working_sets::MiMalloc: hirsel_core_driver::working_sets::MiMalloc);
#[cfg(not(feature = "mimalloc"))]
hirsel_guard::install!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() == 3 && args[0] == "produce" {
        let cache = Path::new(&args[1]);
        let mut meter = Meter::new(false);
        PackageProduct::bundled(hirsel_compiler_id::IDENTITY, cache, &mut meter)?;
        let mut inputs: hirsel_core_resolve::CorpusManifest =
            serde_json::from_slice(&std::fs::read(&args[2])?)?;
        inputs
            .packages
            .retain(|p| ["core", "std"].contains(&p.package.name.as_str()));
        Driver::new(hirsel_compiler_id::IDENTITY).check_reachable_with_product(
            CheckRequest {
                manifest: None,
                inputs,
                entry: None,
                store: cache.join("prepare"),
                library: LibraryInput::Sources,
            },
            cache,
            &mut meter,
        )?;
        return Ok(());
    }
    if args.len() < 3 {
        return Err("usage: check_cost <inputs.json> <new-store> <output.json> [--profile] [--instances <entry>] [--product <cache> --entry <entry>]; or produce <cache> <inputs.json>".into());
    }
    if args.iter().any(|a| a == "--profile") {
        let counter = InstructionCounter::open()?;
        cost::start(move || counter.read())?;
    }
    let request = CheckRequest {
        manifest: None,
        inputs: serde_json::from_slice(&std::fs::read(&args[0])?)?,
        store: PathBuf::from(&args[1]),
        library: LibraryInput::Sources,
        entry: if let Some(at) = args.iter().position(|a| a == "--entry") {
            Some(
                hirsel_core_ids::DefPath::from_full(args.get(at + 1).ok_or("missing entry")?)
                    .ok_or("invalid entry")?,
            )
        } else {
            None
        },
    };
    let mut meter = Meter::new(true);
    let product = if let Some(at) = args.iter().position(|a| a == "--product") {
        Driver::new(hirsel_compiler_id::IDENTITY).check_reachable_with_product(
            request,
            Path::new(args.get(at + 1).ok_or("missing product cache")?),
            &mut meter,
        )?
    } else {
        Driver::new(hirsel_compiler_id::IDENTITY).check(request, &mut meter)?
    };
    let instances = if let Some(at) = args.iter().position(|a| a == "--instances") {
        let entry =
            hirsel_core_ids::DefPath::from_full(args.get(at + 1).ok_or("missing instance entry")?)
                .ok_or("invalid instance entry")?;
        Some(product.instances(
            [hirsel_core_ir::Identity::plain(entry)],
            hirsel_core_driver::InstanceLimit::fixed(65_536),
        ))
    } else {
        None
    };
    let profile = cost::finish();
    if let Some(ref error) = profile.counter_refusal {
        return Err(error.clone().into());
    }
    let definitions_by_path: std::collections::BTreeMap<_, _> = product
        .index
        .definitions()
        .map(|(id, definition)| (product.index.definition_path(id), definition))
        .collect();
    let definitions = product.definitions.values().map(|d| {
        let ir = d.ir()?;
        let definition = definitions_by_path[&d.definition];
        let file = product
            .files
            .iter()
            .find(|f| Some(f.file) == definition.site.source)
            .expect("checked definition site has a source file");
        let item = file.syntax.item(definition.site.item as usize);
        let mut instance_refs = Vec::new();
        let mut instance_bodies = Vec::new();
        for function in &ir.functions {
            let key = &ir.instances[function.instance.index()];
            instance_refs.push(format!("{key:?}"));
            if function.body.is_some() { instance_bodies.push(format!("{key:?}")); }
        }
        let mut syntax_kinds = std::collections::BTreeMap::<String, u64>::new();
        for node in &item.tree.nodes[item.range.nodes.start as usize..item.range.nodes.end as usize] {
            *syntax_kinds.entry(format!("{:?}", node.kind)).or_default() += 1;
        }
        let mut payload = Vec::new();
        hirsel_core_ids::encoding::write_fixed(&mut payload, &(ir, &d.check.template)).unwrap();
        Ok(json!({
            "definition": d.definition.to_string(),
            "source": item.source_text(),
            "syntax_kinds":syntax_kinds,
            "complete": d.check.function.is_some() && d.check.gaps.is_empty() && d.check.refusals.is_empty(),
            "refusals": d.check.refusals,
            "gaps": d.check.gaps.iter().map(|g| json!({"what": g.what, "site":g.site})).collect::<Vec<_>>(),
            "nodes": d.check.counts.nodes,
            "calls": d.check.counts.calls,
            "places": d.check.counts.places,
            "types": d.check.counts.types,
            "ir_bytes": d.check.counts.bytes,
            "publication_payload_bytes": payload.len(),
            "publication_payload_hash": format!("{:?}", hirsel_core_ids::ContentHash::of_bytes(&payload)),
            "template": d.check.template.is_some(),
            "key": {
                "body":d.key.body, "lookups":d.key.lookups,
                "signatures":d.key.signatures,
            },
            "instance_references": instance_refs,
            "instance_bodies": instance_bodies,
            "ir": hirsel_core_ir::text::print(ir),
        }))
    }).collect::<std::io::Result<Vec<_>>>()?;
    std::fs::write(
        Path::new(&args[2]),
        serde_json::to_vec_pretty(&json!({
            "profile":profile, "metrics":meter.result, "definitions":definitions,
            "instances":instances.as_ref().map(|result| match result {
                Ok(keys) => json!({"keys":keys}),
                Err(stop) => json!({"stop":format!("{stop:?}")}),
            }),
            "diagnostics":product.machine_diagnostics()?, "incomplete":product.machine_incomplete()?,
        }))?,
    )?;
    Ok(())
}
