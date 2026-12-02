/// A stand-in pack host (launch.md "Serving executor"). It answers its first Start with
/// Started under the child the launcher named, sends the Place's open report on the
/// lifecycle stream that came with the order, reports a clean end when ordered to stop,
/// and exits without answering a last Start. It takes one Stage order, which it reports
/// staged; it saves what the lifecycle stream carried after it staged, answers there as
/// a head that refuses the candidate, and requires the abandon order next. It refuses the
/// Publish order that follows. It refuses a second Stage for naming other grants, requires
/// the head's stop, ends it, and requires the start of the staged release (assembly 2)
/// under the same child, which it serves until ordered to stop. It fails if the lifecycle
/// stream carried anything at another time.
const PACK_HOST: &str = r#"#!/usr/bin/env python3
import os, socket, struct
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
life = socket.socket(fileno=fds[0])
life.sendall(open("opened", "rb").read())
def quiet():
    life.setblocking(False)
    try:
        return not life.recv(1)
    except BlockingIOError:
        return True
    finally:
        life.setblocking(True)
tag, body, _ = order()
assert tag == 4 and body[4:4 + len(child)] == child and quiet()
tell(struct.pack("<I", 4) + child)
head = life.recv(4, socket.MSG_WAITALL)
frame = head + life.recv(struct.unpack("<I", head)[0], socket.MSG_WAITALL)
open("relayed.part", "wb").write(frame)
os.rename("relayed.part", "relayed")
life.sendall(open("refusal", "rb").read())
tag, body, _ = order()
assert tag == 6 and body[4:] == child
tag, body, _ = order()
assert tag == 5 and body[4:] == child
why = b"no replacement is staged"
tell(struct.pack("<I", 6) + child + struct.pack("<II", 1, len(why)) + why)
tag, body, _ = order()
assert tag == 4 and body[4:4 + len(child)] == child and quiet()
tell(struct.pack("<I", 6) + child + struct.pack("<I", 0))
tag, body, _ = order()
assert tag == 2 and body[4:] == child and quiet()
tell(struct.pack("<I", 3) + child + struct.pack("<Ii", 0, 0))
tag, body, fds = order()
assert tag == 1 and len(fds) == 2 and child[:-12] in body
assert struct.pack("<I", 32) + bytes([2] * 32) in body
tell(struct.pack("<I", 1) + child)
life = socket.socket(fileno=fds[0])
life.sendall(open("opened", "rb").read())
tag, body, _ = order()
assert tag == 2 and body[4:] == child and quiet()
tell(struct.pack("<I", 3) + child + struct.pack("<Ii", 0, 0))
order()
"#;

/// Images whose assemblies 0 and 2 have a Place module. Assembly 2 has no executable,
/// so only the pack host can serve it.
struct Modules(Scripts);

impl Images for Modules {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        let mut image = self.0.resolve(assembly)?;
        let super::Artifact::Executable { path, place, .. } = &mut image.artifact else {
            unreachable!("a script is a linked image")
        };
        let release = super::PackedRelease {
            code: PathBuf::new(),
            root: hirsel_core_ids::ContentHash(assembly),
            module: path.clone(),
        };
        match assembly[0] {
            0 => *place = Some(release),
            2 => image.artifact = super::Artifact::Packed(release),
            _ => {}
        }
        Ok(image)
    }

    fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
        self.resolve(digest)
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
/// answered for is refused when that host is lost. The Place's head is told of a
/// replacement only once the pack host has staged it, is not told of a publication the
/// pack host refused, and a replacement without a Place module is refused unordered. A
/// candidate the head refuses is abandoned before the next order. A replacement the pack
/// host refuses for naming other grants is replaced cold: the head is stopped and ends,
/// and the new release starts packed under the same child.
#[test]
fn assembly_with_a_place_module_is_served_by_the_pack_host() {
    if super::pack_host::retirement_law::exercise() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let scripts = [
        "touch ran-0\nexec sleep 30",
        "touch ran-1\nexec sleep 30",
        "touch ran-2\nexec sleep 30",
    ];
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
        ingress_sockets: 2,
        read: Vec::new(),
        describe: Vec::new(),
    };
    write_frame(&mut opened, &HostReply::Opened(ready)).unwrap();
    fs::write(work.join("opened"), opened).unwrap();
    let mut refusal = Vec::new();
    write_frame(
        &mut refusal,
        &HostReply::InstallRefused(InstallRefusal::Place),
    )
    .unwrap();
    fs::write(work.join("refusal"), refusal).unwrap();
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
    let stage = |image: u8| HostCommand::Stage {
        revision: vec![7],
        digest: vec![image; 32],
        target: "t".into(),
        store: (0, 0),
        activation: 0,
        predecessor: Vec::new(),
        max_pause_ms: 0,
    };
    let refused = |events: Vec<Event>| {
        events.into_iter().find_map(|e| match e {
            Event::Placed(c, HostReply::Refused(why)) if c == packed => Some(why),
            _ => None,
        })
    };
    let refusal = |events: &[Event]| refused(events.to_vec()).is_some();
    rig.ask(Request::Command(packed.clone(), stage(0)));
    let end = Instant::now() + Duration::from_secs(10);
    while !work.join("relayed").exists() {
        assert!(
            Instant::now() < end,
            "the staged command never reached the head"
        );
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    let mut relayed = Vec::new();
    write_frame(&mut relayed, &stage(0)).unwrap();
    assert_eq!(fs::read(work.join("relayed")).unwrap(), relayed);
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::InstallRefused(_)) if c == &packed))
    });
    rig.ask(Request::Command(packed.clone(), HostCommand::Published));
    assert_eq!(
        refused(rig.until(refusal)).as_deref(),
        Some("no replacement is staged")
    );
    let mut events = rig.ask(Request::Command(packed.clone(), stage(1)));
    events.extend(rig.until(|seen| refusal(&events) || refusal(seen)));
    assert_eq!(
        refused(events).as_deref(),
        Some("the staged release serves in a dedicated process")
    );
    let reopened = |events: &[Event]| {
        let end = events
            .iter()
            .position(|e| ended(std::slice::from_ref(e), &packed));
        end.is_some_and(|end| {
            events[end..]
                .iter()
                .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &packed))
        })
    };
    let mut events = rig.ask(Request::Command(packed.clone(), stage(2)));
    let seen = events.clone();
    events.extend(rig.until(|more| reopened(&[seen.as_slice(), more].concat())));
    assert_eq!(
        refused(events).as_deref(),
        Some("the replacement names other grants than its head; the Place is replaced cold")
    );
    assert!(
        !work.join("ran-2").exists(),
        "the cold replacement ran as a process"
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
