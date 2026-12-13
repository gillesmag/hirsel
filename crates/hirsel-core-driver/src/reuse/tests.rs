use super::*;

#[test]
fn identity_follows_moved_items_and_tracks_their_own_bytes() {
    let parse = |source: &str| {
        hirsel_core_syntax::parse_bytes(
            source.as_bytes(),
            hirsel_core_syntax::ParseMode::Source,
            &mut hirsel_core_syntax::Symbols::default(),
        )
        .syntax
    };
    // Item 1 is `main`. Moving it (item 0 gains lines) keeps its bytes and
    // a comment line above it is owned trivia outside its body key, while
    // the item-relative sites continue to bind from the first token.
    let original = parse("fn a() -> u64 { 1 }\nfn main() -> u64 {\n    7u64\n}\n");
    let moved = parse("fn a() -> u64 {\n    1\n}\nfn main() -> u64 {\n    7u64\n}\n");
    let commented = parse("fn a() -> u64 { 1 }\n// above main\nfn main() -> u64 {\n    7u64\n}\n");
    let changed = parse("fn a() -> u64 { 1 }\nfn main() -> u64 {\n    8u64\n}\n");
    let (o, m, c, x) = (
        original.item(1),
        moved.item(1),
        commented.item(1),
        changed.item(1),
    );
    let mut framed = shape::HeaderTokens::default();
    let mut header = |item| framed.encode(item, header_tokens(item, header_end(item)));
    assert_eq!(header(o), header(m));
    assert_eq!(body_identity(o), body_identity(m));
    assert_eq!(header(o), header(c));
    assert_eq!(body_identity(o), body_identity(c));
    assert_eq!(header(o), header(x));
    assert_ne!(body_identity(o), body_identity(x));
}

#[test]
fn compiler_link_id_changes_identity_and_missing_notes_keep_full_hashing() {
    // Minimal ELF64 executable: one PT_NOTE at byte 120, a GNU build ID of
    // twenty bytes. The note and ELF field offsets are from the ELF ABI.
    let mut elf = vec![0u8; 156];
    elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    elf[16..18].copy_from_slice(&2u16.to_le_bytes());
    elf[18..20].copy_from_slice(&62u16.to_le_bytes());
    elf[20..24].copy_from_slice(&1u32.to_le_bytes());
    elf[32..40].copy_from_slice(&64u64.to_le_bytes());
    elf[52..54].copy_from_slice(&64u16.to_le_bytes());
    elf[54..56].copy_from_slice(&56u16.to_le_bytes());
    elf[56..58].copy_from_slice(&1u16.to_le_bytes());
    elf[58..60].copy_from_slice(&64u16.to_le_bytes());
    elf[64..68].copy_from_slice(&4u32.to_le_bytes());
    elf[72..80].copy_from_slice(&120u64.to_le_bytes());
    elf[96..104].copy_from_slice(&36u64.to_le_bytes());
    elf[104..112].copy_from_slice(&36u64.to_le_bytes());
    elf[112..120].copy_from_slice(&4u64.to_le_bytes());
    elf[120..124].copy_from_slice(&4u32.to_le_bytes());
    elf[124..128].copy_from_slice(&20u32.to_le_bytes());
    elf[128..132].copy_from_slice(&3u32.to_le_bytes());
    elf[132..136].copy_from_slice(b"GNU\0");
    for (i, b) in elf[136..].iter_mut().enumerate() {
        *b = i as u8;
    }
    // Independent SHA-256 of the domain and ID, each framed by u64 LE length.
    assert_eq!(
        hirsel_native_link::link_identity::read(&mut io::Cursor::new(&elf))
            .unwrap()
            .0,
        [
            169, 29, 73, 236, 7, 183, 253, 11, 157, 25, 184, 241, 93, 180, 53, 99, 6, 172, 106, 55,
            33, 198, 174, 102, 215, 24, 56, 121, 46, 189, 104, 222,
        ]
    );
    elf[136] = 255;
    assert_eq!(
        hirsel_native_link::link_identity::read(&mut io::Cursor::new(&elf))
            .unwrap()
            .0,
        [
            178, 69, 107, 16, 225, 205, 99, 73, 2, 221, 87, 102, 200, 207, 27, 15, 58, 15, 242,
            147, 200, 57, 12, 20, 206, 186, 7, 15, 122, 208, 179, 22,
        ]
    );
    assert_eq!(
        hirsel_native_link::link_identity::read(&mut io::Cursor::new(b"compiler-without-a-note"))
            .unwrap()
            .0,
        [
            88, 28, 171, 172, 129, 86, 81, 147, 24, 134, 60, 221, 161, 178, 132, 193, 24, 62, 80,
            145, 143, 22, 81, 140, 69, 22, 97, 225, 130, 98, 156, 238,
        ]
    );
}

fn member(dir: &Path, name: &str, source: &str, bindings: &[(&str, &str)]) -> PackageManifest {
    use hirsel_core_resolve::{ModuleSource, PackageNamespace};
    let file = dir.join(format!("{name}.hirsel"));
    std::fs::write(&file, source).unwrap();
    PackageManifest {
        package: package(name),
        sources: vec![ModuleSource::disk(file, vec![name.into()], false)],
        dependencies: bindings.iter().map(|&(_, name)| package(name)).collect(),
        namespace: Some(PackageNamespace {
            aliases: bindings
                .iter()
                .map(|&(alias, name)| (alias.into(), package(name)))
                .collect(),
            ..Default::default()
        }),
        comptime: Default::default(),
        toolchain: false,
    }
}

fn pair(dir: &Path, name: &str, source: &str, outer: &str) -> CheckRequest {
    CheckRequest {
        manifest: None,
        inputs: CorpusManifest {
            core: package("core"),
            packages: vec![
                member(dir, name, source, &[]),
                member(dir, "outer", outer, &[("client", name)]),
            ],
        },
        store: dir.join("store"),
        library: LibraryInput::Sources,
        entry: None,
    }
}

fn check(driver: &mut Driver, request: CheckRequest) -> Arc<CheckProduct> {
    driver.check(request, &mut Meter::new(false)).unwrap()
}

// Count completed checks, including refused calls. None of these fixtures has
// a parser or resolver resource refusal that would bypass check_lower.
fn checked(product: &CheckProduct) -> Vec<&str> {
    assert!(product.resources.is_empty());
    let mut names: Vec<_> = product
        .rechecked
        .iter()
        .map(|path| path.0.name.as_str())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn reverse_edits_keep_client_bodies_when_local_indices_move() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let source = "fn inner() -> u64 { 6u64 }\npub fn value() -> u64 { inner() }\n";
    let outer = "fn private() -> u64 { 7u64 }\npub fn call() -> u64 { client.value() }\n";
    let request = |outer: &str| pair(dir, "sample", source, outer);
    let first = check(&mut driver, request(outer));
    assert!(first.accepted(), "{:?}", first.diagnostics);
    assert_eq!(checked(&first), ["call", "inner", "private", "value"]);
    let edited = outer.replace("private() -> u64 { 7u64 }", "private() -> bool { false }");
    let edit = check(&mut driver, request(&edited));
    assert!(edit.accepted(), "{:?}", edit.diagnostics);
    assert_eq!(checked(&edit), ["private"]);

    let mut changed = request(&edited);
    changed.inputs.packages[1]
        .dependencies
        .push(package("extra"));
    changed
        .inputs
        .packages
        .push(member(dir, "extra", "pub fn pad() -> u64 { 1u64 }\n", &[]));
    let imported = check(&mut driver, changed);
    assert!(imported.accepted(), "{:?}", imported.diagnostics);
    assert_eq!(checked(&imported), ["call", "pad", "private"]);
    assert_eq!(run(&imported, 6), run(&first, 6));
    let value = DefPath::from_full("sample@1/sample/value").unwrap();
    let inner = DefPath::from_full("sample@1/sample/inner").unwrap();
    assert_ne!(first.headers.id(&value), imported.headers.id(&value));
    assert_eq!(
        first.definitions[&value].record,
        imported.definitions[&value].record
    );
    assert!(
        imported
            .definition_reads(imported.headers.id(&value).unwrap())
            .any(|id| imported.index.definition_path(id) == inner)
    );
}

fn run(product: &CheckProduct, expected: u64) -> ContentHash {
    use hirsel_core_eval as eval;
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let call = DefPath::from_full("outer@1/outer/call").unwrap();
    let identity = hirsel_core_ir::Identity::plain(call.clone());
    let units = product
        .units([identity.clone()], InstanceLimit::fixed(64))
        .unwrap();
    let (module, entry) =
        hirsel_core_materialize::join(&units.modules().unwrap(), &identity).unwrap();
    assert_eq!(
        eval::run(&module, entry, &[], 10000).outcome,
        eval::Outcome::Returned(vec![expected])
    );
    product
        .reachable(&call, InstanceLimit::fixed(64))
        .unwrap()
        .address(&call)
        .unwrap()
}

#[test]
fn same_alias_alternates_bindings_cold_and_resident() {
    // Serve mode is process-wide. The cold controls each use a fresh store.
    if hirsel_test_platform::process::run_isolated(std::thread::current().name().unwrap()) {
        return;
    }
    let cases = [
        ("alpha", "pub fn value() -> u64 { 7u64 }\n", 7),
        ("beta", "pub fn value() -> u64 noalloc { 9u64 }\n", 9),
    ];
    let outer = "pub fn call() -> u64 { client.value() }\n";
    let cold = [0, 1, 0].map(|i| {
        let dir = tempfile::tempdir().unwrap();
        let (name, source, expected) = cases[i];
        let product = check(
            &mut Driver::new(hirsel_compiler_id::IDENTITY),
            pair(dir.path(), name, source, outer),
        );
        assert_eq!(checked(&product), ["call", "value"]);
        run(&product, expected)
    });
    assert_ne!(cold[0], cold[1]);
    assert_eq!(cold[0], cold[2]);
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    working_sets::serve(|| {
        for (step, i) in [0, 1, 0].into_iter().enumerate() {
            let (name, source, expected) = cases[i];
            working_sets::sets().begin(working_sets::Input::Package(dir.path().into(), None));
            let product = check(&mut driver, pair(dir.path(), name, source, outer));
            let checks = checked(&product);
            if step == 2 {
                assert!(checks.is_empty(), "{checks:?}");
            } else {
                assert_eq!(checks, ["call", "value"]);
            }
            assert_eq!(run(&product, expected), cold[step]);
            working_sets::sets().settle();
        }
    });
}

#[test]
fn client_lookups_and_signatures_recheck_both_readers() {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let outer = "pub fn call() -> u64 { client.value() }\nfn other() -> u64 { client.value() }\nfn independent() -> u64 { 42u64 }\n";
    let mut edit = |source: &str| check(&mut driver, pair(dir.path(), "sample", source, outer));
    let missing = edit("fn unrelated() -> u64 { 1u64 }\n");
    assert!(!missing.accepted());
    let private = edit("fn value() -> u64 { 2u64 }\n");
    assert!(!private.accepted());
    assert_eq!(checked(&private), ["call", "other", "value"]);
    let reader = DefPath::from_full("outer@1/outer/call").unwrap();
    assert_ne!(
        missing.definitions[&reader].key.lookups,
        private.definitions[&reader].key.lookups
    );
    let public = edit("pub fn value() -> u64 { 3u64 }\n");
    assert_eq!(checked(&public), ["call", "other", "value"]);
    assert_ne!(
        private.definitions[&reader].key.lookups,
        public.definitions[&reader].key.lookups
    );
    let address = run(&public, 3);
    let body = edit("pub fn value() -> u64 { 4u64 }\n");
    assert_eq!(checked(&body), ["value"]);
    assert_ne!(run(&body, 4), address);
    let incompatible = edit("pub fn value() -> bool { true }\n");
    assert_eq!(checked(&incompatible), ["call", "other", "value"]);
    assert!(!incompatible.accepted());
    assert!(
        !incompatible
            .reachable(&reader, InstanceLimit::fixed(64))
            .unwrap()
            .accepted()
    );
}

#[test]
fn client_layout_and_generic_bound_changes_recheck_calls() {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let outer = "pub fn call(take x: client.Row) -> client.Row { client.keep(take x) }\nfn plain() -> u64 { 1u64 }\n";
    let source = "pub type Row { first: u64 }\npub fn keep[T](take x: T) -> T { x }\n";
    let mut edit = |source: &str| {
        let product = check(&mut driver, pair(dir.path(), "sample", source, outer));
        assert!(product.accepted(), "{:?}", product.diagnostics);
        product
    };
    let original = edit(source);
    let wider = source.replace("first: u64", "first: u64, second: u64");
    let layout = edit(&wider);
    assert_eq!(checked(&layout), ["call"]);
    let call = DefPath::from_full("outer@1/outer/call").unwrap();
    assert_ne!(
        original
            .reachable(&call, InstanceLimit::fixed(64))
            .unwrap()
            .address(&call)
            .unwrap(),
        layout
            .reachable(&call, InstanceLimit::fixed(64))
            .unwrap()
            .address(&call)
            .unwrap()
    );
    let bounded = edit(&wider.replace("keep[T]", "keep[T: send]"));
    assert_eq!(checked(&bounded), ["call", "keep"]);
}

#[test]
fn new_import_recomputes_call_authority_and_ceiling_on_hits() {
    use hirsel_core_resolve::ModuleSource;
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let request = |body: &str, mask| {
        let source = format!("pub fn value(c: Clock) -> u64 {{ {body} }}\n");
        let mut req = pair(
            dir,
            "sample",
            &source,
            "pub fn call(c: Clock) -> u64 { client.value(c) }\n",
        );
        let mut core = member(dir, "core", "pub opaque type Clock\n", &[]);
        core.sources[0].signatures = true;
        let host = dir.join("host.hirsel");
        std::fs::write(&host, "pub fn wall_ms(c: Clock) -> u64 noalloc\n").unwrap();
        core.sources
            .push(ModuleSource::disk(host, vec!["host".into()], true));
        req.inputs.packages[0]
            .namespace
            .as_mut()
            .unwrap()
            .authority
            .push((package("outer"), "client".into(), mask));
        req.inputs.packages.push(core);
        req
    };
    let first = check(&mut driver, request("1u64", 0));
    assert!(first.accepted(), "{:?}", first.diagnostics);
    let clock = "host.wall_ms(c)";
    let changed = driver.check_for_authority(request(clock, 0)).unwrap();
    assert_eq!(checked(&changed), ["value"]);
    assert!(changed.authority_refusal().unwrap().contains("Clock"));
    assert_ne!(
        first.authority_facts()[&package("outer")],
        changed.authority_facts()[&package("outer")]
    );
    let allowed = check(&mut driver, request(clock, u32::MAX));
    assert!(allowed.accepted(), "{:?}", allowed.diagnostics);
    assert!(checked(&allowed).is_empty());
    let denied = driver
        .check(request(clock, 0), &mut Meter::new(false))
        .err()
        .unwrap();
    assert!(denied.to_string().contains("Clock"), "{denied}");
}

#[test]
fn same_signature_alias_swap_rebinds_only_the_forward_closure() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let request = |left: &str, right: &str| {
        let mut req = pair(
            dir,
            "sample",
            "pub fn value() -> u64 { input.read() }\n",
            "pub fn call() -> u64 { client.value() }\n",
        );
        req.inputs.packages[0].dependencies = vec![package("alpha"), package("beta")];
        req.inputs.packages[0].namespace.as_mut().unwrap().aliases = BTreeMap::from([
            ("input".into(), package(left)),
            ("spare".into(), package(right)),
        ]);
        req.inputs.packages.extend([
            member(dir, "alpha", "pub fn read() -> u64 { 7u64 }\n", &[]),
            member(dir, "beta", "pub fn read() -> u64 { 9u64 }\n", &[]),
        ]);
        req
    };
    let first = check(&mut driver, request("alpha", "beta"));
    let mut swapped = request("beta", "alpha");
    swapped.inputs.packages.reverse();
    let second = check(&mut driver, swapped);
    assert_eq!(checked(&second), ["call", "value"]);
    assert_ne!(run(&first, 7), run(&second, 9));
}

#[test]
fn shared_namespace_and_policy_changes_reach_each_consumer() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut req = pair(
        dir,
        "sample",
        "pub fn value() -> u64 { shared.read() }\n",
        "pub fn call() -> u64 { client.value() + shared.read() }\n",
    );
    for p in &mut req.inputs.packages {
        p.dependencies.push(package("shared"));
    }
    req.inputs.packages.extend([
        member(dir, "shared", "pub fn read() -> u64 { 5u64 }\n", &[]),
        member(dir, "separate", "fn independent() -> u64 { 0u64 }\n", &[]),
    ]);
    let first = check(&mut driver, req.clone());
    let address = run(&first, 10);
    req.inputs.packages[2].toolchain = true;
    let supplied = check(&mut driver, req.clone());
    assert_eq!(checked(&supplied), ["call", "read", "value"]);
    assert_eq!(run(&supplied, 10), address);
    req.inputs.packages[2].comptime.steps -= 1;
    let policy = check(&mut driver, req.clone());
    assert_eq!(checked(&policy), ["call", "read", "value"]);
    assert_eq!(run(&policy, 10), address);
    driver.schema_limits = hirsel_data::SchemaLimits::new(32, 8).unwrap();
    let limits = check(&mut driver, req);
    assert_eq!(checked(&limits), ["call", "independent", "read", "value"]);
}
