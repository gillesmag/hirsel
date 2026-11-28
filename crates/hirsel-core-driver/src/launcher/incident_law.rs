use super::admit::limits;
use super::laws::{Rig, group};
use super::session::tests::serve_fixture;
use super::session::{Event, Launch, Mode, Recording, Request, Status, Wire};
use super::stores::Stores;
use super::{Launcher, Lifecycle, private_dir};
use crate::code_admission::{AdmissionError, OwnerPublications};
use crate::code_store::CodeStore;
use crate::native::tests::{native_options, source_request};
use crate::operator::{Answer, Ask, Resolved};
use crate::{AssemblyRecord, Backend, DefPath, Driver, Meter};
use std::fs;
use std::io::Read;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

#[test]
fn retained_incident_replays_without_launcher_and_refuses_wrong_build() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().canonicalize().unwrap();
    let (_, _, tool) = super::source_laws::store_tool(&work);
    let sender = work.join("sender");
    let receiver = work.join("receiver");
    fs::create_dir(&sender).unwrap();
    fs::create_dir(&receiver).unwrap();
    let source = work.join("source");
    fs::create_dir(&source).unwrap();
    let state = private_dir(source.join("state")).unwrap();
    let stores = Stores::open(&state).unwrap();
    let mut options = native_options(Backend::Cranelift, &source);
    options.recording = true;
    options.runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(PathBuf::from(
            std::env::var_os("HIRSEL_CORE_RT_RECORD_ARCHIVE").unwrap(),
        ));

    let build = |exit| {
        let app = format!("pub fn main() -> Result[(), Exit] {{ Error(Exit(status: {exit}u8)) }}");
        let mut driver = Driver::default();
        let checked = driver
            .check(source_request(&app, &source), &mut Meter::new(false))
            .unwrap();
        assert!(checked.accepted(), "{:?}", checked.diagnostics);
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let reached = checked.reachable_recipe(&entry, &options).unwrap();
        let code = CodeStore::new(state.join("code"));
        let publication = checked
            .publish_release(&entry, &reached, &options, &code, 1 << 16)
            .unwrap();
        let build = publication.assemble(&options, reached.counters).unwrap();
        let record = build.assembly.unwrap();
        stores
            .records()
            .put_assembly(&record, &fs::read(&build.executable).unwrap())
            .unwrap();
        record
    };
    let actual = build(17);
    let other = build(23);

    let launcher = Launcher::new(&state, Lifecycle::Leader, || Ok(stores)).unwrap();
    let mut rig = Rig { dir, launcher };
    rig.bind();
    let tape = source.join("incident.tape");
    let id = [12u8; 16];
    let start = Launch {
        group: group(),
        assembly: actual.identity.0.to_vec(),
        workdir: source.to_str().unwrap().into(),
        args: vec![],
        mode: Mode::Serving(1, serve_fixture(0, None)),
        recording: Some(Recording {
            id: id.to_vec(),
            destination: tape.to_str().unwrap().into(),
        }),
    };
    let child = start.child();
    let mut events = rig.ask(Request::Start(start));
    if !events.iter().any(|event| matches!(event, Event::Ended(..))) {
        events.extend(
            rig.until(|events| events.iter().any(|event| matches!(event, Event::Ended(..)))),
        );
    }
    assert!(
        events.iter().any(|event| matches!(
            event, Event::Ended(found, end) if *found == child && end.status == Status::Code(17)
        )),
        "{events:?}"
    );

    let Rig {
        dir: _work,
        launcher,
    } = rig;
    drop(launcher);
    let limits = limits();
    let sender = OwnerPublications::open_with_tool(&sender, 1 << 29, tool.clone()).unwrap();
    let socket = UnixListener::bind(state.join("operator.sock")).unwrap();
    let resolver = std::thread::spawn(move || {
        reply_pin(&socket, id, &other);
        reply_pin(&socket, id, &actual);
        actual
    });
    let error = sender
        .retain_incident(&state, &tape, &limits, true)
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<AdmissionError>(),
        Some(AdmissionError::Binding("recording build differs"))
    ));
    let retained = sender
        .retain_incident(&state, &tape, &limits, true)
        .unwrap();
    let actual = resolver.join().unwrap();

    // The operator pin and every original capture file can now go.
    fs::remove_dir_all(&source).unwrap();
    let bundle = sender.export_incident(&retained, &limits).unwrap();
    sender.release_incident(&retained).unwrap();
    assert_eq!(
        sender
            .export_incident(&retained, &limits)
            .unwrap_err()
            .to_string(),
        "RevisionUnknown"
    );

    let receiver = OwnerPublications::open_with_tool(&receiver, 1 << 29, tool).unwrap();
    let trusted = |assembly: &AssemblyRecord| assembly.identity == actual.identity;
    let imported = receiver
        .import_incident(retained.incident, &bundle, &limits, true, trusted)
        .unwrap();
    drop(bundle);
    let output = work.join("sealed");
    receiver
        .replay_incident(&imported, &limits, trusted, Some(&output))
        .unwrap();
    assert!(
        output.is_dir(),
        "the recording reader did not seal the replay"
    );
}

fn reply_pin(socket: &UnixListener, id: [u8; 16], record: &AssemblyRecord) {
    let (mut peer, _) = socket.accept().unwrap();
    let mut len = [0; 4];
    peer.read_exact(&mut len).unwrap();
    let mut body = vec![0; u32::from_le_bytes(len) as usize];
    peer.read_exact(&mut body).unwrap();
    assert_eq!(Ask::decode(&body).unwrap(), Ask::Resolve(id.to_vec()));
    super::session::write_frame(
        &mut peer,
        &Answer::Pin(Resolved::Found(record.identity.0.to_vec())),
    )
    .unwrap();
}
