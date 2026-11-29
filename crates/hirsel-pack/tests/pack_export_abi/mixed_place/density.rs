//! PACK-17 G8c counts the slot and checkout of every installed Place.
use super::*;
use hirsel_core_rt::run_stop::ContainedWorker;
use hirsel_pack::packed_place::{PackedImage, PackedSlot};

#[test]
fn dormant_dispatch_places() {
    const COUNT: usize = 50_000;
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let package = fixture(dir.path());
    let selection = |name| {
        hirsel_core_driver::ExportSelection::plain(
            DefPath::from_full(&format!("local/mixed@1/main/{name}")).unwrap(),
        )
    };
    let bytes = compile(
        dir.path(),
        &package,
        "cranelift",
        &[selection("dispatch_place")],
        Some(&selection("schema")),
    )
    .unwrap();
    let caller = compile(
        dir.path(),
        &package,
        "cranelift",
        &[selection("schema_word"), selection("exercise_compute")],
        None,
    )
    .unwrap();
    let loader = place_installer().loader();

    loader.admit_module(&caller).unwrap();
    let (identity, revision) = checked_schema(&caller_entry(loader, &caller, "schema_word"));
    let compute = caller_entry(loader, &caller, "exercise_compute");
    let schema = hirsel_mod::Descriptor {
        identity: &identity,
        revision: Some(&revision),
    };
    let image = PackedImage::open(place_installer(), &bytes, hirsel_mod::digest(&bytes)).unwrap();
    ContainedWorker::scope(|worker| {
        let install = |worker: &mut ContainedWorker| {
            let slot = PackedSlot::new(loader).unwrap();
            slot.install(worker, 0, &image, schema, 16 << 20, 1 << 20)
                .map(|place| {
                    let stop = place.stop_handle();
                    assert_eq!(stop.end_reason(), None);
                    (slot, place, stop)
                })
        };
        let (warm, place, warm_stop) = install(worker).unwrap();
        assert_eq!(place.entries().len(), 1);
        place.retire(worker).unwrap();
        drop(warm_stop);
        drop(warm);
        loader.reclaim().unwrap();
        let resident = || {
            let kib = hirsel_core_rt::host::resident_kib();
            assert_ne!(kib, 0, "resident set unavailable");
            kib * 1024
        };
        let before = resident();
        let mut places = Vec::with_capacity(COUNT);
        for at in 0..COUNT {
            match install(worker) {
                Ok(place) => places.push(place),
                Err(error) => {
                    panic!(
                        "Place {at} refused: {error:?}; {} bytes resident above the pool\n{}",
                        resident().saturating_sub(before),
                        hirsel_core_rt::host::memory_diagnostics(),
                    );
                }
            }
        }
        let delta = resident().saturating_sub(before);
        eprintln!(
            "G8c {COUNT} Places, {} byte pages, {delta} bytes, {:.2} bytes/Place",
            hirsel_rt_kernel::extent::page_bytes(),
            delta as f64 / COUNT as f64
        );
        assert!(places[1].2.request_host_stop());
        assert!(!places[1].2.request_host_stop());
        assert_eq!(
            places[1].1.execution().end_reason(),
            Some(hirsel_rt_kernel::run_stop::EndReason::HostStop)
        );
        assert_eq!(places[0].2.end_reason(), None);
        // Dispatch after measuring, when all the later activations have released their builders.
        assert_eq!(
            serving::served(
                worker,
                &mut loader.worker(),
                &mut places[0].1,
                RegistrationKind::Compute,
                &compute,
                7,
                hirsel_pack::loader_handle(loader).unwrap(),
            ),
            Ok(7),
        );
        for (_, place, _) in places {
            place.retire(worker).unwrap();
        }
        assert!(
            delta <= 512 * COUNT as u64 && delta <= 25 << 20,
            "G8c used {delta} bytes"
        );
    })
    .unwrap();
}
