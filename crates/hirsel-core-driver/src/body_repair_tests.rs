use crate::store::Store;
use crate::store::kind::{HEAD, IR};
use crate::{CheckRequest, Driver, LibraryInput, Meter, check_index};
use hirsel_core_ids::DefPath;
use std::path::Path;

fn request(source: &str, dir: &Path) -> CheckRequest {
    CheckRequest {
        manifest: None,
        inputs: hirsel_driver_fixtures::request_inputs(source, dir),
        store: dir.join("store"),
        library: LibraryInput::Sources,
        entry: None,
    }
}

#[test]
fn damaged_and_orphaned_body_records_self_heal_and_persist_tombstones() {
    const APP: &str = "fn helper(x: u8) -> u8 { x + 1u8 }\npub fn main() -> u8 { helper(6u8) }\n";
    let dir = tempfile::tempdir().unwrap();
    let initial = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(APP, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(initial.accepted(), "{:?}", initial.diagnostics);

    let store_path = dir.path().join("store");
    let store = Store::cas(&store_path).unwrap();
    let helper = DefPath::from_full("app@1/main/helper").unwrap();
    let (_, record) = check_index::ProgramIndex::open(&store)
        .unwrap()
        .live(&helper)
        .unwrap();

    // Case 1: orphaned HEAD whose IR entry is missing from every pack index
    // heals proactively on the very first check pass.
    store.forget(IR, record);
    let healed_orphan = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(APP, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(healed_orphan.accepted(), "{:?}", healed_orphan.diagnostics);
    assert!(
        healed_orphan.rechecked.contains(&helper),
        "orphaned HEAD must recheck inline: {:?}",
        healed_orphan.rechecked
    );
    assert!(healed_orphan.demand(&helper).unwrap().ir().is_ok());

    // Case 2: same-length IR damage triggers a recoverable DamagedBody error on
    // raw `ir()`, persists the tombstone immediately to disk, marks the product
    // damaged so retained working sets cannot reuse it, and heals inline when
    // checked with `verify_body_ir = true` (the CLI self-heal retry path).
    let (_, record2) = check_index::ProgramIndex::open(&store)
        .unwrap()
        .live(&helper)
        .unwrap();
    assert!(store.damage(IR, record2, |b| *b.last_mut().unwrap() ^= 1));
    let reused = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(APP, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(reused.rechecked.is_empty(), "{:?}", reused.rechecked);
    let product = reused.demand(&helper).unwrap();
    let err = product.ir().err().unwrap();
    assert!(
        crate::is_recoverable_damaged_body(&err),
        "local damaged body must be recoverable: {err}"
    );
    assert!(
        product.is_damaged(),
        "damaged product must mark itself invalid for retained working sets"
    );
    // Tombstone must already be durable on disk without an extra commit_all().
    let mut fresh_packs = crate::store::packs::Packs::new(
        store_path.join("packs"),
        crate::store::hpack::Key::user().unwrap(),
        crate::store::packs::CAPACITY,
    );
    let persisted = fresh_packs
        .get((HEAD, record2.0), crate::store::hpack::LOCAL)
        .unwrap()
        .expect("tombstone persisted on disk");
    assert!(persisted.as_ref().is_empty());

    // Repair pass rechecks and heals cleanly.
    let mut repair = Driver::new(hirsel_compiler_id::IDENTITY);
    repair.verify_body_ir = true;
    let healed = repair
        .check(request(APP, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(healed.rechecked.contains(&helper), "{:?}", healed.rechecked);
    assert!(healed.demand(&helper).unwrap().ir().is_ok());
}
