/// Tripwire reach, the compiler half (`docs/laws.md`, "Tripwire reach"). The
/// bugs: a hit credited to another assertion because the report and the hook
/// number a definition's sites differently; the assertions of a function no
/// test lowers missing from the denominator; and a limited loop whose hook
/// misses an exit, so its high-water count leaves out the run that left by
/// `break` or by the limit. `laps` leaves once by `break` (3 entries), once by
/// its condition (1) and once by its limit under `isolate` (the 5th entry
/// fails). Its one hook is the entry test every one of those runs passes
/// through, which the hooks and linked indexes below pin; the counts it gives,
/// 3 hits and high-water 5, are checked once the observation file carries
/// reach rows. Every expected row below is read off `REACH_SOURCE` by hand.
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
    option.unwrap(Some(n))
}

fn check_fail(n: u64) -> u64 {
    if n > 3u64 { fail("big") }
    n
}

fn chosen(n: u64) -> u64 {
    match n {
        0u64 => fail("zero"),
        _ => n,
    }
}

fn bare() {
    fail("unconditional")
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

fn laps(n: u64, stop: u64) -> u64 {
    let mut i: u64 = 0
    while i < n limit 4u64 {
        if i == stop { break }
        i += 1
    }
    i
}

fn refused() -> bool {
    match isolate(fn() -> u64 { laps(9u64, 9u64) }) {
        Ok(Error(_)) => true,
        _ => false,
    }
}

fn observed() -> bool {
    let input: Result[u64, ()] = Ok(7u64)
    let value = result.unwrap(input)
    let big = match isolate(fn() -> u64 { check_fail(9u64) }) {
        Ok(Error(_)) => true,
        _ => false,
    }
    let zero = match isolate(fn() -> u64 { chosen(0u64) }) {
        Ok(Error(_)) => true,
        _ => false,
    }
    value == 7u64 && check_fail(1u64) == 1u64 && chosen(1u64) == 1u64 && big && zero
}

pub fn main() -> Result[(), Exit] {
    through(3u64)
    let ran = laps(9u64, 2u64) + laps(1u64, 9u64)
    if checked(3u64) == 3u64 && guarded(3u64) && ran == 3u64 && refused() && observed() { Ok(()) } else { Error(Exit(status: 1)) }
}
"#;
    // The inventory in dense index order: definitions by path, each one's
    // sites in source order; a loop site is its `limit`. `never` is not called and still has its row;
    // `through` calls `assert` through a value, which is not a site. The last
    // column says whether the program's code can evaluate the site.
    let rows = [
        (
            "check_fail",
            "n > 3u64",
            "app@1/main/check_fail#fail1",
            true,
        ),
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
        ("chosen", "0u64", "app@1/main/chosen#fail1", true),
        (
            "guarded",
            "assert(n == 99u64)",
            "app@1/main/guarded#assert1",
            true,
        ),
        ("laps", "limit 4u64", "app@1/main/laps#loop1", true),
        (
            "never",
            "option.unwrap(Some(n))",
            "app@1/main/never#unwrap1",
            false,
        ),
        (
            "observed",
            "result.unwrap(input)",
            "app@1/main/observed#unwrap1",
            true,
        ),
    ];
    let symbol = |function: &str, call: &str, key: &str| {
        let item = REACH_SOURCE.find(&format!("fn {function}(")).unwrap();
        let start = REACH_SOURCE[item..].find(call).unwrap();
        let kind = match key
            .rsplit_once('#')
            .unwrap()
            .1
            .trim_end_matches(char::is_numeric)
        {
            "assert" => hirsel_core_ir::law::Tripwire::Assert,
            "unwrap" => hirsel_core_ir::law::Tripwire::Unwrap,
            "fail" => hirsel_core_ir::law::Tripwire::Fail,
            "loop" => hirsel_core_ir::law::Tripwire::Loop,
            kind => panic!("unexpected tripwire kind {kind}"),
        };
        hirsel_core_ir::law::reach_symbol(
            &DefPath::from_full(&format!("app@1/main/{function}")).unwrap(),
            kind,
            start as u32,
            (start + call.len()) as u32,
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
        let inventory = tripwires(&product).unwrap();
        let core_symbols: BTreeSet<_> = inventory
            .sites()
            .zip(inventory.symbols())
            .filter(|((definition, _), _)| definition.package_is("core", "1"))
            .map(|(_, symbol)| symbol)
            .collect();
        assert_eq!(
            inventory
                .keys()
                .filter(|key| key.starts_with("app@1/"))
                .collect::<Vec<_>>(),
            rows.map(|(_, _, key, _)| key),
            "the inventory"
        );
        let options = configured(native_options(backend, dir.path()), |configured_options| {
            configured_options.recording = true;
            configured_options.standalone = true;
            configured_options.runtime = env_record_runtime();
        });
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let built = product.build(&entry, &options).unwrap();
        // The hooks the units call: the sites their objects leave to the link.
        let mut hooks = BTreeSet::new();
        let store = crate::store::Store::cas(&options.cas).unwrap();
        for name in stored_objects(&store) {
            let bytes = store.get_entry(crate::store::kind::BLOB, name).unwrap();
            let file = object::File::parse(&*bytes).unwrap();
            hooks.extend(
                file.symbols()
                    .filter(|symbol| symbol.is_undefined())
                    .filter_map(|symbol| reach_name(symbol.name().unwrap()))
                    .filter(|symbol| !core_symbols.contains(symbol)),
            );
        }
        assert_eq!(
            hooks,
            rows.iter()
                .filter(|row| row.3)
                .map(|(function, call, key, _)| symbol(function, call, key))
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
                if core_symbols.contains(&name) {
                    return None;
                }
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
                .map(|(index, (function, call, key, _))| (
                    symbol(function, call, key),
                    index as u64
                ))
                .collect(),
            "{backend:?}: the linked indexes"
        );
        // Observed, the failing assert and the refused loop entry under
        // `isolate` are counted and caught.
        let status = Command::new(&built.executable)
            .env("HIRSEL_LAWS", dir.path().join("laws"))
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0), "{backend:?}");
        // Three runs entered `laps`; the refused fifth entry is its high-water.
        let observed = std::fs::read_to_string(dir.path().join("laws")).unwrap();
        for expected in [
            "reach\tapp@1/main/laps#loop1\t3\t5",
            "reach\tapp@1/main/check_fail#fail1\t2\t1",
            "reach\tapp@1/main/chosen#fail1\t2\t1",
            "reach\tapp@1/main/observed#unwrap1\t1\t0",
        ] {
            assert!(
                observed.lines().any(|line| line == expected),
                "{backend:?}: {observed}"
            );
        }
    }
}

/// Tripwire reach, the runner half (`docs/laws.md`, "Suite reach" and
/// "Output"). The bugs: a site no test reached dropped from the report and
/// its total, an assert in test source counted as the package's, and a reused
/// pass reporting different reach. Expected values are read off the sources
/// below by hand: `reached` is called once, `unreached` never, and the test's
/// own assert sits in test source.
#[test]
fn package_reach_lists_unreached_sites_and_skips_test_source() {
    let law = PackageLaw::new();
    law.app("app", "dependencies: [], tests: Some(Tests(sources: [(\"laws.hirsel\", \"laws\")], root_limit: Some(67108864), grants: [], runs: [])),");
    law.write(
        "app/main.hirsel",
        "pub fn reached(n: u64) -> u64 {\n    assert(n < 10u64)\n    n\n}\n\npub fn unreached(n: u64) -> u64 {\n    assert(n == 5u64)\n    n\n}\n",
    );
    law.write(
        "app/laws.hirsel",
        "@test\nfn calls_reached() -> Result[(), ()] {\n    assert(main.reached(3u64) == 3u64)\n    Ok(())\n}\n",
    );
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    let json = PackageLaw::pass(driver.run(&law, &["test", "app", "--laws", "--json", "--rerun"]));
    let json = serde_json::from_str::<serde_json::Value>(&json).unwrap()["result"].take();
    assert_eq!(json["tests"][0]["reach"], 1, "{json}");
    assert_eq!(
        json["reach"],
        serde_json::json!({
            "package": "local/app@1",
            "tripwires": {"reached": 1, "total": 2},
            "sites": [
                {"site": "local/app@1/main/reached#assert1", "kind": "assert",
                 "definition": "local/app@1/main/reached", "file": "local/app@1/main.hirsel",
                 "line": 2, "col": 5, "tests": 1, "hits": 1, "fails": 0},
                {"site": "local/app@1/main/unreached#assert1", "kind": "assert",
                 "definition": "local/app@1/main/unreached", "file": "local/app@1/main.hirsel",
                 "line": 7, "col": 5, "tests": 0, "hits": 0, "fails": 0},
            ],
            "definitions": [{"definition": "local/app@1/main/unreached", "total": 1,
                             "unreached": ["local/app@1/main/unreached#assert1"]}],
            "reached_outside": [],
        })
    );
    // Reused, the pass reports the reach it was recorded with.
    let text = PackageLaw::pass(driver.run(&law, &["test", "app", "--laws"]));
    for line in [
        "pass cached local/app@1/laws/calls_reached none",
        "reach 1 tripwires",
        "reach  local/app@1  tripwires 1/2   1 definitions with unreached",
        "local/app@1/main/unreached  1 of 1 unreached",
        "local/app@1/main/unreached#assert1   local/app@1/main.hirsel:7:5",
    ] {
        assert!(
            text.lines().any(|actual| actual.trim() == line),
            "missing {line}:\n{text}"
        );
    }
}

/// A test request reads each reached body record at most once, however many
/// tests reach it (6372: `hirsel test core/programs/store` read every reached
/// record again for each of its 699 tests). Every test here reaches the whole
/// chain, so the oracle is the package's own bodies: the chain and the tests.
#[test]
fn package_test_request_reads_each_reached_body_record_once() {
    const CHAIN: usize = 300;
    const TESTS: usize = 6;
    let law = PackageLaw::new();
    law.app(
        "app",
        "dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),",
    );
    let mut source = String::new();
    for i in 0..CHAIN {
        let next = if i + 1 < CHAIN {
            format!("f{}(x + {}u64)", i + 1, i % 7 + 1)
        } else {
            "x".to_owned()
        };
        source += &format!(
            "fn f{i}(x: u64) -> u64 {{\n    if x > {}u64 {{ return x }}\n    {next}\n}}\n",
            1_000_000_000_000u64 + i as u64
        );
    }
    for t in 0..TESTS {
        source += &format!(
            "@test\nfn t{t}() -> Result[(), ()] {{ if f0({t}u64) != 0u64 {{ Ok(()) }} else {{ Error(()) }} }}\n"
        );
    }
    law.write("app/main.hirsel", &source);
    let stdout = PackageLaw::pass(law.run(&["test", "app", "--json", "--metrics", "metrics.json"]));
    let metrics: serde_json::Value =
        serde_json::from_slice(&std::fs::read(law.path("metrics.json")).unwrap()).unwrap();
    let reads = metrics["counters"]["body_records_read"].as_u64().unwrap();
    assert!(
        reads <= (CHAIN + TESTS + 64) as u64,
        "{reads} body record reads for {CHAIN} chain bodies and {TESTS} tests\n{stdout}"
    );
}
