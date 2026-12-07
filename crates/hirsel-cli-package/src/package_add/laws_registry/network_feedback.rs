use super::*;

#[test]
fn package_network_feedback_at_the_cli() {
    use std::io::{ErrorKind, Read};
    use std::os::fd::AsRawFd;

    let server = Server::start();
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    config(dir, false);
    fs::write(dir.join("hirsel.hcfg"), "pkg_v1.Package(name: \"local/app\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])\n").unwrap();
    fs::write(dir.join("main.hirsel"), APP).unwrap();
    let mut catalog = Catalog {
        server: &server,
        rows: vec![],
        hints: BTreeMap::new(),
    };
    catalog.publish(NAME, "1.0.0", LIB, NOW - WAIT, BTreeMap::new());
    serve_log(&server, Log::Status, &[], true);

    let terminal = |args: &[&str], exit, expected_count| {
        let (master, slave) = hirsel_driver_fixtures::pty();
        let output = command_at(&server, dir, dir, NOW, args)
            .stderr(slave.try_clone().unwrap())
            .output()
            .unwrap();
        // Keep the slave open while reading because Darwin can discard unread
        // output when the last descriptor closes.
        // SAFETY: this test owns the live PTY master.
        assert_eq!(
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
            0
        );
        let mut stderr = String::new();
        let drained = fs::File::from(master).read_to_string(&mut stderr);
        assert_eq!(drained.unwrap_err().kind(), ErrorKind::WouldBlock);
        drop(slave);
        assert_eq!(output.status.code(), Some(exit), "{args:?}: {stderr}");
        let message = format!("hirsel {} is contacting package sources…", args[0]);
        assert_eq!(stderr.matches(&message).count(), expected_count, "{stderr}");
        let requests = server.take().0;
        if expected_count == 1 {
            assert!(requests.len() > 1, "{args:?}: {requests:?}");
        }
        (stderr, requests)
    };

    let missing = "fixture.test/missing";
    let json = terminal(&["add", missing, "--json"], 2, 0);
    assert!(json.1.iter().any(|path| path.ends_with(missing)));
    let online = invoke(&server, dir, NOW, &["add", missing], 2);
    assert!(online.contains(&format!("no version hints for {missing} at https://{HOST}")));
    assert!(!online.contains("is contacting package sources"));
    terminal(&["add", NAME], 0, 1);
    let (offline, requests) = terminal(&["add", missing, "--offline"], 2, 0);
    assert!(
        offline.contains(&format!(
            "--offline has no cached version hints for {missing} from https://{HOST}"
        )),
        "{offline}"
    );
    assert!(requests.is_empty(), "{requests:?}");
    terminal(&["update"], 0, 1);
    fs::rename(dir.join("packages"), dir.join("warm")).unwrap();
    terminal(&["fetch"], 0, 1);
    let (_, requests) = terminal(&["fetch", "--offline"], 0, 0);
    assert!(requests.is_empty(), "{requests:?}");
}
