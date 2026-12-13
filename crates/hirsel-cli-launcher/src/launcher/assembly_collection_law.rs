use super::{beside_publication, cached_assembly};
use crate::launcher::{
    Admission, Launcher,
    Lifecycle::Leader,
    laws::Rig,
    objects::AssembledArtifact,
    session::{Event, Failure, Request},
    stores::Stores,
};
use hirsel_core_driver::{AssemblyRecord, test_fixtures::admission::limits};
use hirsel_core_ids::ContentHash;
use std::{fs, time::Duration};

#[test]
fn cached_assembly_survives_collection_until_it_can_be_reserved() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let compiler = hirsel_compiler_id::IDENTITY;
    let stores = Stores::open(compiler, state, Duration::from_secs(86400)).unwrap();
    let records = stores.records();
    let admission = Admission::open(
        compiler,
        state,
        records.clone(),
        limits(),
        1 << 20,
        Default::default(),
    )
    .unwrap();
    let launcher = Launcher::new(state, Leader, || Ok(stores)).unwrap();
    let mut rig = Rig { dir, launcher };
    rig.launcher.admit_with(admission).unwrap();
    let ad = rig.launcher.admitting.as_ref().unwrap().admission();

    let bytes = b"module selected for a new attempt";
    let recipe = hirsel_core_ir::release_recipe::ObjectRef {
        hash: ContentHash([7; 32]),
        len: 0,
    };
    let toolchain = ContentHash([8; 32]);
    let record = AssemblyRecord::new_packed(
        recipe,
        toolchain,
        hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64,
        bytes,
    );
    let module = records.module_path(record.identity);
    records
        .put_assembly(&record, AssembledArtifact::Packed(bytes))
        .unwrap();
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    let mut collected = false;

    let (selected, publishing) = cached_assembly(&ad.publish, || {
        let hit =
            records.find_cached(recipe.hash, toolchain, ContentHash::default(), false, true)?;
        if let Ok(available) = ad.publish.try_lock() {
            drop(available);
            assert!(matches!(
                rig.ask(Request::Collect(vec![])).as_slice(),
                [Event::Collected(_)]
            ));
            collected = true;
        }
        Ok(hit)
    })
    .unwrap()
    .unwrap();
    assert_eq!(selected.identity, record.identity);
    assert_eq!(
        fs::read(&module).expect("cache hit disappeared before reservation"),
        bytes
    );
    drop(publishing);

    if collected {
        assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    }
    assert_eq!(rig.ask(Request::Collect(vec![])), [Event::Collected(2)]);
    assert!(!module.exists());
}

#[test]
fn assembly_runs_while_the_admitted_objects_publish() {
    let (built, publishing_waits) = std::sync::mpsc::channel();
    let answer = beside_publication(
        move || {
            publishing_waits
                .recv_timeout(Duration::from_secs(30))
                .map_err(|_| Failure::Unassembled("publication waited alone".into()))
        },
        move || {
            built.send(()).unwrap();
            7
        },
    );
    assert_eq!(answer, Ok(7));
}

#[test]
fn a_failed_publication_refuses_a_finished_assembly() {
    let refusal = Failure::Unassembled("store refused the recipe".into());
    let failed = refusal.clone();
    assert_eq!(beside_publication(move || Err(failed), || 7), Err(refusal));
}
