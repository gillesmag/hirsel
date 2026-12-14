use hirsel_core_driver::prelude::*;
#[test]
fn staged_batch_rebuilds_an_object_whose_cleanup_definition_is_damaged() {
    const CLEANUP_SHAPE: &str = r#"
type Boxed { items: List[u64], tag: u8 }
fn touch_a(take b: Boxed) -> u8 { b.tag }
fn touch_b(take b: Boxed) -> u8 { b.tag }
pub fn main() -> Result[(), Exit] {
    let mut xs: List[u64] = list.new()
    list.push(mut xs, 1u64)
    let mut ys: List[u64] = list.new()
    list.push(mut ys, 2u64)
    let a = touch_a(Boxed(items: take xs, tag: 3u8))
    let b = touch_b(Boxed(items: take ys, tag: 4u8))
    Error(Exit(status: a + b))
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(CLEANUP_SHAPE, dir.path(), "store"),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let mut options = standalone_options(Backend::Cranelift, dir.path());
    options.keep_image = false;
    product.build(&entry, &options).unwrap();
    let objects = product.emit_reachable(&entry, &options).unwrap();
    let mut owners = 0u64;
    let mut damaged_blobs = 0usize;
    for object in &objects {
        if matches!(
            object.instance.definition.0.name.as_str(),
            "touch_a" | "touch_b"
        ) {
            let count = object.put_stored_definitions(b"bad cleanup").unwrap();
            if count > 0 {
                owners += 1;
                damaged_blobs += count;
            }
        }
    }
    assert_eq!(
        owners, 2,
        "both touch_a and touch_b must import stored cleanup definitions"
    );
    assert!(damaged_blobs >= 2);
    let shared = hirsel_core_driver::native::StagedObjects::default();
    let stage = || {
        let reached = product.reachable_objects(&entry, &options).unwrap();
        product
            .stage_cranelift_objects(&entry, reached, &options, &shared)
            .unwrap()
    };
    let (first, second) = (stage(), stage());
    drop(product);
    shared.pre_emit_and_release(&[&first, &second]).unwrap();
    for (staged, min_refused) in [(first, owners), (second, 0)] {
        let built = staged
            .build()
            .expect("damaged cleanup definitions are rebuilt, not a stopped link");
        if min_refused > 0 {
            assert!(
                built.reach.objects_refused >= min_refused,
                "expected at least {min_refused} refused owners, got {}",
                built.reach.objects_refused
            );
        } else {
            assert_eq!(built.reach.objects_refused, 0);
        }
        assert_eq!(
            Command::new(&built.executable).status().unwrap().code(),
            Some(7)
        );
    }
}

#[test]
fn staged_cranelift_link_reads_objects_published_before_a_concurrent_flip() {
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(SHAPE, dir.path(), "store"),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let options = standalone_options(Backend::Cranelift, dir.path());
    let reached = product.reachable_objects(&entry, &options).unwrap();
    let shared = hirsel_core_driver::native::StagedObjects::default();
    let staged = product
        .stage_cranelift_objects(&entry, reached, &options, &shared)
        .unwrap();
    drop(product);
    let packs = options.cas.join("packs");
    let generations: Vec<u64> = std::fs::read_dir(&packs)
        .unwrap()
        .filter_map(|row| {
            row.unwrap()
                .file_name()
                .to_str()?
                .strip_prefix('g')?
                .parse()
                .ok()
        })
        .collect();
    let newest = *generations.iter().max().expect("staging published a pack");
    std::fs::create_dir_all(packs.join(format!("g{}", newest + 1))).unwrap();
    std::fs::create_dir_all(packs.join(format!("g{}", newest + 2))).unwrap();
    for generation in generations {
        std::fs::remove_dir_all(packs.join(format!("g{generation}"))).unwrap();
    }
    let built = staged
        .build()
        .expect("a staged Cranelift link reads what its own staging published");
    assert_eq!(
        Command::new(&built.executable).status().unwrap().code(),
        Some(7)
    );
}
