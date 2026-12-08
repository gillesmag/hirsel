use super::super::control;
use hirsel_cli_launcher::{
    dev_telemetry::{Reader, Session},
    launcher::spawn::layout::Dev,
};
use hirsel_rt_kernel::telemetry::{self, Mapping};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead},
    os::fd::AsFd,
    path::Path,
    process::{Command, Stdio},
};

fn mark(span: u64, value: u64) -> [u8; 64] {
    let mut body = [0; 64];
    body[..3].copy_from_slice(&[4, 1, 0]);
    body[18] = 5;
    body[19..27].copy_from_slice(&span.to_be_bytes());
    body[27] = 1;
    body[28] = 2;
    body[29..37].copy_from_slice(&value.to_le_bytes());
    body
}

#[test]
fn dev_telemetry_cli_reads_retained_records_after_source_closes() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::launcher::private_dir(dir.path().join(".hirsel-dev")).unwrap();
    let session =
        Session::start(&state, "test-session".into(), "test-place".into(), false).unwrap();
    let mut command = Command::new("unused");
    let (mut reader, writer) =
        Reader::attach(session, &mut command, Dev::Telemetry as i32).unwrap();
    let writer = Mapping::open(writer.as_fd(), None).unwrap();
    let region = writer.region();
    let head = region.sink(0).unwrap();
    let worker = region.sink(1).unwrap();
    head.open(19, 10);
    head.emit(6, &mark(19, 0), 11);
    head.emit(6, &mark(19, 1), 20);
    head.emit(6, &mark(19, 2), 50);
    head.close(19, 6, &[0, 0, 1], 60);
    head.open(20, 100);
    head.emit(0, &mark(20, 0), 101);
    worker.open(21, 110);
    worker.emit(1, &mark(21, 20), 111);
    let mut attempt = [0; 16];
    attempt[8] = 1;
    worker.close(21, 1, &attempt, 140);
    let mut call = [0; 40];
    call[28] = 4;
    call[32] = 1;
    head.close(20, telemetry::FAILED, &call, 150);
    reader.drain(true).unwrap();
    drop(reader);
    let driver = std::fs::canonicalize(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap()),
    )
    .unwrap();
    let query = |args: &[&str]| {
        Command::new(&driver)
            .args(["dev", "trace"])
            .args(args)
            .arg(dir.path())
            .output()
            .unwrap()
    };
    let text = query(&[]);
    assert!(
        text.status.success(),
        "{}",
        String::from_utf8_lossy(&text.stderr)
    );
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("place.wake Serving"), "{text}");
    assert!(text.contains("wire.call Raised entry=#4"), "{text}");
    assert!(text.contains("\n  store.txn Committed"), "{text}");
    let output = query(&["--json"]);
    assert!(output.status.success());
    let rows: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for record in &rows {
        hirsel_envelope::schema::validate_stream_record(record).unwrap();
    }
    assert_eq!(rows.last().unwrap()["kind"], "end");
    let span = |name| {
        rows.iter()
            .filter(|row| row["kind"] == "event")
            .map(|row| &row["payload"])
            .find(|row| row["kind"] == "span" && row["name"] == name)
            .unwrap()
    };
    let wake = span("place.wake");
    assert_eq!(
        wake["fields"]["phases_ns"],
        json!({"open":10,"register":30,"serve":10})
    );
    let call = span("wire.call");
    let attempt = span("store.txn");
    assert_eq!(call["failed"], true);
    assert_eq!(call["duration_ns"], "50");
    assert_eq!(attempt["parent"], call["span"]);
    assert_eq!(attempt["trace"], call["trace"]);

    let live = control::State::new(None, json!({}));
    let snapshot = Session::start(&state, live.session(), "test-place".into(), true).unwrap();
    let server = control::Server::start(dir.path(), live).unwrap();
    let mut follow = Command::new(driver)
        .args(["dev", "trace", "--follow", "--json"])
        .arg(dir.path())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = io::BufReader::new(follow.stdout.take().unwrap()).lines();
    let (mut live_reader, writer) =
        Reader::attach(snapshot, &mut command, Dev::Telemetry as i32).unwrap();
    let live_writer = Mapping::open(writer.as_fd(), None).unwrap();
    let live_region = live_writer.region();
    let sink = live_region.sink(0).unwrap();
    sink.emit(7, &300u64.to_le_bytes(), 200);
    live_reader.drain(false).unwrap();
    let first: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    hirsel_envelope::schema::validate_stream_record(&first).unwrap();
    assert_eq!(first["payload"]["name"], "place.idle_stop");
    assert_eq!(first["payload"]["fields"]["idle_ms"], "300");
    sink.emit(8, &[0, 0], 300);
    live_reader.drain(true).unwrap();
    drop(server);
    let last: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    hirsel_envelope::schema::validate_stream_record(&last).unwrap();
    assert_eq!(last["payload"]["name"], "place.end");
    let end: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    hirsel_envelope::schema::validate_stream_record(&end).unwrap();
    assert_eq!(end["kind"], "end");
    assert_eq!(end["payload"]["contract"], "wait");
    assert!(lines.next().is_none());
    assert!(follow.wait().unwrap().success());
}
