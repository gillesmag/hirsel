use hirsel_core_driver::{CheckRequest, Driver, LibraryInput, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::Identity;
use std::collections::BTreeMap;
use std::path::Path;

/// Bug class: the compute ABI describes a codec-derivable type differently from
/// `std.codec.of()`, so a host decodes a value with the wrong schema. Oracle: the schema
/// bytes `std.codec.of()` writes on the evaluator. A vector shape also has the schema and
/// fingerprint of `Inline[T, n]` on both sides (SEM-11): a vector codec family of its own
/// would stop reading rows written as the array.
#[test]
fn codec_derivable_types_compute_abi_parity() {
    use hirsel_core_layout::Vector;
    use hirsel_sdk::Schema;
    use std::fmt::Write as _;

    let mut types: Vec<(String, String)> = vec![
        ("unit".into(), "()".into()),
        ("bool".into(), "bool".into()),
        ("char".into(), "char".into()),
        ("u8".into(), "u8".into()),
        ("u16".into(), "u16".into()),
        ("u32".into(), "u32".into()),
        ("u64".into(), "u64".into()),
        ("i8".into(), "i8".into()),
        ("i16".into(), "i16".into()),
        ("i32".into(), "i32".into()),
        ("i64".into(), "i64".into()),
        ("f32".into(), "f32".into()),
        ("f64".into(), "f64".into()),
        ("string".into(), "String".into()),
        ("bytes".into(), "Bytes".into()),
        ("list".into(), "List[u32]".into()),
        ("option".into(), "Option[u32]".into()),
        ("map".into(), "Map[String, u32]".into()),
        ("result".into(), "Result[u32, String]".into()),
        ("result_never".into(), "Result[u8, Never]".into()),
        ("tuple".into(), "(u8, String)".into()),
        ("inline_empty".into(), "Inline[u8, 0]".into()),
        (
            "inline_nested_simd".into(),
            "Inline[Simd[f32, 4], 2]".into(),
        ),
        ("rec".into(), "Rec".into()),
        ("sum".into(), "Sum".into()),
        ("via".into(), "Via".into()),
        ("simd_rec".into(), "SimdRec".into()),
    ];
    let mut simd_pairs: Vec<(String, String)> = Vec::new();
    for v in Vector::ALL {
        let lane = v.lane().name();
        let n = v.lanes();
        let simd_name = format!("simd_{lane}x{n}");
        let arr_name = format!("inline_{lane}x{n}");
        types.push((simd_name.clone(), format!("Simd[{lane}, {n}]")));
        types.push((arr_name.clone(), format!("Inline[{lane}, {n}]")));
        simd_pairs.push((simd_name, arr_name));
    }

    let mut source = String::from(
        r#"pub type Rec: codec { a: u32, b: String }
pub type Sum: codec = One | Two(u64, bool)
pub opaque type Via: codec via u64(to: via_to, from: via_from) { n: u64 }
fn via_to(x: Via) -> View[u64] in x { view x.n }
fn via_from(take n: u64) -> Result[Via, ()] { Ok(Via(n: n)) }
pub type SimdRec: codec { tag: u8, lanes: Simd[f32, 4] }
fn append_entry[T](mut out: Bytes, c: std.codec.Codec[T]) {
    let mut schema: Bytes = list.new()
    result.unwrap(std.codec.schema(c, mut schema))
    std.codec.put_u32(mut out, int.narrow(list.len(schema)))
    list.append(mut out, schema)
    let fp = option.unwrap(std.codec.fingerprint(c))
    for i in 0u64 .. 32u64 {
        list.push(mut out, fp[i])
    }
}
"#,
    );
    for (name, ty) in &types {
        writeln!(
            source,
            "pub fn id_{name}(take x: {ty}) -> {ty} {{ take x }}"
        )
        .unwrap();
    }
    source.push_str(
        "pub fn std_schemas(out: Stdout, vendor: places.Hub[Sum, Rec]) -> Result[(), Exit] waits {\n    let mut buf: Bytes = list.new()\n",
    );
    for (name, ty) in &types {
        writeln!(
            source,
            "    let c_{name}: std.codec.Codec[{ty}] = std.codec.of()\n    append_entry(mut buf, c_{name})"
        )
        .unwrap();
    }
    source.push_str("    result.unwrap(stdout.write_bytes(out, buf))\n    Ok(())\n}\n");

    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut meter = Meter::new(false);
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let library = CheckRequest::libraries(&libraries, &dir.path().join("image")).unwrap();
    let (checked, image) = driver.produce_image(library, &mut meter).unwrap();
    let image = image.unwrap_or_else(|| panic!("{:?}", checked.diagnostics));
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(app.join("main.hirsel"), &source).unwrap();
    let mut request = CheckRequest::program(&app, &libraries, &dir.path().join("check")).unwrap();
    let root_package = package("local/app");
    request
        .inputs
        .packages
        .retain(|p| p.package == root_package);
    request.entry = None;
    request.library = LibraryInput::Image(image);

    let roots: Vec<_> = types
        .iter()
        .map(|(name, _)| DefPath::from_full(&format!("local/app@1/main/id_{name}")).unwrap())
        .collect();
    let descriptor = driver
        .check_compute(
            request.clone(),
            &root_package,
            &roots,
            None,
            &[],
            None,
            &mut meter,
        )
        .unwrap();
    let by_name: BTreeMap<_, _> = descriptor
        .exports
        .iter()
        .map(|e| (e.definition.0.name.clone(), e))
        .collect();

    // Evaluate `std_schemas` on the evaluator to obtain the oracle schema bytes and
    // storage fingerprints from `std.codec.of()`.
    let mut eval_req = request.clone();
    let entry = DefPath::from_full("local/app@1/main/std_schemas").unwrap();
    eval_req.entry = Some(entry.clone());
    let checked = driver.check(eval_req, &mut meter).unwrap();
    assert!(
        checked.accepted(),
        "std_schemas check failed: {:?} {:?} {:?}",
        checked.diagnostics,
        checked.resources,
        checked.incomplete
    );
    let slots = &checked.entry_decl(&entry).unwrap().parameters;
    assert!(slots[0].hub.is_none());
    assert_eq!(slots[1].name, "vendor");
    let vendor = slots[1].hub.as_ref().unwrap();
    let root = Identity::plain(entry);
    let units = checked
        .units(
            [root.clone()],
            hirsel_core_driver::InstanceLimit::fixed(100_000),
        )
        .unwrap();
    let mut revisions: hirsel_core_eval::Revisions = units
        .revisions()
        .unwrap()
        .into_iter()
        .map(|(id, rev)| (id.digest(), rev))
        .collect();
    if let Some(rev) = units.revision(&root) {
        revisions.insert(root.digest(), rev);
    }
    let modules = units.modules().unwrap();
    let (module, function) = hirsel_core_materialize::join(&modules, &root).unwrap();
    hirsel_core_ir::wf::module(&module).unwrap();
    let sig = &module.signatures[module.functions[function.index()].signature.index()];
    let layouts = hirsel_core_layout::compute(&module.types).unwrap();
    let dest_size = sig
        .dest
        .map(|d| match &layouts[d.index()].layout {
            hirsel_core_layout::Layout::Fixed(l) => l.size as usize,
            _ => panic!("expected fixed dest layout"),
        })
        .unwrap_or(0);
    let mut destination = vec![0u8; dest_size];
    let report = hirsel_core_eval::run_entry(
        &module,
        function,
        &[0, 0],
        u64::MAX,
        hirsel_core_eval::Nans::Canonical,
        (dest_size > 0).then_some(destination.as_mut_slice()),
        1_000_000_000,
        &revisions,
        false,
        &[],
        None,
        None,
    )
    .0;
    assert!(
        matches!(report.outcome, hirsel_core_eval::Outcome::Returned(_)),
        "std_schemas evaluation failed: {:?}",
        report.outcome
    );
    let raw = &report.stdout;

    let mut at = 0usize;
    let mut std_results: BTreeMap<String, (Vec<u8>, [u8; 32])> = BTreeMap::new();
    for (name, _) in &types {
        let len = u32::from_le_bytes(raw[at..at + 4].try_into().unwrap()) as usize;
        at += 4;
        let schema_bytes = raw[at..at + len].to_vec();
        at += len;
        let fp: [u8; 32] = raw[at..at + 32].try_into().unwrap();
        at += 32;

        let export = by_name[&format!("id_{name}")];
        let oracle = Schema::read(&schema_bytes)
            .unwrap_or_else(|e| panic!("{name}: Schema::read failed: {e}"));
        assert_eq!(
            export.parameters[0], oracle,
            "{name}: compute ABI schema differs from std.codec.of()"
        );
        assert_eq!(
            export.parameters[0].to_bytes().unwrap(),
            schema_bytes,
            "{name}: canonical checked schema bytes differ from std.codec.schema"
        );
        std_results.insert(name.clone(), (schema_bytes, fp));
    }
    assert_eq!(at, raw.len());
    assert_eq!(vendor.argument, std_results["sum"].0);
    assert_eq!(vendor.result, std_results["rec"].0);

    for (simd_name, arr_name) in &simd_pairs {
        assert_eq!(
            by_name[&format!("id_{simd_name}")].parameters[0],
            by_name[&format!("id_{arr_name}")].parameters[0],
            "{simd_name} vs {arr_name}: compute ABI schema mismatch"
        );
        assert_eq!(
            std_results[simd_name].0, std_results[arr_name].0,
            "{simd_name} vs {arr_name}: std.codec.schema mismatch"
        );
        assert_eq!(
            std_results[simd_name].1, std_results[arr_name].1,
            "{simd_name} vs {arr_name}: std.codec.fingerprint mismatch"
        );
    }
}
