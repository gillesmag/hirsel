use super::*;
use hirsel_core_driver::prelude::*;

#[test]
fn compute_packet_grants_are_owned_open_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(
        app.join("main.hirsel"),
        r#"
pub type Session { send: Option[packet.Sealer], receive: Option[packet.Opener] }
pub fn plain() -> Session { Session(send: None, receive: None) }
pub fn open(take tx: Secret, take rx: Secret, plan: u64) -> Session {
    let mut send = match schedule.import_traffic(Tls13(Aes128GcmSha256), take tx) {
        Ok(take schedule) => take schedule,
        Error(_) => fail("send import"),
    }
    let receive = match schedule.import_traffic(Tls13(Aes128GcmSha256), take rx) {
        Ok(take schedule) => take schedule,
        Error(_) => fail("receive import"),
    }
    let sealer = result.unwrap(schedule.sealer(mut send, Application, 0, plan))
    let opener = result.unwrap(schedule.opener(receive, Application))
    Session(send: Some(take sealer), receive: Some(take opener))
}
pub fn misplaced(label: u64, take tx: Secret, take rx: Secret) -> Session {
    open(take tx, take rx, label)
}
pub fn stateless(take tx: Secret, take rx: Secret) -> u64 {
    let _ = open(take tx, take rx, 0)
    0
}
"#,
    )
    .unwrap();
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let mut request = CheckRequest::program(&app, &libraries, &dir.path().join("store")).unwrap();
    request.entry = None;
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut meter = Meter::new(false);
    let package = package("local/app");
    let path = |name: &str| DefPath::from_full(&format!("local/app@1/main/{name}")).unwrap();
    let mut check = |names: &[&str]| {
        driver.check_compute(
            request.clone(),
            &package,
            &names.iter().copied().map(path).collect::<Vec<_>>(),
            Some(&path("Session")),
            &[],
            None,
            &mut meter,
        )
    };
    let descriptor = check(&["plain", "open"]).unwrap();
    assert!(descriptor.packet_grants());
    let packet = descriptor
        .exports
        .iter()
        .find(|e| e.definition == path("open"))
        .unwrap();
    assert_eq!(packet.role, Role::Open);
    assert!(packet.packet_grants);
    assert_eq!(packet.parameter_names, ["plan"]);
    assert!(
        !descriptor
            .exports
            .iter()
            .find(|e| e.definition == path("plain"))
            .unwrap()
            .packet_grants
    );
    for name in ["misplaced", "stateless"] {
        let error = check(&["plain", name]).unwrap_err().to_string();
        assert_eq!(
            error,
            format!("local/app@1/main/{name}: boundary carries a capability in core@1/core/Secret")
        );
    }
}
