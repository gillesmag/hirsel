/// Reuse keys include the codec makers selected during lowering and the implicit
/// codec hooks on closed rows. After an edit, the cached check must match a fresh one.
#[test]
fn program_inputs_rebuild_bodies_like_fresh() {
    const CODEC: &str = "fn c() -> std.codec.Codec[u64] { std.codec.of() }\n";
    const LIST: &str = "fn l(take xs: List[u64]) -> List[u64] { xs }\n";
    const TUPLE: &str = "fn pair() -> (u64, u64) { (1u64, 2u64) }\n";
    let libraries = tempfile::tempdir().unwrap();
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let without = |maker: &str| {
        let copy = libraries.path().join(maker);
        copy_libraries(&shipped, &copy, &|text| {
            // Keep explicit calls bound while removing the implicit lookup name.
            let renamed = format!("{maker}_renamed");
            let text = text
                .replace(&format!("fn {maker}["), &format!("fn {renamed}["))
                .replace(&format!("{maker}("), &format!("{renamed}("));
            if maker == "of_list" {
                // Give the simulation trace its List[A] codec explicitly.
                text.replace(
                    "codec.of() : codec.Codec[List[A]]",
                    "codec.of_list_renamed() : codec.Codec[List[A]]",
                )
            } else {
                text
            }
        });
        copy
    };
    let renamed = without("of_u64");
    let no_list = without("of_list");
    let no_schema = without("schema_of");
    let cases = [
        ("std's u64 maker leaves", CODEC, &shipped, &renamed, false),
        ("std's u64 maker returns", CODEC, &renamed, &shipped, true),
        ("std's List maker leaves", LIST, &shipped, &no_list, true),
        ("std's List maker returns", LIST, &no_list, &shipped, true),
        (
            "a tuple's implicit schema protocol leaves",
            TUPLE,
            &shipped,
            &no_schema,
            false,
        ),
        (
            "a tuple's implicit schema protocol returns",
            TUPLE,
            &no_schema,
            &shipped,
            true,
        ),
    ];
    for (case, source, base, edit, accepted) in cases {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("app");
        std::fs::create_dir(&app).unwrap();
        let check = |root: &Path, store: &str| {
            std::fs::write(app.join("main.hirsel"), source).unwrap();
            let mut request = CheckRequest::program(&app, root, &dir.path().join(store)).unwrap();
            request.entry = None;
            Driver::new(hirsel_compiler_id::IDENTITY)
                .check(request, &mut Meter::new(false))
                .unwrap()
        };
        check(base, "incremental");
        let built = check(edit, "incremental");
        let fresh = check(edit, "fresh");
        // Without the List maker, derived types in the shipped core are
        // incomplete. The app's plain List operation must still check.
        let missing_list_maker = edit == &no_list;
        assert_eq!(
            fresh.accepted() && fresh.incomplete.is_empty(),
            accepted && !missing_list_maker,
            "{case}: the fresh check: {:?} {:?}",
            fresh.diagnostics,
            fresh.incomplete
        );
        if missing_list_maker {
            let path = DefPath::from_full("local/app@1/main/l").unwrap();
            assert!(fresh.definitions[&path].check.function.is_some(), "{case}");
            assert!(
                fresh.incomplete.iter().all(|gap| {
                    fresh.index.module_path(gap.primary.module).package.name != "local/app"
                }),
                "{case}: {:?}",
                fresh.incomplete
            );
        }
        assert_eq!(
            encode(&built.diagnostics).unwrap(),
            encode(&fresh.diagnostics).unwrap(),
            "{case}: diagnostics"
        );
        assert_eq!(
            encode(&built.incomplete).unwrap(),
            encode(&fresh.incomplete).unwrap(),
            "{case}: incomplete"
        );
        let records = |p: &CheckProduct| -> BTreeMap<DefPath, ContentHash> {
            p.definitions
                .iter()
                .map(|(k, d)| (k.clone(), d.record))
                .collect()
        };
        assert_eq!(records(&built), records(&fresh), "{case}: products");
    }
}
