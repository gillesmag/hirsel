/// Tripwire reach, the compiler half (`docs/laws.md`, "Tripwire reach"). The
/// bugs: a hit credited to another assertion because the report and the hook
/// number a definition's sites differently, and the assertions of a function
/// no test lowers missing from the denominator. Every expected row below is
/// read off `REACH_SOURCE` by hand.
#[test]
fn reach_hooks_name_the_sites_the_inventory_numbers() {
    use object::{Object, ObjectSection, ObjectSymbol};
    const REACH_SOURCE: &str = r#"fn checked(n: u64) -> u64 {
    if n > 100u64 {
        assert(n < 1000u64)
    }
    assert(n > 0u64)
    n
}

fn never(n: u64) -> u64 {
    assert(n == 5u64)
    n
}

fn guarded(n: u64) -> bool {
    match isolate(fn() -> u64 { assert(n == 99u64); n }) {
        Ok(Error(_)) => true,
        _ => false,
    }
}

fn through(n: u64) {
    let check = assert
    check(n == 3u64)
}

pub fn main() -> Result[(), Exit] {
    through(3u64)
    if checked(3u64) == 3u64 && guarded(3u64) { Ok(()) } else { Error(Exit(status: 1)) }
}
"#;
    // The inventory in dense index order: definitions by path, each one's
    // asserts in source order. `never` is not called and still has its row;
    // `through` calls `assert` through a value, which is not a site. The last
    // column says whether the program's code can evaluate the site.
    let rows = [
        (
            "checked",
            "assert(n < 1000u64)",
            "app@1/main/checked#assert1",
            true,
        ),
        (
            "checked",
            "assert(n > 0u64)",
            "app@1/main/checked#assert2",
            true,
        ),
        (
            "guarded",
            "assert(n == 99u64)",
            "app@1/main/guarded#assert1",
            true,
        ),
        (
            "never",
            "assert(n == 5u64)",
            "app@1/main/never#assert1",
            false,
        ),
    ];
    let symbol = |function: &str, call: &str| {
        let item = REACH_SOURCE.find(&format!("fn {function}(")).unwrap();
        let start = REACH_SOURCE.find(call).unwrap() - item;
        hirsel_core_ir::law::reach_symbol(
            &DefPath::from_full(&format!("app@1/main/{function}")).unwrap(),
            start as u32,
        )
    };
    let reach_name = |name: &str| {
        let name = name.strip_prefix('_').unwrap_or(name);
        name.starts_with("hirsel_core_reach_")
            .then(|| name.to_owned())
    };
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let dir = tempfile::tempdir().unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                revision_request(REACH_SOURCE, None, dir.path()),
                &mut Meter::new(false),
            )
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        assert_eq!(
            product.tripwires.keys().collect::<Vec<_>>(),
            rows.map(|(_, _, key, _)| key),
            "the inventory"
        );
        let options = NativeOptions {
            recording: true,
            runtime: env_record_runtime(),
            ..native_options(backend, dir.path())
        };
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let built = product.build(&entry, &options).unwrap();
        // The hooks the units call: the sites their objects leave to the link.
        let mut hooks = BTreeSet::new();
        for path in stored_objects(&options.cas) {
            let bytes = std::fs::read(path).unwrap();
            let file = object::File::parse(&*bytes).unwrap();
            hooks.extend(
                file.symbols()
                    .filter(|symbol| symbol.is_undefined())
                    .filter_map(|symbol| reach_name(symbol.name().unwrap())),
            );
        }
        assert_eq!(
            hooks,
            rows.iter()
                .filter(|row| row.3)
                .map(|(function, call, ..)| symbol(function, call))
                .collect(),
            "{backend:?}: the hooks"
        );
        // The index each called site's word links to is its row in the
        // inventory. The link drops the word of a site no unit calls.
        let bytes = std::fs::read(&built.executable).unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        let words: BTreeMap<String, u64> = file
            .symbols()
            .filter(|symbol| symbol.is_definition())
            .filter_map(|symbol| {
                let name = reach_name(symbol.name().unwrap())?;
                let word = file
                    .sections()
                    .find_map(|section| section.data_range(symbol.address(), 8).ok().flatten())
                    .unwrap();
                Some((name, u64::from_le_bytes(word.try_into().unwrap())))
            })
            .collect();
        assert_eq!(
            words,
            rows.iter()
                .enumerate()
                .filter(|(_, row)| row.3)
                .map(|(index, (function, call, ..))| (symbol(function, call), index as u64))
                .collect(),
            "{backend:?}: the linked indexes"
        );
        // Observed, the failing assert under `isolate` is counted and caught.
        let status = Command::new(&built.executable)
            .env("HIRSEL_LAWS", dir.path().join("laws"))
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0), "{backend:?}");
    }
}
