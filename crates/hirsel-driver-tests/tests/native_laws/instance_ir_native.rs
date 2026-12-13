#[test]
fn scalar_core_instances_match_closed_bodies() {
    fn close(source: &str, name: &str, parameters: &str, types: &[&str]) -> String {
        let start = source
            .find(&format!("pub fn {name}[{parameters}]"))
            .unwrap();
        let open = start + source[start..].find('{').unwrap();
        let mut depth = 0;
        let end = source[open..]
            .char_indices()
            .find_map(|(i, c)| {
                if c == '{' {
                    depth += 1;
                }
                if c == '}' {
                    depth -= 1;
                }
                (depth == 0).then_some(open + i + 1)
            })
            .unwrap();
        let source =
            source[start..end].replace(&format!("{name}[{parameters}]"), &format!("{name}_closed"));
        let mut out = String::new();
        let mut word = String::new();
        for c in source.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
            } else {
                out.push_str(if types.contains(&word.as_str()) {
                    "u64"
                } else {
                    &word
                });
                word.clear();
                out.push(c);
            }
        }
        out
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let core = dir.path().join("core");
    std::fs::create_dir(&core).unwrap();
    for entry in std::fs::read_dir(root.join("core/core")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "hirsel") {
            let mut text = std::fs::read_to_string(&path).unwrap();
            let closed = match path.file_stem().unwrap().to_str().unwrap() {
                "list" => close(&text, "sum", "T: integer", &["T"]),
                "map" => close(&text, "get", "K: key, V", &["K", "V"]),
                _ => String::new(),
            };
            text.push('\n');
            text.push_str(&closed);
            std::fs::write(core.join(path.file_name().unwrap()), text).unwrap();
        }
    }
    let mut request = source_request(
        "fn run(m:Map[u64,u64],xs:List[u64])->u64 {let a=list.sum(xs);let b=list.sum_closed(xs);let _=map.get(m,0u64);let _=map.get_closed(m,0u64);a+b}",
        dir.path(),
    );
    request.entry = None;
    request.inputs.packages[1] = PackageManifest::directory(&core, package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let reached = product
        .reachable(
            &DefPath::from_full("app@1/main/run").unwrap(),
            hirsel_core_driver::InstanceLimit::fixed(65536),
        )
        .unwrap();
    assert!(
        reached.accepted(),
        "{:?}",
        reached
            .first_stops
            .iter()
            .map(|s| &s.construct)
            .collect::<Vec<_>>()
    );
    for (module, name, types) in [
        ("list", "sum", vec!["u64"]),
        ("map", "get", vec!["u64", "u64"]),
    ] {
        let definition = DefPath::from_full(&format!("core@1/{module}/{name}")).unwrap();
        let key = materialized(&reached).named(&definition, &types).unwrap();
        let closed = hirsel_core_ir::Identity::plain(
            DefPath::from_full(&format!("core@1/{module}/{name}_closed")).unwrap(),
        );
        let a = materialized(&reached).get(&key).ir().unwrap();
        let b = materialized(&reached).get(&closed).ir().unwrap();
        let find = |m: &Module, k: &hirsel_core_ir::Identity| {
            m.functions
                .iter()
                .position(|f| &m.identity(f.instance) == k)
                .unwrap()
        };
        let af = &a.functions[find(a, &key)];
        let bf = &b.functions[find(b, &closed)];
        let sa = &a.signatures[af.signature.index()];
        let sb = &b.signatures[bf.signature.index()];
        assert_eq!(sa.results, sb.results, "{name} result");
        assert_eq!(sa.dest.is_some(), sb.dest.is_some());
        assert_eq!(
            sa.params
                .iter()
                .map(std::mem::discriminant)
                .collect::<Vec<_>>(),
            sb.params
                .iter()
                .map(std::mem::discriminant)
                .collect::<Vec<_>>()
        );
        let ab = af.body.as_ref().unwrap();
        let bb = bf.body.as_ref().unwrap();
        assert_eq!(ab.slots.len(), bb.slots.len(), "{name} slots");
        assert_eq!(
            ab.insts
                .iter()
                .map(std::mem::discriminant)
                .collect::<Vec<_>>(),
            bb.insts
                .iter()
                .map(std::mem::discriminant)
                .collect::<Vec<_>>(),
            "{name} instructions"
        );
    }
}
