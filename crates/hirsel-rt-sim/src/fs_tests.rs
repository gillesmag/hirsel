use crate::{SIM_SECTOR_BYTES, SimCoordinator, SimFsFault, SimFsOutcome, SimMountId};
use hirsel_core_ids::host_op::{CLOSE, MODE_DIRECT, MODE_DURABLE, OPEN};
use hirsel_rt_kernel::provider::{Buffer, Request};

#[test]
fn world_sim_fs_mode_durable_survives_power_cut_without_sync() {
    let mut coord = SimCoordinator::new(0xF5_9549);
    let mount_id = SimMountId(coord.alloc_object_id());
    let root = coord.world.fs.create_mount(mount_id);

    let f_dur = coord
        .world
        .fs
        .open_file(root, b"durable.log", MODE_DURABLE, 100)
        .expect("open durable");
    let f_direct = coord
        .world
        .fs
        .open_file(root, b"direct.log", MODE_DIRECT, 100)
        .expect("open direct");
    let f_buf = coord
        .world
        .fs
        .open_file(root, b"buffered.log", 1, 100)
        .expect("open buffered");
    let f_over = coord
        .world
        .fs
        .open_file(root, b"overwrite.log", 4, 100)
        .expect("open overwrite");
    coord
        .world
        .fs
        .write_file(f_over, Some(0), b"old-baseline-longer-payload", 100)
        .expect("write baseline");
    coord.world.fs.sync_file(f_over).expect("sync baseline");
    coord.world.fs.close_file(f_over).expect("close baseline");

    let f_mixed_dur = coord
        .world
        .fs
        .open_file(root, b"mixed.log", MODE_DURABLE, 100)
        .expect("open mixed durable");
    let f_mixed_buf = coord
        .world
        .fs
        .open_file(root, b"mixed.log", 4, 100)
        .expect("open mixed buffered");

    coord.world.fs.sync_dir(root).expect("sync_dir");

    let dur_payload = vec![0x33u8; (SIM_SECTOR_BYTES * 2) as usize];
    coord
        .world
        .fs
        .write_file(f_dur, Some(0), &dur_payload, 200)
        .expect("durable write");
    let direct_payload = b"odirect-dsync-segment-001";
    coord
        .world
        .fs
        .write_file(f_direct, Some(0), direct_payload, 200)
        .expect("direct write");
    coord
        .world
        .fs
        .write_file(f_buf, Some(0), b"unsynced-buffered-payload", 200)
        .expect("buffered write");

    let f_over_dur = coord
        .world
        .fs
        .open_file(root, b"overwrite.log", MODE_DURABLE, 210)
        .expect("reopen overwrite durable");
    let short_payload = b"fresh-short";
    coord
        .world
        .fs
        .write_file(f_over_dur, Some(0), short_payload, 210)
        .expect("overwrite durable write");

    coord
        .world
        .fs
        .write_file(f_mixed_buf, Some(SIM_SECTOR_BYTES), b"VOLATILE", 220)
        .expect("mixed buffered write");
    coord
        .world
        .fs
        .write_file(f_mixed_dur, Some(0), b"DUR", 225)
        .expect("mixed durable write");

    let f_unsynced_dir = coord
        .world
        .fs
        .open_file(root, b"unsynced_dir.log", MODE_DURABLE, 230)
        .expect("open unsynced_dir");
    coord
        .world
        .fs
        .write_file(f_unsynced_dir, Some(0), b"needs-sync-dir", 230)
        .expect("write unsynced_dir");

    for fh in [
        f_dur,
        f_direct,
        f_buf,
        f_over_dur,
        f_mixed_dur,
        f_mixed_buf,
        f_unsynced_dir,
    ] {
        coord.world.fs.close_file(fh).expect("close");
    }

    assert!(
        coord
            .world
            .fs
            .mount(mount_id)
            .expect("mount")
            .pending_durable
            .is_empty(),
        "completed MODE_DURABLE / MODE_DIRECT writes must not remain in pending_durable"
    );

    let empty_buf = Buffer {
        data: std::ptr::null_mut(),
        len: 0,
        capacity: 0,
    };
    let cmd = b"//sim-world-fs/power_cut";
    let mut req = Request {
        operation: OPEN,
        mode: 4,
        handle: root,
        path: cmd.as_ptr(),
        path_len: cmd.len(),
        buffer: empty_buf,
        site: 0,
    };
    let (step, scheduled) = unsafe { coord.world.fs.handle_request(&mut req, 0, 250, None) };
    assert!(scheduled.is_none());
    assert_eq!(
        step.outcome.error.tag, 0,
        "power_cut control open succeeded"
    );
    let mut close_req = Request {
        operation: CLOSE,
        mode: 0,
        handle: step.outcome.value,
        path: std::ptr::null(),
        path_len: 0,
        buffer: empty_buf,
        site: 0,
    };
    let (close_step, _) = unsafe { coord.world.fs.handle_request(&mut close_req, 0, 250, None) };
    assert_eq!(close_step.outcome.error.tag, 0);

    let img = coord.world.fs.mount(mount_id).expect("mount");
    assert_eq!(img.crashes, 1);
    assert!(
        img.torn_writes.is_empty(),
        "completed MODE_DURABLE writes must not tear on power_cut"
    );

    let r_dur = coord
        .world
        .fs
        .open_file(root, b"durable.log", 0, 300)
        .expect("reopen durable");
    let got_dur = coord
        .world
        .fs
        .read_file(r_dur, Some(0), dur_payload.len() + 16)
        .expect("read durable");
    assert_eq!(
        got_dur, dur_payload,
        "MODE_DURABLE write in synced dir must survive power_cut without explicit sync"
    );
    coord.world.fs.close_file(r_dur).expect("close");

    let r_direct = coord
        .world
        .fs
        .open_file(root, b"direct.log", 0, 300)
        .expect("reopen direct");
    let got_direct = coord
        .world
        .fs
        .read_file(r_direct, Some(0), 64)
        .expect("read direct");
    assert_eq!(
        got_direct.as_slice(),
        direct_payload,
        "MODE_DIRECT write in synced dir must survive power_cut without explicit sync"
    );
    coord.world.fs.close_file(r_direct).expect("close");

    let r_buf = coord
        .world
        .fs
        .open_file(root, b"buffered.log", 0, 300)
        .expect("reopen buffered");
    let got_buf = coord
        .world
        .fs
        .read_file(r_buf, Some(0), 64)
        .expect("read buffered");
    assert!(
        got_buf.is_empty(),
        "non-MODE_DURABLE write must drop on power_cut without explicit sync"
    );
    coord.world.fs.close_file(r_buf).expect("close");

    let r_over = coord
        .world
        .fs
        .open_file(root, b"overwrite.log", 0, 300)
        .expect("reopen overwrite");
    let got_over = coord
        .world
        .fs
        .read_file(r_over, Some(0), 64)
        .expect("read overwrite");
    assert_eq!(
        got_over.as_slice(),
        short_payload,
        "MODE_DURABLE truncate+write must persist the new shorter extent"
    );
    coord.world.fs.close_file(r_over).expect("close");

    let r_mixed = coord
        .world
        .fs
        .open_file(root, b"mixed.log", 0, 300)
        .expect("reopen mixed");
    let got_mixed = coord
        .world
        .fs
        .read_file(r_mixed, Some(0), (SIM_SECTOR_BYTES as usize) + 32)
        .expect("read mixed");
    assert_eq!(
        got_mixed.as_slice(),
        b"DUR",
        "MODE_DURABLE write must persist while unsynced buffered write on same inode drops"
    );
    coord.world.fs.close_file(r_mixed).expect("close");

    assert_eq!(
        coord.world.fs.open_file(root, b"unsynced_dir.log", 0, 300),
        Err(2),
        "MODE_DURABLE file creation still requires sync_dir for directory entry durability"
    );
}

#[test]
fn world_sim_fs_mode_durable_eio_tears_deterministically_across_seeds() {
    let run_once = |seed: u64| {
        let mut coord = SimCoordinator::new(seed);
        let mount_id = SimMountId(coord.alloc_object_id());
        let root = coord.world.fs.create_mount(mount_id);

        let fh = coord
            .world
            .fs
            .open_file(root, b"seg.log", MODE_DURABLE, 100)
            .expect("open seg");
        coord.world.fs.sync_dir(root).expect("sync_dir");
        let baseline = vec![0x11u8; (SIM_SECTOR_BYTES * 2) as usize];
        coord
            .world
            .fs
            .write_file(fh, Some(0), &baseline, 150)
            .expect("baseline durable write");

        let site = coord.world.fs.mount(mount_id).expect("mount").site_counter;
        coord
            .world
            .fs
            .mount_mut(mount_id)
            .expect("mount mut")
            .scripted_faults
            .insert(site, SimFsFault::Eio);
        let replacement = vec![0x99u8; (SIM_SECTOR_BYTES * 2) as usize];
        assert_eq!(
            coord.world.fs.write_file(fh, Some(0), &replacement, 200),
            Err(5),
            "scripted Eio must fail the write while leaving it pending on disk"
        );
        coord.world.fs.close_file(fh).expect("close");

        assert!(coord.world.fs.power_cut(mount_id));
        let img = coord.world.fs.mount(mount_id).expect("mount");
        assert_eq!(img.torn_writes.len(), 1);
        assert_eq!(img.torn_writes[0].path, "/seg.log");
        assert!(matches!(
            img.torn_writes[0].outcome,
            SimFsOutcome::Torn(ref t) if t.candidates.len() == 2
        ));
        let torn = img.torn_writes.clone();
        let rf = coord
            .world
            .fs
            .open_file(root, b"seg.log", 0, 300)
            .expect("reopen seg");
        let after = coord
            .world
            .fs
            .read_file(rf, Some(0), (SIM_SECTOR_BYTES * 2) as usize)
            .expect("read seg");
        (torn, after)
    };

    let (torn_a, bytes_a) = run_once(0xD0_9549);
    let (torn_b, bytes_b) = run_once(0xD0_9549);
    assert_eq!(
        torn_a, torn_b,
        "identical seed must produce identical tear receipts"
    );
    assert_eq!(
        bytes_a, bytes_b,
        "identical seed must produce identical post-cut bytes"
    );
}
