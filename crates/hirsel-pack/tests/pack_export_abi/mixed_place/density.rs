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
    dormant_places("handoff_main", place_installer(), true);
}

/// Place classes L7 (docs/spec/launch.md "Cold children", "Front route"): registering
/// 50,000 cold class children through the 9050 path (`Bind(group, "")` with no listener)
/// leaves the pack host's resident memory ledger and installed set unchanged, opens zero
/// descriptors in the launcher, and keeps the launcher's resident delta under the G8c
/// 512 B/Place and 25 MiB ceilings.
#[test]
fn cold_class_children_through_place_route() {
    use std::io::{Read, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    const COUNT: usize = 50_000;
    const BATCH: usize = 500;
    const REQUEST_HELLO: u32 = 0;
    const REQUEST_BIND: u32 = 1;
    const REQUEST_CLOSE: u32 = 2;
    const EVENT_INVENTORY: u32 = 0;
    const EVENT_BOUND: u32 = 5;
    const EVENT_CLOSED: u32 = 7;

    struct LauncherGuard(std::process::Child);
    impl Drop for LauncherGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn write_bind_frame(out: &mut Vec<u8>, name: &[u8; 33], incarnation: u64) {
        // Request::Bind(Group { name, incarnation }, "")
        let body_len = (4 + 4 + name.len() + 8 + 4) as u32;
        out.extend_from_slice(&body_len.to_le_bytes());
        out.extend_from_slice(&REQUEST_BIND.to_le_bytes());
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&incarnation.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    }

    fn write_close_frame(out: &mut Vec<u8>, name: &[u8; 33], incarnation: u64) {
        let body_len = (4 + 4 + name.len() + 8) as u32;
        out.extend_from_slice(&body_len.to_le_bytes());
        out.extend_from_slice(&REQUEST_CLOSE.to_le_bytes());
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&incarnation.to_le_bytes());
    }

    fn read_frame_into(stream: &mut UnixStream, buf: &mut Vec<u8>) -> u32 {
        let mut hdr = [0u8; 4];
        stream.read_exact(&mut hdr).unwrap();
        let len = u32::from_le_bytes(hdr) as usize;
        buf.resize(len, 0);
        stream.read_exact(buf).unwrap();
        u32::from_le_bytes(buf[..4].try_into().unwrap())
    }

    fn place_key(index: usize, buf: &mut [u8; 33]) {
        buf[0] = b'c';
        let mut n = index;
        for slot in buf[1..].iter_mut().rev() {
            *slot = b'0' + (n % 10) as u8;
            n /= 10;
        }
    }

    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("s");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&state)
        .unwrap();
    let control = state.join("c.sock");

    // A listener-less Bind needs the installed launcher and its supervisor.
    // The test process below hosts the Place itself.
    let install = tempfile::tempdir_in(std::env::var_os("XDG_CACHE_HOME").unwrap()).unwrap();
    let prefix = install_toolchain(install.path());
    let helpers = prefix.join("libexec/hirsel");
    std::fs::create_dir_all(&helpers).unwrap();
    std::fs::copy(
        input("HIRSEL_TEST_SUPERVISOR").join("supervisor"),
        helpers.join("supervisor"),
    )
    .unwrap();
    let mut launcher = LauncherGuard(
        Command::new(prefix.join("hirsel"))
            .args(["dev", "launcher", "--control"])
            .arg(&control)
            .arg("--state")
            .arg(&state)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let pid = launcher.0.id();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stream = loop {
        match UnixStream::connect(&control) {
            Ok(stream) => break stream,
            Err(_) if Instant::now() < deadline => {
                if let Some(status) = launcher.0.try_wait().unwrap() {
                    let mut diagnostic = String::new();
                    launcher
                        .0
                        .stderr
                        .take()
                        .unwrap()
                        .read_to_string(&mut diagnostic)
                        .unwrap();
                    panic!("launcher exited {status} before listening: {diagnostic}");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("launcher never opened control socket: {error}"),
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();

    // Warm the pack host image with one install + retire + reclaim, matching `dormant_places`.
    let installer = place_installer();
    let loader = installer.loader();
    let place = input("HIRSEL_MIXED_CRANELIFT_PLACE");
    let read = |name| std::fs::read(place.join(name)).unwrap();
    let (bytes, recipe, _) = read_place(
        &place.join("place.mod"),
        &place.join("release"),
        &read("place.json"),
        &input("HIRSEL_PREPARED_INSTALL"),
    );
    let image = PackedImage::open(installer, &recipe, &bytes, hirsel_mod::digest(&bytes)).unwrap();
    ContainedWorker::scope(|worker| {
        let slot = PackedSlot::new(loader);
        let staged = slot.stage(worker, 0, &image, 16 << 20, 1 << 20).unwrap();
        let published = staged.publish(worker).unwrap();
        published.retire(worker).unwrap();
        drop(slot);
        loader.reclaim().unwrap();
    })
    .unwrap();

    // Handshake and warm one listener-less Bind + Close on the launcher.
    let mut send_buf = Vec::with_capacity(BATCH * 64);
    let mut recv_buf = Vec::with_capacity(256);
    send_buf.extend_from_slice(&4u32.to_le_bytes());
    send_buf.extend_from_slice(&REQUEST_HELLO.to_le_bytes());
    stream.write_all(&send_buf).unwrap();
    assert_eq!(read_frame_into(&mut stream, &mut recv_buf), EVENT_INVENTORY);

    let mut key = [b'a'; 33];
    key[0] = b'c';
    send_buf.clear();
    write_bind_frame(&mut send_buf, &key, 1);
    stream.write_all(&send_buf).unwrap();
    assert_eq!(read_frame_into(&mut stream, &mut recv_buf), EVENT_BOUND);
    send_buf.clear();
    write_close_frame(&mut send_buf, &key, 1);
    stream.write_all(&send_buf).unwrap();
    assert_eq!(read_frame_into(&mut stream, &mut recv_buf), EVENT_CLOSED);

    let self_resident = || {
        let kib = hirsel_rt_host::host::resident_kib();
        assert_ne!(kib, 0, "resident set unavailable");
        kib * 1024
    };
    let launcher_resident = || {
        hirsel_core_driver::host::process_resident_bytes(pid)
            .expect("launcher resident set unavailable")
    };
    let launcher_fds =
        || hirsel_core_driver::host::process_fd_count(pid).expect("launcher fd count unavailable");

    let launcher_before = launcher_resident();
    let fds_before = launcher_fds();
    let pack_installed_before = loader.installed();
    let pack_before = self_resident();

    for base in (0..COUNT).step_by(BATCH) {
        send_buf.clear();
        for at in base..base + BATCH {
            place_key(at, &mut key);
            write_bind_frame(&mut send_buf, &key, (at + 2) as u64);
        }
        stream.write_all(&send_buf).unwrap();
        for at in base..base + BATCH {
            let tag = read_frame_into(&mut stream, &mut recv_buf);
            assert_eq!(tag, EVENT_BOUND, "cold class child {at} bind refused");
            place_key(at, &mut key);
            assert_eq!(&recv_buf[8..41], &key, "child {at} key mismatch");
            assert_eq!(
                u64::from_le_bytes(recv_buf[41..49].try_into().unwrap()),
                (at + 2) as u64,
                "child {at} incarnation mismatch"
            );
        }
    }

    let pack_delta = self_resident().saturating_sub(pack_before);
    let pack_installed_after = loader.installed();
    let launcher_delta = launcher_resident().saturating_sub(launcher_before);
    let fds_after = launcher_fds();

    eprintln!(
        "G8c cold_class_children {COUNT} Places, {} byte pages, pack {pack_delta} bytes ({:.2} bytes/Place), launcher {launcher_delta} bytes ({:.2} bytes/Place), fds {fds_before}->{fds_after}",
        hirsel_rt_kernel::extent::page_bytes(),
        pack_delta as f64 / COUNT as f64,
        launcher_delta as f64 / COUNT as f64,
    );

    assert_eq!(
        pack_installed_after, pack_installed_before,
        "cold class children must not install into the pack host"
    );
    assert_eq!(
        pack_delta, 0,
        "cold class children changed the pack host memory ledger by {pack_delta} bytes"
    );
    assert_eq!(
        fds_after, fds_before,
        "cold class children opened descriptors in the launcher ({fds_before}->{fds_after})"
    );
    assert!(
        launcher_delta <= 512 * COUNT as u64 && launcher_delta <= 25 << 20,
        "G8c cold_class_children launcher used {launcher_delta} bytes ({:.2} B/child)",
        launcher_delta as f64 / COUNT as f64,
    );

    // Retiring/closing a bound cold child withdraws it cleanly.
    place_key(0, &mut key);
    send_buf.clear();
    write_close_frame(&mut send_buf, &key, 2);
    stream.write_all(&send_buf).unwrap();
    assert_eq!(read_frame_into(&mut stream, &mut recv_buf), EVENT_CLOSED);
    drop(image);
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
            let kib = hirsel_rt_host::host::resident_kib();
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
                        hirsel_rt_host::host::memory_diagnostics(),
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
