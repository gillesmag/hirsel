//! PACK-17 G8c counts the slot and checkout of every installed Place.
use super::*;
use hirsel_pack::packed_place::{PackedImage, PackedSlot};
use hirsel_rt_kernel::run_stop::ContainedWorker;

#[test]
fn dormant_dispatch_places() {
    dormant_places("dispatch_main", place_installer(), false);
}

/// The same registration in an image whose factory takes it from its installation.
#[test]
fn dormant_handoff_places() {
    dormant_places("handoff_main", launch_installer(), true);
}

fn dormant_places(entry: &str, installer: &'static hirsel_code::ServingInstaller, handoff: bool) {
    const COUNT: usize = 50_000;
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let package = fixture(dir.path());
    let selection = |name| {
        hirsel_core_driver::ExportSelection::plain(
            DefPath::from_full(&format!("local/mixed@1/main/{name}")).unwrap(),
        )
    };
    let (bytes, recipe) = public_place(dir.path(), &package, "cranelift", entry);
    let table = Module::parse(&bytes).unwrap().binding_table().unwrap();
    assert_eq!(table.unwrap().handoff.is_some(), handoff, "{entry}");
    let caller = compile(
        dir.path(),
        &package,
        "cranelift",
        &[selection("exercise_compute")],
    )
    .unwrap();
    let loader = installer.loader();

    loader.admit_module(&caller).unwrap();
    let compute = caller_entry(loader, &caller, "exercise_compute");
    let image = PackedImage::open(installer, &recipe, &bytes, hirsel_mod::digest(&bytes)).unwrap();
    ContainedWorker::scope(|worker| {
        let install = |worker: &mut ContainedWorker| {
            let slot = PackedSlot::new(loader);
            let staged = slot.stage(worker, 0, &image, 16 << 20, 1 << 20)?;
            staged.publish(worker).map(|place| {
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
            "G8c {entry} {COUNT} Places, {} byte pages, {delta} bytes, {:.2} bytes/Place",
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
                (BindingOperation::Compute, 0),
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
            "G8c {entry} used {delta} bytes"
        );
    })
    .unwrap();
}
