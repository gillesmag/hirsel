#[path = "pack_host_room_law.rs"]
mod pack_host_room_law;
#[path = "pack_host_workspace_law.rs"]
mod pack_host_workspace_law;
#[path = "packed_prepare_law.rs"]
mod packed_prepare_law;

const PACK_HOST: &str = r#"#!/usr/bin/env python3
import os, socket, struct
orders = socket.socket(fileno=3)
child = open("child", "rb").read()
def order():
    head, fds, _, _ = socket.recv_fds(orders, 4, 8)
    size = struct.unpack("<I", head)[0]
    body = b""
    while len(body) < size:
        body += orders.recv(size - len(body))
    return struct.unpack("<I", body[:4])[0], body, fds
def tell(body):
    orders.sendall(struct.pack("<I", len(body)) + body)
def quiet():
    life.setblocking(False)
    try:
        return not life.recv(1)
    except BlockingIOError:
        return True
    finally:
        life.setblocking(True)
# An empty Room can release its process between these Starts.
while True:
    tag, body, fds = order()
    assert tag == 1 and child[:-12] in body
    if os.path.exists("replacement-stopped"):
        assert len(fds) == 5
        break
    cold = os.path.exists("head-stopped")
    assert len(fds) == 6
    marker = os.open("web/release", os.O_RDONLY, dir_fd=fds[4])
    assert os.read(marker, 16) == (b"new" if cold else b"old")
    os.close(marker)
    if cold:
        assert struct.pack("<I", 32) + bytes([2] * 32) in body
    tell(struct.pack("<I", 1) + child)
    life = socket.socket(fileno=fds[0])
    life.sendall(open("opened", "rb").read())
    if not cold:
        for refusal in ("refusal", "busy"):
            tag, body, _ = order()
            assert tag == 4 and body[4:4 + len(child)] == child and quiet()
            tell(struct.pack("<I", 4) + child)
            head = life.recv(4, socket.MSG_WAITALL)
            frame = head + life.recv(struct.unpack("<I", head)[0], socket.MSG_WAITALL)
            open("relayed.part", "wb").write(frame)
            os.rename("relayed.part", "relayed")
            life.sendall(open(refusal, "rb").read())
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
    open("replacement-stopped" if cold else "head-stopped", "xb").close()
    tell(struct.pack("<I", 3) + child + struct.pack("<Ii", 0, 0))
"#;

struct Modules(Scripts);

impl Images for Modules {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        let mut image = self.0.resolve(assembly)?;
        let super::Artifact::Executable { path, .. } = &mut image.artifact else {
            unreachable!("a script is a linked image")
        };
        let release = super::PackedRelease {
            code: PathBuf::new(),
            root: hirsel_core_ir::release_recipe::ObjectRef {
                hash: hirsel_core_ids::ContentHash(assembly),
                len: 0,
            },
            decoded_bytes: hirsel_core_driver::code_admission::limits::control_limits()
                .decoded_bytes as u64,
            module: path.clone(),
        };
        if matches!(assembly[0], 0 | 2) {
            image.artifact = super::Artifact::Packed(release);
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
        checkpoint: &mut dyn FnMut(),
    ) -> std::io::Result<u64> {
        self.0.collect(keep, reserved, checkpoint)
    }
}

#[test]
fn first_packed_describe_runs_in_scratch_and_creates_no_group_directory() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let helper = dir.path().join("pack-host");
    fs::write(
        &helper,
        "#!/bin/sh\n[ \"$1\" = --describe ] && printf '%s' \"$PWD\"\n",
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    let launcher =
        Launcher::new(&state, Leader, || Ok(Modules(images(dir.path(), &[""])))).unwrap();
    let mut rig = Rig { dir, launcher };
    rig.bind();
    rig.launcher.supervise_pack_host(
        helper,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        1,
        rig.dir.path().to_owned(),
    );

    let group_dir = rig.group_dir();
    let workdir = rig.launcher.scratch_of(&group());
    assert!(!group_dir.exists());
    let child = role(Role::Describe(attempt(1)));
    let mut events = rig.ask(launch(0, Mode::Describe(attempt(1))));
    let complete = |events: &[Event]| {
        ended(events, &child)
            || events
                .iter()
                .any(|e| matches!(e, Event::Refused(c, _) if *c == child))
    };
    if !complete(&events) {
        events.extend(rig.until(complete));
    }
    let cwd = workdir
        .canonicalize()
        .map(|dir| dir.into_os_string().into_encoded_bytes());
    assert!(
        cwd.is_ok_and(|cwd| events.contains(&Event::Answered(child.clone(), cwd)))
            && events.iter().any(|e| matches!(e, Event::Ended(c, end) if *c == child && end.status == Status::Code(0))),
        "{events:?}"
    );
    assert!(
        !group_dir.exists(),
        "a describe created the group directory"
    );
}

#[test]
fn packed_preview_passes_input_and_returns_the_helpers_answer() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let helper = dir.path().join("pack-host");
    fs::write(
        &helper,
        "#!/bin/sh\n[ \"$1\" = --preview ] && exec /bin/cat\n",
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
    let launcher =
        Launcher::new(&state, Leader, || Ok(Modules(images(dir.path(), &[""])))).unwrap();
    let mut rig = Rig { dir, launcher };
    rig.bind();
    let workdir = rig.work();
    rig.launcher.supervise_pack_host(
        helper,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        1,
        workdir.clone(),
    );
    let a = attempt(1);
    let child = role(Role::Preview(a));
    let input = vec![3, 0, 0, 5];
    let mut events = rig.ask(launch(0, Mode::Preview(a, input.clone())));
    let complete = |events: &[Event]| {
        ended(events, &child)
            || events
                .iter()
                .any(|e| matches!(e, Event::Refused(c, _) if *c == child))
    };
    if !complete(&events) {
        events.extend(rig.until(complete));
    }
    assert!(
        events.contains(&Event::Answered(child, input)),
        "{events:?}"
    );
}

#[test]
fn assembly_with_a_place_module_is_served_by_the_pack_host() {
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
    let mut busy = Vec::new();
    write_frame(&mut busy, &HostReply::Refused("StageBusy".into())).unwrap();
    fs::write(work.join("busy"), busy).unwrap();
    let packed = serving(3);
    fs::write(work.join("child"), packed.encode()).unwrap();
    let host = work.join("pack-host");
    fs::write(&host, PACK_HOST).unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervise_pack_host(
        host,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        1,
        work.clone(),
    );

    let old = stage_assets(&mut rig, 11, &[("web/release", b"old")]);
    let new = stage_assets(&mut rig, 12, &[("web/release", b"new")]);
    let old = old.try_into().unwrap();
    let new = new.try_into().unwrap();
    let Request::Start(mut head) = launch(0, Mode::Serving(3, serve(0, None))) else {
        unreachable!()
    };
    head.generation = old;
    rig.ask(Request::Start(head));
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &packed))
    });
    assert!(
        !work.join("ran-0").exists(),
        "a packed Place ran as a process"
    );
    let stage = |image: u8, generation| HostCommand::Stage {
        generation,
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
    let missing = stage(2, [0x99; 32]);
    let answer = rig.ask(Request::Command(packed.clone(), missing));
    let missing_name = hex::encode(&[0x99; 32]);
    assert!(
        matches!(answer.as_slice(), [Event::Placed(c, HostReply::Refused(why))]
        if c == &packed && why.contains(&missing_name) && why.contains("not staged"))
    );
    assert!(!work.join("relayed").exists());
    rig.ask(Request::Command(packed.clone(), stage(0, old)));
    let end = Instant::now() + Duration::from_secs(10);
    while !work.join("relayed").exists() {
        assert!(
            Instant::now() < end,
            "the staged command never reached the head"
        );
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    let mut relayed = Vec::new();
    write_frame(&mut relayed, &stage(0, old)).unwrap();
    assert_eq!(fs::read(work.join("relayed")).unwrap(), relayed);
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Placed(c, HostReply::InstallRefused(_)) if c == &packed))
    });
    let mut events = rig.ask(Request::Command(packed.clone(), stage(0, old)));
    if !refusal(&events) {
        events.extend(rig.until(refusal));
    }
    assert_eq!(refused(events).as_deref(), Some("StageBusy"));
    rig.ask(Request::Command(packed.clone(), HostCommand::Published));
    assert_eq!(
        refused(rig.until(refusal)).as_deref(),
        Some("no replacement is staged")
    );
    let mut events = rig.ask(Request::Command(packed.clone(), stage(1, old)));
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
    let mut events = rig.ask(Request::Command(packed.clone(), stage(2, new)));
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

    rig.ask(launch(1, Mode::Serving(4, serve(0, None))));
    let end = Instant::now() + Duration::from_secs(10);
    while !work.join("ran-1").exists() {
        assert!(Instant::now() < end, "the process image never ran");
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    rig.ask(Request::Kill(serving(4)));
    rig.until(|e| ended(e, &serving(4)));

    let lost = serving(5);
    rig.ask(launch(0, Mode::Serving(5, serve(0, None))));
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
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    assert!(matches!(
        rig.ask(Request::Collect(Vec::new())).as_slice(),
        [Event::Collected(_)]
    ));
}

const SEED_PACK_HOST: &str = r#"#!/usr/bin/env python3
import os, socket, struct
orders = socket.socket(fileno=3)
child1 = open("child1", "rb").read()
child2 = open("child2", "rb").read()
group = os.stat(open("group", "r").read())
def is_group(fd):
    st = os.fstat(fd)
    return (st.st_dev, st.st_ino) == (group.st_dev, group.st_ino)
def order():
    head, fds, _, _ = socket.recv_fds(orders, 4, 8)
    size = struct.unpack("<I", head)[0]
    body = b""
    while len(body) < size:
        body += orders.recv(size - len(body))
    return struct.unpack("<I", body[:4])[0], body, fds
def tell(body):
    orders.sendall(struct.pack("<I", len(body)) + body)
def seed_exchange(places):
    places.sendall(struct.pack("<Q", 1) + b"\x04")
    head = places.recv(8, socket.MSG_WAITALL)
    size = struct.unpack("<Q", head)[0]
    return places.recv(size, socket.MSG_WAITALL)

# 1. The group's directory as a right + places.Seed before Started, then a post-Started request.
tag, body, fds = order()
assert tag == 1 and len(fds) == 6, (tag, len(fds))
assert is_group(fds[2]) and is_group(fds[5])
# Empty Rooms exit. The next Room gets a fresh host for the refused start.
if os.path.exists("refuse-start"):
    places2 = socket.socket(fileno=fds[4])
    places2.sendall(struct.pack("<Q", 1) + b"\x04")
    why = b"seed start refused"
    tell(struct.pack("<I", 2) + child2 + struct.pack("<I", len(why)) + why)
    places2.close()
    raise SystemExit(0)
os.close(fds[2])
os.close(fds[3])
os.close(fds[5])
life = socket.socket(fileno=fds[0])
front = socket.socket(fileno=fds[1])
places = socket.socket(fileno=fds[4])
reply0 = seed_exchange(places)
assert reply0 == b"\x00seed-before-started", reply0
tell(struct.pack("<I", 1) + child1)
life.sendall(open("opened", "rb").read())
reply1 = seed_exchange(places)
assert reply1 == b"\x00seed-after-started", reply1
tag, body, _ = order()
assert tag == 2 and body[4:] == child1
tell(struct.pack("<I", 3) + child1 + struct.pack("<Ii", 0, 0))
life.close()
front.close()
places.close()


"#;

struct SeedModules(Scripts);

impl Images for SeedModules {
    fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
        let mut image = self.0.resolve(assembly)?;
        if assembly[0] == 0 {
            let super::Artifact::Executable { path, .. } = &image.artifact else {
                unreachable!("a script is a linked image")
            };
            image.artifact = super::Artifact::Packed(super::PackedRelease {
                code: PathBuf::new(),
                root: hirsel_core_ir::release_recipe::ObjectRef {
                    hash: hirsel_core_ids::ContentHash(assembly),
                    len: 0,
                },
                decoded_bytes: hirsel_core_driver::code_admission::limits::control_limits()
                    .decoded_bytes as u64,
                module: path.clone(),
            });
            image.services.places = Some(hirsel_launch::PlacesService {
                called: Vec::new(),
                params: Vec::new(),
                seed: true,
            });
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
        checkpoint: &mut dyn FnMut(),
    ) -> std::io::Result<u64> {
        self.0.collect(keep, reserved, checkpoint)
    }
}

#[test]
fn packed_child_gets_its_group_directory_and_serves_seed_before_started() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let scripts = [
        "touch ran-packed-as-process\nexec sleep 30",
        "pwd > ran-in-workdir.tmp && mv ran-in-workdir.tmp ran-in-workdir\nexec sleep 30",
    ];
    let launcher = Launcher::new(&state, Leader, || {
        Ok(SeedModules(images(dir.path(), &scripts)))
    })
    .unwrap();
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

    let child1 = serving(10);
    let child2 = serving(11);
    let group = rig.group_dir();

    fs::write(work.join("child1"), child1.encode()).unwrap();
    fs::write(work.join("child2"), child2.encode()).unwrap();
    fs::write(work.join("group"), group.to_str().unwrap()).unwrap();

    let host = work.join("seed-pack-host");
    hirsel_core_driver::executable::write(&host, SEED_PACK_HOST.as_bytes(), 0o755).unwrap();
    rig.launcher.supervise_pack_host(
        host,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        1,
        work.clone(),
    );

    rig.launcher
        .handle(launch(0, Mode::Serving(10, serve(0, None))));
    assert!(
        group.is_dir(),
        "Order::Start must create the group directory"
    );
    let asked0 = rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::PlacesAsked(c, 0, p, b) if c == &child1 && p.is_empty() && b == &[4]))
    });
    assert!(
        !asked0
            .iter()
            .any(|e| matches!(e, Event::Launched(c, _) if c == &child1)),
        "SEED exchange must be serviced before Launched/Started"
    );
    rig.launcher.handle(Request::PlacesAnswered(
        child1.clone(),
        0,
        b"\x00seed-before-started".to_vec(),
    ));
    let mut after_seed0 = rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::PlacesAsked(c, 1, p, b) if c == &child1 && p.is_empty() && b == &[4]))
    });
    assert!(
        after_seed0
            .iter()
            .any(|e| matches!(e, Event::Launched(c, Phase::Started) if c == &child1)),
        "packed child must reach Started after SEED reply: {after_seed0:?}"
    );
    if !after_seed0
        .iter()
        .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &child1))
    {
        after_seed0.extend(rig.until(|events| {
            events
                .iter()
                .any(|e| matches!(e, Event::Placed(c, HostReply::Opened(_)) if c == &child1))
        }));
    }
    rig.launcher.handle(Request::PlacesAnswered(
        child1.clone(),
        1,
        b"\x00seed-after-started".to_vec(),
    ));
    rig.ask(Request::Stop(child1.clone()));
    rig.until(|e| ended(e, &child1));
    assert!(!group.join("ran-packed-as-process").exists());

    fs::write(work.join("refuse-start"), []).unwrap();
    rig.launcher
        .handle(launch(0, Mode::Serving(11, serve(0, None))));
    let refused = rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Refused(c, _) if c == &child2))
    });
    assert!(
        refused.iter().any(
            |e| matches!(e, Event::Refused(c, Refusal::Spawn(why)) if c == &child2 && why == "seed start refused")
        ),
        "expected Refused(Spawn(\"seed start refused\")), got {refused:?}"
    );
    rig.launcher
        .handle(Request::PlacesAnswered(child2, 0, b"\x00stale".to_vec()));

    let dedicated = serving(12);
    let dedicated_workdir = group.clone();
    rig.ask(launch(1, Mode::Serving(12, serve(0, None))));
    let marker = dedicated_workdir.join("ran-in-workdir");
    let end = Instant::now() + Duration::from_secs(10);
    while !marker.exists() {
        assert!(
            Instant::now() < end,
            "dedicated child never ran in created workdir"
        );
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    assert_eq!(
        fs::read_to_string(&marker).unwrap().trim(),
        dedicated_workdir.canonicalize().unwrap().to_str().unwrap()
    );
    rig.ask(Request::Kill(dedicated.clone()));
    rig.until(|e| ended(e, &dedicated));
}

const TREE_PACK_HOST: &str = r#"#!/usr/bin/env python3
import os, socket, struct, time
orders = socket.socket(fileno=3)
child = open("child", "rb").read()
def order():
    head, fds, _, _ = socket.recv_fds(orders, 4, 8)
    size = struct.unpack("<I", head)[0]
    body = b""
    while len(body) < size:
        body += orders.recv(size - len(body))
    return struct.unpack("<I", body[:4])[0], body, fds
def tell(body):
    orders.sendall(struct.pack("<I", len(body)) + body)
tag, body, fds = order()
assert tag == 1 and len(fds) == 6 and child[:-12] in body, (tag, len(fds))
assert open(os.path.join("/dev/fd", str(fds[4]), "web/index.html"), "rb").read() == b"<h1>held</h1>"
open("ordered", "wb").close()
while not os.path.exists("go"):
    time.sleep(0.01)
tell(struct.pack("<I", 1) + child)
tag, body, _ = order()
assert tag == 2 and body[4:] == child
tell(struct.pack("<I", 3) + child + struct.pack("<Ii", 0, 0))
order()
"#;

#[test]
fn a_packed_place_keeps_its_asset_generation_while_held() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let scripts = ["touch ran-0\nexec sleep 30"];
    let launcher =
        Launcher::new(&state, Leader, || Ok(Modules(images(dir.path(), &scripts)))).unwrap();
    let mut rig = Rig { dir, launcher };
    let work = rig.work();
    rig.bind();

    let generation = stage_assets(&mut rig, 1, &[("web/index.html", b"<h1>held</h1>")]);
    let held = super::assets::generations_dir(&state).join(hex::encode(&generation));
    assert!(held.is_dir());

    let packed = serving(3);
    fs::write(work.join("child"), packed.encode()).unwrap();
    let host = work.join("tree-pack-host");
    fs::write(&host, TREE_PACK_HOST).unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervise_pack_host(
        host,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        1,
        work.clone(),
    );
    let Request::Start(mut start) = launch(0, Mode::Serving(3, serve(0, None))) else {
        unreachable!("launch builds a Start")
    };
    start.generation = generation.try_into().unwrap();
    rig.ask(Request::Start(start));
    let end = Instant::now() + Duration::from_secs(10);
    while !work.join("ordered").exists() {
        assert!(
            Instant::now() < end,
            "the pack host never read its start order"
        );
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }

    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    rig.ask(Request::Collect(vec![]));
    assert!(
        held.is_dir(),
        "a collection removed the generation of a Place the pack host is starting"
    );
    fs::write(work.join("go"), b"").unwrap();
    rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Launched(c, Phase::Started) if c == &packed))
    });
    assert!(
        !work.join("ran-0").exists(),
        "a packed Place ran as a process"
    );

    rig.ask(Request::Stop(packed.clone()));
    rig.until(|e| ended(e, &packed));
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    let collected = rig.ask(Request::Collect(vec![]));
    assert!(
        !held.exists(),
        "a collection kept the generation of a Place that ended: {collected:?}, linked {:?}",
        rig.launcher.supervisor.linked_generations()
    );
}

#[test]
fn runtime_stamp_fences_live_owner_and_replaces_dead_stamp() {
    use super::runtime_stamp::{RuntimeStamp, STAMP_FILE, live_owner};
    use crate::host::{current_boot_id, process_start_ticks};

    let Some(boot_id) = current_boot_id().unwrap() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let canonical = state.canonicalize().unwrap();
    let stamp_path = canonical.join(STAMP_FILE);
    let endpoint = canonical.join(hirsel_bundled::OPERATOR_SOCKET);

    let mut sleeper = crate::child_env::command("/bin/sleep", crate::child_env::Kind::Helper)
        .arg("30")
        .spawn()
        .unwrap();
    let sleeper_pid = sleeper.id();
    let sleeper_ticks = process_start_ticks(sleeper_pid)
        .unwrap()
        .expect("live sleeper must have start ticks");
    let write_stamp = |stamp: &RuntimeStamp| {
        fs::write(&stamp_path, serde_json::to_vec(stamp).unwrap()).unwrap();
    };
    let live_stamp = RuntimeStamp {
        pid: sleeper_pid,
        boot_id: boot_id.clone(),
        start_time_ticks: sleeper_ticks,
        endpoint: endpoint.display().to_string(),
        canonical_root: canonical.display().to_string(),
    };

    write_stamp(&live_stamp);
    assert_eq!(live_owner(&state).unwrap(), Some(live_stamp.clone()));
    let err = Launcher::new(&state, Leader, || Ok(images(dir.path(), &[SLEEP])))
        .err()
        .expect("live runtime.json owner must refuse startup");
    let expected_msg = format!("{} is owned by pid {sleeper_pid}", canonical.display());
    assert!(
        err.to_string().contains(&expected_msg),
        "expected {expected_msg:?} in {err}"
    );
    assert_eq!(
        serde_json::from_slice::<RuntimeStamp>(&fs::read(&stamp_path).unwrap()).unwrap(),
        live_stamp,
        "refused startup must leave the live owner's stamp intact"
    );

    fs::write(
        &stamp_path,
        serde_json::json!({
            "pid": sleeper_pid,
            "boot_id": boot_id,
            "start_time_ticks": sleeper_ticks,
            "endpoint": endpoint.display().to_string(),
            "canonical_root": canonical.display().to_string(),
            "legacy_field": 1
        })
        .to_string(),
    )
    .unwrap();
    assert!(
        Launcher::new(&state, Leader, || Ok(images(dir.path(), &[SLEEP]))).is_err(),
        "unknown-field runtime.json must be refused"
    );
    assert!(live_owner(&state).is_err());

    let self_pid = std::process::id();
    let self_ticks = process_start_ticks(self_pid).unwrap().unwrap();
    let expected_self = RuntimeStamp {
        pid: self_pid,
        boot_id: boot_id.clone(),
        start_time_ticks: self_ticks,
        endpoint: endpoint.display().to_string(),
        canonical_root: canonical.display().to_string(),
    };

    write_stamp(&RuntimeStamp {
        start_time_ticks: sleeper_ticks.wrapping_add(1).max(1),
        ..live_stamp.clone()
    });
    assert_eq!(live_owner(&state).unwrap(), None);
    {
        let _launcher = Launcher::new(&state, Leader, || Ok(images(dir.path(), &[SLEEP]))).unwrap();
        assert_eq!(live_owner(&state).unwrap(), Some(expected_self.clone()));
    }

    write_stamp(&RuntimeStamp {
        boot_id: "00000000-0000-0000-0000-000000000000".into(),
        ..live_stamp.clone()
    });
    assert_eq!(live_owner(&state).unwrap(), None);
    {
        let _launcher = Launcher::new(&state, Leader, || Ok(images(dir.path(), &[SLEEP]))).unwrap();
        assert_eq!(live_owner(&state).unwrap(), Some(expected_self.clone()));
    }

    let _ = sleeper.kill();
    let _ = sleeper.wait();
    write_stamp(&live_stamp);
    assert_eq!(live_owner(&state).unwrap(), None);
    {
        let _launcher = Launcher::new(&state, Leader, || Ok(images(dir.path(), &[SLEEP]))).unwrap();
        assert_eq!(live_owner(&state).unwrap(), Some(expected_self));
    }
}

const STDERR_PACK_HOST: &str = include_str!("../testdata/stderr_pack_host.py");

#[test]
fn packed_child_stderr_reaches_the_launcher_log_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let launcher =
        Launcher::new(&state, Leader, || Ok(Modules(images(dir.path(), &[SLEEP])))).unwrap();
    let mut rig = Rig { dir, launcher };
    let work = rig.work();
    rig.bind();
    for (name, generation) in [("c1", 1), ("c2", 2), ("c3", 3), ("c4", 4)] {
        fs::write(work.join(name), serving(generation).encode()).unwrap();
    }
    let host = work.join("stderr-pack-host");
    hirsel_core_driver::executable::write(&host, STDERR_PACK_HOST.as_bytes(), 0o755).unwrap();
    rig.launcher.supervise_pack_host(
        host,
        crate::launcher::pack_host::WorkspaceSettings::DEFAULT,
        1,
        work,
    );

    rig.launcher
        .handle(launch(0, Mode::Serving(1, serve(0, None))));
    rig.until(|e| ended(e, &serving(1)));
    assert_eq!(rig.launcher.supervisor.logged_stderr.len(), 1);
    assert!(
        rig.launcher.supervisor.logged_stderr[0]
            .contains("ended (Code(1)): place: missing: streamed object link"),
        "{:?}",
        rig.launcher.supervisor.logged_stderr
    );

    rig.launcher
        .handle(launch(0, Mode::Serving(2, serve(0, None))));
    rig.until(|e| ended(e, &serving(2)));
    assert_eq!(rig.launcher.supervisor.logged_stderr.len(), 2);
    let tail = &rig.launcher.supervisor.logged_stderr[1];
    assert!(
        tail.contains("TAIL_MARKER") && !tail.contains("DROPPED_PREFIX"),
        "{tail}"
    );

    rig.launcher
        .handle(launch(0, Mode::Serving(3, serve(0, None))));
    rig.until(|e| {
        e.iter()
            .any(|ev| matches!(ev, Event::Refused(c, _) if *c == serving(3)))
    });
    assert_eq!(rig.launcher.supervisor.logged_stderr.len(), 3);
    assert!(
        rig.launcher.supervisor.logged_stderr[2].contains("grant open refused"),
        "{:?}",
        rig.launcher.supervisor.logged_stderr
    );

    rig.launcher
        .handle(launch(0, Mode::Serving(4, serve(0, None))));
    rig.until(|e| ended(e, &serving(4)));
    assert_eq!(
        rig.launcher.supervisor.logged_stderr.len(),
        3,
        "clean exit must not log stderr: {:?}",
        rig.launcher.supervisor.logged_stderr
    );
}

include!("packed_seat_law.rs");
