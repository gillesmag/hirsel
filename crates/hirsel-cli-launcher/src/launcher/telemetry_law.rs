#[test]
fn telemetry_exit_64_reaches_the_operator_socket() {
    use crate::operator::{self, Answer, Ask, LauncherIncident};
    use hirsel_config_schema::host_v1::TelemetrySettings;

    let mut rig = rig(&[
        "for output do :; done\ncp ../image-1 \"$output\"",
        "touch refused\nexit 64",
    ]);
    let work = rig.dir.path().to_owned();
    let state = work.join("state");
    let settings = TelemetrySettings {
        endpoint: Some("http://127.0.0.1:4318".into()),
        header: None,
        credential: None,
        unit_sinks: None,
        tied_sinks: None,
        ring_bytes: None,
        open_spans: None,
        cells: None,
        memory_bytes: None,
        batch_bytes: None,
        interval_ms: None,
    };
    rig.launcher
        .supervise_telemetry(
            hirsel_compiler_id::IDENTITY,
            Some(&settings),
            work.join("image-0"),
            state.clone(),
        )
        .unwrap();
    rig.until(|_| state.join("refused").is_file());

    let policy = crate::launch_settings::HostPolicy::default();
    super::admit::write_envelope(&state, &super::limits(), policy).unwrap();
    fs::create_dir(state.join("catalog")).unwrap();
    rig.launcher
        .listen(super::bind_control(&state.join("launcher.sock")).unwrap())
        .unwrap();
    // Bound through the launcher's directory descriptor, which the host never holds.
    let listener = crate::host::with_socket_path(
        &fs::File::open(&state).unwrap(),
        Path::new("operator.sock"),
        |path| super::bootstrap::Operator::new(super::bind_control(path)?),
    )
    .unwrap();
    let program = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_HOST").unwrap())
        .join("platform_main")
        .canonicalize()
        .unwrap();
    let mut args = ["ctl", "launcher.sock", "16", "1000", "operator.sock"]
        .map(Into::into)
        .to_vec();
    let bounds = crate::operator_cli::bounds::to_wire(&super::limits(), policy, &state).unwrap();
    super::bootstrap::configure_host(
        &mut args,
        policy,
        hirsel_compiler_id::IDENTITY,
        bounds,
        None,
        None,
    );
    rig.launcher.bootstrap = Some(Bootstrap::new(
        program,
        args,
        state.clone(),
        Some(listener),
        policy,
        rig.launcher.sinks(),
        super::bootstrap::CatalogMode::Service,
    ));

    let answer = std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                let mut connection = operator::connect(&state).unwrap();
                connection
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                connection.send(&Ask::LauncherIncident).unwrap();
                let answer = connection.recv().unwrap();
                if answer != Some(Answer::LauncherIncident(None)) || Instant::now() >= deadline {
                    return answer;
                }
            }
        });
        rig.until(|_| client.is_finished());
        client.join().unwrap()
    });
    assert_eq!(
        answer,
        Some(Answer::LauncherIncident(Some(
            LauncherIncident::TelemetryRefusedSettings
        ))),
        "operator must report TelemetryRefusedSettings after the Unit exits 64",
    );
}
