use super::laws::{Rig, group};
use super::session::tests::serve_fixture;
use super::session::{Event, Launch, Mode, Recording, Request, Status, Wire};
use super::stores::Stores;
use super::{Launcher, Lifecycle, private_dir};
use crate::operator::{Answer, Ask, Resolved};
use crate::owner_publications::OwnerPublications;
use hirsel_core_driver::code_admission::AdmissionError;
use hirsel_core_driver::code_admission::limits::control_limits as limits;
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::test_fixtures::{native_options, source_request};
use hirsel_core_driver::{AssemblyRecord, Driver, Meter, native::Backend};
use hirsel_core_ids::DefPath;
use std::fs;
use std::io::Read;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

#[test]
fn incident_retain_refuses_wrong_build_and_defers_admission() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().canonicalize().unwrap();
    let tool = work.join("unused-store-tool");
    let sender = work.join("sender");
    fs::create_dir(&sender).unwrap();
    let source = work.join("source");
    fs::create_dir(&source).unwrap();
    let state = private_dir(source.join("state")).unwrap();
    let stores = Stores::open(
        hirsel_compiler_id::IDENTITY,
        &state,
        std::time::Duration::from_secs(86400),
    )
    .unwrap();
    let mut options = native_options(hirsel_compiler_id::IDENTITY, Backend::Cranelift, &source);
    options.recording = true;
    options.runtime = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(PathBuf::from(
            std::env::var_os("HIRSEL_CORE_RT_RECORD_ARCHIVE").unwrap(),
        ));

    let build = |exit| {
        let app = format!("pub fn main() -> Result[(), Exit] {{ Error(Exit(status: {exit}u8)) }}");
        let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
        let checked = driver
            .check(
                source_request(
                    hirsel_driver_fixtures::native_source_inputs(&app, &source),
                    &source,
                ),
                &mut Meter::new(false),
            )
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
            .put_assembly(
                &record,
                super::objects::AssembledArtifact::Executable(
                    &fs::read(&build.executable).unwrap(),
                ),
            )
            .unwrap();
        record
    };
    let actual = build(17);
    let other = build(23);

    let mut launcher = Launcher::new(&state, Lifecycle::Leader, || Ok(stores)).unwrap();
    let stderr = work.join("serving.stderr");
    launcher.supervisor.stderr = Some(fs::File::create(&stderr).unwrap());
    let mut rig = Rig { dir, launcher };
    rig.bind();
    let id = [12u8; 16];
    let tape = state
        .join("groups")
        .join(super::group_dir::leaf(&group().name).unwrap())
        .join("recordings")
        .join(format!("{}.tape", hirsel_core_ids::hex::encode(&id)));
    let start = Launch {
        group: group(),
        assembly: actual.identity.0.to_vec(),
        args: vec![],
        mode: Mode::Serving(1, serve_fixture(0, None)),
        recording: Some(Recording {
            id: id.to_vec(),
            capture: None,
        }),
        generation: [0; 32],
        place: None,
        seat: None,
        memory: None,
        net_allowances: None,
        core_allowances: None,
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
        "{events:?}\n{}",
        fs::read_to_string(&stderr).unwrap()
    );

    let Rig {
        dir: _work,
        launcher,
    } = rig;
    drop(launcher);
    let limits = limits();
    let sender = OwnerPublications::open_with_tool(
        hirsel_compiler_id::IDENTITY,
        &sender,
        1 << 29,
        tool.clone(),
        tool,
    )
    .unwrap();
    crate::launcher::admit::write_envelope(
        &state,
        &hirsel_core_driver::code_admission::limits::control_limits(),
        Default::default(),
    )
    .unwrap();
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
    let error = sender
        .retain_incident(&state, &tape, &limits, true)
        .unwrap_err();
    resolver.join().unwrap();
    assert!(matches!(
        error.downcast_ref::<AdmissionError>(),
        Some(AdmissionError::Unsupported("incident retention"))
    ));
    assert_eq!(fs::read_dir(work.join("sender")).unwrap().count(), 0);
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
