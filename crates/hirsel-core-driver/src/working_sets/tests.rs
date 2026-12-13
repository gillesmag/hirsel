use super::*;
use std::cell::{Cell, RefCell};

fn memo_len<K: std::hash::Hash + Eq + Clone, V: Clone>(memo: &Memo<K, V>) -> usize {
    LazyLock::get(&memo.entries).map_or(0, |entries| entries.lock().unwrap().len())
}

#[test]
fn a_cap_below_the_process_footprint_keeps_only_the_served_set() {
    let mut sets = WorkingSets::default();
    let input = |name: &str| Input::Package(PathBuf::from(name), None);
    sets.touch(input("A"));
    let served = sets.touch(input("B"));
    sets.fit(1);
    let kept: Vec<SetId> = sets.age.iter().map(|set| set.id).collect();
    assert_eq!(kept, [served]);
}

#[test]
fn single_set_over_budget_sheds_tiers_in_order_and_stops_once_under_budget() {
    let mut sets = WorkingSets::default();
    let sole = sets.touch(Input::Package(PathBuf::from("sole"), None));
    let all_tiers = [
        ShedTier::Materialisation,
        ShedTier::HeavyBuild,
        ShedTier::FrontendAndRecipes,
    ];

    let shed = RefCell::new(Vec::new());
    let remaining_over = Cell::new(2usize);
    sets.trim_with_tiers(
        || remaining_over.get() > 0,
        |_| panic!("single set must not be popped by trim"),
        |id, tier| {
            shed.borrow_mut().push((id, tier));
            remaining_over.set(remaining_over.get() - 1);
        },
        &all_tiers,
    );
    assert_eq!(
        shed.into_inner(),
        [
            (sole, ShedTier::Materialisation),
            (sole, ShedTier::HeavyBuild),
        ]
    );
    assert_eq!(
        sets.age.iter().map(|set| set.id).collect::<Vec<_>>(),
        [sole]
    );

    let shed = RefCell::new(Vec::new());
    sets.trim_with_tiers(
        || true,
        |_| panic!("single set must not be popped by trim"),
        |id, tier| shed.borrow_mut().push((id, tier)),
        &all_tiers,
    );
    assert_eq!(
        shed.into_inner(),
        [
            (sole, ShedTier::Materialisation),
            (sole, ShedTier::HeavyBuild),
            (sole, ShedTier::FrontendAndRecipes),
        ]
    );
    assert_eq!(
        sets.age.iter().map(|set| set.id).collect::<Vec<_>>(),
        [sole]
    );
}

#[test]
fn resident_mode_releases_materialisation_heavy_idle_and_oversized_single_set() {
    if hirsel_test_platform::process::run_isolated(std::thread::current().name().unwrap()) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = "\
type Pair { a: u64, b: u64 }
fn id[T](take x: T) -> T { x }
fn both() -> u64 { id(Pair(a: 1u64, b: 2u64)).a + id(Pair(a: 3u64, b: 4u64)).b }
";
    let entry = hirsel_core_ids::DefPath::from_full("app@1/main/both").unwrap();
    let input = || Input::Package(dir.path().to_owned(), None);
    let run_reach = || {
        let product = crate::Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                crate::tests::request(source, dir.path()),
                &mut crate::Meter::new(false),
            )
            .unwrap();
        product
            .reachable(&entry, crate::InstanceLimit::fixed(1024))
            .unwrap()
            .require()
            .unwrap();
    };

    serve(|| {
        sets().begin(input());
        run_reach();
        assert!(memo_len(&MATERIALISED) > 0, "MATERIALISED populated");
        assert!(memo_len(&TYPE_CLOSURES) > 0, "TYPE_CLOSURES populated");
        assert!(memo_len(&PARSED) > 0, "PARSED populated");
        assert!(memo_len(&RESOLVED) > 0, "RESOLVED populated");

        finish_materialisation();
        assert_eq!(memo_len(&MATERIALISED), 0, "MATERIALISED released");
        assert_eq!(memo_len(&TYPE_CLOSURES), 0, "TYPE_CLOSURES released");
        assert!(memo_len(&PARSED) > 0, "PARSED preserved");
        assert!(memo_len(&RESOLVED) > 0, "RESOLVED preserved");

        sets().begin(input());
        run_reach();
        assert!(memo_len(&MATERIALISED) > 0);
        assert!(memo_len(&TYPE_CLOSURES) > 0);
        sets().settle();
        assert_eq!(memo_len(&MATERIALISED), 0, "settle released MATERIALISED");
        assert_eq!(memo_len(&TYPE_CLOSURES), 0, "settle released TYPE_CLOSURES");
        assert!(memo_len(&PARSED) > 0, "settle kept PARSED");
        assert!(memo_len(&RESOLVED) > 0, "settle kept RESOLVED");

        let _resident_link = crate::resident_link::RESIDENT.previous_or_default();
        let heavy_val = || {
            (
                Arc::new(hirsel_core_ir::source::SourceMap::default()),
                crate::native_entry::RuntimeUses::default(),
            )
        };
        crate::native_entry::sites::RUNTIME_SOURCES.insert(
            (ContentHash::of_bytes(b"idle-ref"), Vec::new()),
            heavy_val(),
        );
        assert_eq!(memo_len(&crate::native_entry::sites::RUNTIME_SOURCES), 1);
        assert_eq!(memo_len(&crate::resident_link::RESIDENT.0), 1);
        sets().shed_idle();
        assert_eq!(
            memo_len(&crate::native_entry::sites::RUNTIME_SOURCES),
            0,
            "shed_idle dropped HeavyBuild"
        );
        assert!(memo_len(&PARSED) > 0, "shed_idle kept PARSED");
        assert!(memo_len(&RESOLVED) > 0, "shed_idle kept RESOLVED");
        assert_eq!(
            memo_len(&crate::resident_link::RESIDENT.0),
            1,
            "shed_idle kept bounded RESIDENT link"
        );

        crate::native_entry::sites::RUNTIME_SOURCES.insert(
            (ContentHash::of_bytes(b"pressure-ref"), Vec::new()),
            heavy_val(),
        );
        assert_eq!(memo_len(&crate::native_entry::sites::RUNTIME_SOURCES), 1);
        sets().fit_pressure(1);
        assert_eq!(
            memo_len(&crate::native_entry::sites::RUNTIME_SOURCES),
            0,
            "fit_pressure(1) shed HeavyBuild mid-request"
        );
        assert!(memo_len(&PARSED) > 0, "fit_pressure(1) kept PARSED");

        assert_eq!(sets().age.len(), 1);
        sets().fit(1);
        assert_eq!(sets().age.len(), 1, "sole set entry preserved");
        assert_eq!(memo_len(&PARSED), 0, "fit(1) shed single-set PARSED");
        assert_eq!(memo_len(&RESOLVED), 0, "fit(1) shed single-set RESOLVED");
        assert_eq!(
            memo_len(&crate::resident_link::RESIDENT.0),
            1,
            "fit(1) kept bounded RESIDENT link"
        );
    });
}

#[test]
fn pressure_evicts_whole_working_sets_in_lru_order() {
    let mut sets = WorkingSets::default();
    let input = |name: &str| Input::Package(PathBuf::from(name), None);
    let a = sets.touch(input("A"));
    let b = sets.touch(input("B"));
    assert_eq!(sets.touch(input("A")), a);
    assert_eq!(sets.touch(input("B")), b);
    let c = sets.touch(input("C"));
    assert_eq!(sets.touch(input("A")), a);

    let parses: Memo<u32, &str> = Memo::new();
    let links: Memo<u32, &str> = Memo::new();
    {
        let mut parses = parses.entries.lock().unwrap();
        parses.insert(1, Value::new("A and B", (a, 0)));
        parses.get_mut(&1).unwrap().touch((b, 0));
        parses.insert(2, Value::new("B only", (b, 0)));
        parses.insert(3, Value::new("C only", (c, 0)));
    }
    {
        let mut links = links.entries.lock().unwrap();
        links.insert(4, Value::new("B link", (b, 0)));
        links.insert(5, Value::new("A link", (a, 0)));
    }

    sets.trim(|| false, |_| panic!("evicted under budget"));
    let evictions = RefCell::new(Vec::new());
    sets.trim(
        || true,
        |id| {
            evictions.borrow_mut().push(id);
            parses.release(&|owner, _| owner == id);
            links.release(&|owner, _| owner == id);
        },
    );
    assert_eq!(evictions.into_inner(), [b, c]);
    let parses = parses.entries.lock().unwrap();
    assert_eq!(parses.len(), 1);
    assert_eq!(parses[&1].value, "A and B");
    let links = links.entries.lock().unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[&5].value, "A link");
}

#[test]
fn workspace_mode_releases_materialisation_and_fits_per_member_working_sets() {
    if hirsel_test_platform::process::run_isolated(std::thread::current().name().unwrap()) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = "\
type Pair { a: u64, b: u64 }
fn id[T](take x: T) -> T { x }
fn both() -> u64 { id(Pair(a: 1u64, b: 2u64)).a + id(Pair(a: 3u64, b: 4u64)).b }
";
    let entry = hirsel_core_ids::DefPath::from_full("app@1/main/both").unwrap();
    share_workspace(|| {
        sets().begin(Input::Package(dir.path().to_owned(), None));
        let product = crate::Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                crate::tests::request(source, dir.path()),
                &mut crate::Meter::new(false),
            )
            .unwrap();
        product
            .reachable(&entry, crate::InstanceLimit::fixed(1024))
            .unwrap()
            .require()
            .unwrap();
        crate::native_entry::sites::RUNTIME_SOURCES.insert(
            (ContentHash::of_bytes(b"workspace-heavy"), Vec::new()),
            (
                Arc::new(hirsel_core_ir::source::SourceMap::default()),
                crate::native_entry::RuntimeUses::default(),
            ),
        );
        assert!(memo_len(&MATERIALISED) > 0, "MATERIALISED populated");
        assert!(memo_len(&TYPE_CLOSURES) > 0, "TYPE_CLOSURES populated");
        assert_eq!(
            memo_len(&crate::native_entry::sites::RUNTIME_SOURCES),
            1,
            "RUNTIME_SOURCES populated"
        );

        finish_materialisation();
        assert_eq!(
            memo_len(&MATERIALISED),
            0,
            "workspace finish_materialisation released MATERIALISED"
        );
        assert_eq!(
            memo_len(&TYPE_CLOSURES),
            0,
            "workspace finish_materialisation released TYPE_CLOSURES"
        );
        assert_eq!(
            memo_len(&crate::native_entry::sites::RUNTIME_SOURCES),
            1,
            "RUNTIME_SOURCES preserved until fit"
        );

        sets().settle();
        sets().fit(1);
        assert_eq!(
            memo_len(&crate::native_entry::sites::RUNTIME_SOURCES),
            0,
            "workspace fit(1) shed RUNTIME_SOURCES"
        );
        sets().forget();
    });
}
