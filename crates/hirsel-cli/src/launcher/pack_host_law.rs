/// A stand-in pack host (launch.md "Serving executor"). It answers its first Start with
/// Started under the child the launcher named, sends the Place's open report on the
/// lifecycle stream that came with the order, reports a clean end when ordered to stop,
/// and exits without answering a second Start.
const PACK_HOST: &str = r#"#!/usr/bin/env python3
import socket, struct
orders = socket.socket(fileno=3)
child = open("child", "rb").read()
def order():
    head, fds, _, _ = socket.recv_fds(orders, 4, 4)
    size = struct.unpack("<I", head)[0]
    body = b""
    while len(body) < size:
        body += orders.recv(size - len(body))
    return struct.unpack("<I", body[:4])[0], body, fds
def tell(body):
    orders.sendall(struct.pack("<I", len(body)) + body)
tag, body, fds = order()
assert tag == 1 and len(fds) == 2 and child[:-12] in body
tell(struct.pack("<I", 1) + child)
socket.socket(fileno=fds[0]).sendall(open("opened", "rb").read())
tag, body, _ = order()
assert tag == 2 and body[4:] == child
tell(struct.pack("<I", 3) + child + struct.pack("<Ii", 0, 0))
order()
"#;

/// Images whose assembly 0 has a Place module.
struct Modules(Scripts);

impl Images for Modules {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        let mut image = self.0.resolve(assembly)?;
        if assembly[0] == 0 {
            image.packed = Some(super::PackedRelease {
                code: PathBuf::new(),
                root: hirsel_core_ids::ContentHash(assembly),
                module: image.path.clone(),
            });
        }
        Ok(image)
    }

    fn collect(
        &self,
        keep: &BTreeSet<[u8; 32]>,
        reserved: &dyn Fn(hirsel_core_driver::code_admission::ObjectKey) -> bool,
    ) -> std::io::Result<u64> {
        self.0.collect(keep, reserved)
    }
}

/// An assembly with a Place module starts no process: the pack host is ordered to start
/// it, and its lifecycle stream, stop and end carry the identity of a process child. An
/// assembly without a module still runs as a process. A child the pack host never
/// answered for is refused when that host is lost.
#[test]
fn assembly_with_a_place_module_is_served_by_the_pack_host() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let scripts = ["touch ran-0\nexec sleep 30", "touch ran-1\nexec sleep 30"];
    let launcher =
        Launcher::new(&state, Leader, || Ok(Modules(images(dir.path(), &scripts)))).unwrap();
    let mut rig = Rig { dir, launcher };
    let work = rig.work();
    rig.bind();
    let mut opened = Vec::new();
    let ready = PlaceReady {
        version: 0,
        store_hi: 0,
        store_lo: 0,
        release: vec![4; 32],
        ready_ns: 1,
        read: Vec::new(),
    };
    write_frame(&mut opened, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    let packed = serving(3);
    fs::write(work.join("child"), packed.encode()).unwrap();
    let host = work.join("pack-host");
    fs::write(&host, PACK_HOST).unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervise_pack_host(host, work.clone());

    rig.ask(launch(0, &work, Mode::Serving(3, serve(0, None))));
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &packed))
    });
    assert!(
        !work.join("ran-0").exists(),
        "a packed Place ran as a process"
    );
    rig.ask(Request::Stop(packed.clone()));
    let events = rig.until(|e| ended(e, &packed));
    let status = events.iter().find_map(|e| match e {
        Event::Ended(c, end) if c == &packed => Some(end.status),
        _ => None,
    });
    assert_eq!(status, Some(Status::Code(0)));

    rig.ask(launch(1, &work, Mode::Serving(4, serve(0, None))));
    let end = Instant::now() + Duration::from_secs(10);
    while !work.join("ran-1").exists() {
        assert!(Instant::now() < end, "the process image never ran");
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    rig.ask(Request::Kill(serving(4)));
    rig.until(|e| ended(e, &serving(4)));

    let lost = serving(5);
    rig.ask(launch(0, &work, Mode::Serving(5, serve(0, None))));
    let events = rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Refused(c, _) if c == &lost))
    });
    let refusal = events.iter().find_map(|e| match e {
        Event::Refused(c, why) if c == &lost => Some(why.clone()),
        _ => None,
    });
    assert_eq!(
        refusal,
        Some(Refusal::Spawn("the pack host was lost".into()))
    );
}
