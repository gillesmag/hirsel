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

#[allow(unused_imports)]
mod published_body_record_test {
    use super::super::*;
    use crate::tests::{library_request, request};
    use hirsel_core_eval as eval;
    use hirsel_core_ir::FuncId;
    /// Oracle: an independent encode and digest.
    #[test]
    fn publishes_a_checked_body_record_that_runs_like_the_checked_body() {
        let full = |ir: &Module| {
            let mut bytes = Vec::new();
            hirsel_core_ids::encoding::write_compact_vec(&mut bytes, ir).unwrap();
            ContentHash::of_parts("hirsel.core-ir.v1", [&bytes[..]])
        };
        let dir = tempfile::tempdir().unwrap();
        let source = "fn answer() -> u64 { 6 * 7 }\nfn wider(a: u64, b: u64) -> u64 { if a > b { a * b } else { a + b + 1 } }\n";
        let check = || {
            let product = Driver::new(hirsel_compiler_id::IDENTITY)
                .check(request(source, dir.path()), &mut Meter::new(false))
                .unwrap();
            assert!(product.accepted(), "{:?}", product.diagnostics);
            product
        };
        let product = check();
        let answer = DefPath::from_full("app@1/main/answer").unwrap();
        let d = &product.definitions[&answer];
        let value = eval::run(d.ir().unwrap(), d.check.function.unwrap(), &[], 1_000_000).outcome;
        assert_eq!(value, eval::Outcome::Returned(vec![42]));
        let store = Store::cas(&dir.path().join("store")).unwrap();
        let index = check_index::ProgramIndex::open(&store).unwrap();
        assert_eq!(index.root, Some(product.root));
        let (_, record) = index.live(&d.definition).unwrap();
        let body = store.get_body(record).unwrap().unwrap();
        let disk: DiskCheck =
            encoding::read_compact(store.get_body_head(record).unwrap().unwrap().head()).unwrap();
        let ir = crate::body::decode_ir(body.ir()).unwrap();
        assert_eq!(
            eval::run(&ir, FuncId(disk.function.unwrap()), &[], 1_000_000).outcome,
            value
        );
        let reopened = check();
        assert!(reopened.rechecked.is_empty());
        let mut scratch = Vec::new();
        for d in product.definitions.values() {
            let expected = full(d.ir().unwrap());
            assert_eq!(d.ir_hash(), expected, "fresh {}", d.definition);
            assert_eq!(
                reopened.definitions[&d.definition].ir_hash(),
                expected,
                "reopened"
            );
            assert_eq!(
                full(reopened.definitions[&d.definition].ir().unwrap()),
                expected
            );
            // The scratch holds the previous, unequal module's bytes.
            assert_eq!(
                crate::body::ir_hash(d.ir().unwrap(), &mut scratch).unwrap(),
                expected
            );
        }
        let image_dir = tempfile::tempdir().unwrap();
        let (_, image) = Driver::new(hirsel_compiler_id::IDENTITY)
            .produce_image(
                library_request("pub fn answer() -> u64 { 7u64 }", image_dir.path()),
                &mut Meter::new(false),
            )
            .unwrap();
        let image = CoreImage::open(hirsel_compiler_id::IDENTITY, &image.unwrap().store_root())
            .unwrap()
            .unwrap();
        let demanded = image
            .demand(&DefPath::from_full("core@1/lib/answer").unwrap())
            .unwrap();
        assert_eq!(demanded.ir_hash(), full(demanded.ir().unwrap()), "image");
    }
}

#[test]
fn refusal_version_rejects_old_rows_and_preserves_success_bytes() {
    use hirsel_core_ids::encoding;
    use hirsel_core_resolve::Refusal;
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Rows(
        #[serde(
            serialize_with = "super::write_refusals",
            deserialize_with = "super::read_refusals"
        )]
        Vec<Refusal>,
    );
    let encode = |rows: &Vec<Refusal>| {
        let mut bytes = vec![];
        encoding::write_compact_vec(&mut bytes, rows).unwrap();
        bytes
    };
    let mut empty = vec![];
    encoding::write_compact_vec(&mut empty, &Rows(vec![])).unwrap();
    assert_eq!(empty, encode(&vec![]));
    let dir = tempfile::tempdir().unwrap();
    let p = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            request("fn f(x: u32) {}\nfn entry() { f(true) }", dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    assert_eq!(p.diagnostics.len(), 1);
    let old = encode(&p.diagnostics);
    assert!(encoding::read_compact::<Rows>(&old).is_err());
    let mut bytes = vec![];
    encoding::write_compact_vec(&mut bytes, &Rows(p.diagnostics.clone())).unwrap();
    let roundtrip = encoding::read_compact::<Rows>(&bytes).unwrap();
    assert_eq!(roundtrip.0[0].comparison, p.diagnostics[0].comparison);
}
