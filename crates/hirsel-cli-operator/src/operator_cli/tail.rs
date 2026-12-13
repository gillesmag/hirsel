use super::{
    context::Target,
    finite::{ContractMode, Envelope, Failure},
    observe::selection,
    wait::Wait,
};
use crate::operator::{Answer, Ask};
use hirsel_cli_args::{ObserveOption as O, Request};
use hirsel_cli_launcher::dev_telemetry::{Row, correlate_rows, decode_records, write_tree};
use hirsel_core_ids::hex;
use hirsel_envelope::{SCHEMA_VERSION, StreamKind, StreamRecord};
use hirsel_rt_kernel::telemetry::{MAX_TAIL_BYTES, MAX_TAIL_CURSOR_BYTES};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{self, Write},
};

/// Largest single encoded ring record (header + span prefix + 240 B body = 272 B).
const MAX_SINGLE_RECORD_BYTES: usize = 272;

enum Ended {
    Done,
    PipeClosed,
}

struct StdoutWriter;

impl Write for StdoutWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        hirsel_guard::output::stdout().lock().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        hirsel_guard::output::stdout().lock().flush()
    }
}

pub fn run(req: Request<O>) -> i32 {
    run_with(req, &mut StdoutWriter)
}

fn run_with(req: Request<O>, output: &mut dyn Write) -> i32 {
    let json = req.options.contains(&O::Json);
    let follow = req.options.contains(&O::Follow);
    let mut env = Envelope::read(req.command.name);
    if follow {
        env.contract = ContractMode::Wait;
    }
    let mut subject = json!({"command": "tail"});
    let mut cursor_hex = None;
    match tail(
        req,
        follow,
        json,
        &mut env,
        &mut subject,
        &mut cursor_hex,
        output,
    ) {
        Ok(Ended::PipeClosed) => 0,
        Ok(Ended::Done) => {
            if json {
                emit_terminal(subject, cursor_hex, &mut env, output)
            } else {
                0
            }
        }
        Err(failure) => {
            env.fail(failure);
            if json {
                emit_terminal(subject, cursor_hex, &mut env, output)
            } else {
                env.render(false)
            }
        }
    }
}

fn emit_terminal(
    subject: Value,
    cursor: Option<String>,
    env: &mut Envelope,
    output: &mut dyn Write,
) -> i32 {
    let records = StreamRecord::terminal(subject, &mut env.inner);
    hirsel_cli_args::exits::admit(&env.inner.command, env.inner.exit);
    for mut record in records {
        if record.cursor.is_none() {
            record.cursor.clone_from(&cursor);
        }
        if serde_json::to_writer(&mut *output, &record)
            .map_err(io::Error::from)
            .and_then(|()| output.write_all(b"\n"))
            .and_then(|()| output.flush())
            .is_err()
        {
            break;
        }
    }
    env.inner.exit
}

fn decode_cursor(raw: &str) -> Result<Vec<u8>, Failure> {
    let bad = || {
        Failure::input(
            "after",
            format!(
                "tail cursor must be non-empty hexadecimal bytes within {MAX_TAIL_CURSOR_BYTES} bytes"
            ),
        )
    };
    if raw.is_empty() {
        return Err(bad());
    }
    let bytes = hex::decode(raw).ok_or_else(bad)?;
    if bytes.is_empty() || bytes.len() > MAX_TAIL_CURSOR_BYTES {
        return Err(bad());
    }
    Ok(bytes)
}

fn write_json_record(
    output: &mut (impl Write + ?Sized),
    kind: StreamKind,
    subject: &Value,
    cursor: Option<&str>,
    payload: Value,
) -> io::Result<()> {
    let record = StreamRecord {
        v: SCHEMA_VERSION,
        kind,
        subject: subject.clone(),
        operation: None,
        cursor: cursor.map(str::to_owned),
        observed_at: None,
        payload,
    };
    serde_json::to_writer(&mut *output, &record)?;
    output.write_all(b"\n")
}

fn answer(
    target: &Target,
    authority: u128,
    request: &Ask,
    wait: Option<&Wait>,
) -> Result<Answer, Failure> {
    match target.query(authority, request, wait)? {
        Answer::Error(class, detail) => Err(Failure::authority(class, detail)),
        reply => Ok(reply),
    }
}

fn tail(
    req: Request<O>,
    follow: bool,
    json: bool,
    env: &mut Envelope,
    subject: &mut Value,
    cursor_hex: &mut Option<String>,
    output: &mut dyn Write,
) -> Result<Ended, Failure> {
    let (mut context, mut group, mut after) = (None, None, None);
    for option in req.options {
        match option {
            O::Context(value) => context = Some(value),
            O::GroupName(value) => group = Some(value),
            O::After(value) => after = Some(value),
            O::Follow | O::Json | O::Ready => (),
        }
    }
    if context.as_deref() == Some("dev") {
        return Err(Failure::input(
            "context",
            "use `hirsel dev trace` for a local dev session",
        ));
    }
    let (name, mut pinned_incarnation) = selection(group.as_deref())?
        .ok_or_else(|| Failure::input("group", "select a group with --group NAME[@INCARNATION]"))?;
    let mut cursor = after
        .as_deref()
        .map(decode_cursor)
        .transpose()?
        .unwrap_or_default();
    let target = Target::resolve(context.as_deref())?;
    let authority = target.authority()?;
    env.set_target(serde_json::to_value(&target).unwrap());
    let wait = follow.then(|| Wait::start(None)).transpose()?;

    let mut recent: VecDeque<Row> = VecDeque::new();
    let mut last_generation: Option<u64> = None;
    let mut total_records: u64 = 0;
    let mut total_gaps: u64 = 0;

    loop {
        let ask = Ask::TelemetryTail(
            name.to_owned(),
            pinned_incarnation,
            cursor.clone(),
            MAX_TAIL_BYTES as u64,
        );
        let Answer::TelemetryTail(page) = answer(&target, authority, &ask, wait.as_ref())? else {
            return Err(Failure::damaged("expected telemetry tail page"));
        };
        if page.group.name != name
            || pinned_incarnation.is_some_and(|want| want != page.group.incarnation)
        {
            return Err(Failure::damaged(
                "telemetry tail answered for another group",
            ));
        }
        if page.cursor.len() > MAX_TAIL_CURSOR_BYTES {
            return Err(Failure::damaged(
                "telemetry tail cursor exceeds its byte limit",
            ));
        }
        if page.records.len() > MAX_TAIL_BYTES {
            return Err(Failure::damaged(
                "telemetry tail page exceeds its byte limit",
            ));
        }
        if page.generation.is_none() && !page.records.is_empty() {
            return Err(Failure::damaged(
                "parked telemetry tail page carried records",
            ));
        }

        pinned_incarnation = Some(page.group.incarnation);
        env.target_mut()["group"] = json!(page.group.name);
        env.target_mut()["incarnation"] = json!(page.group.incarnation.to_string());
        *subject = json!({
            "authority": format!("{authority:032x}"),
            "group": page.group.name,
            "incarnation": page.group.incarnation.to_string(),
        });

        if last_generation != page.generation {
            recent.clear();
            last_generation = page.generation;
        }
        let raw_len = page.records.len();
        cursor = page.cursor;
        *cursor_hex = (!cursor.is_empty()).then(|| hex::encode(&cursor));

        let source = page.generation.unwrap_or(0);
        let mut rows = decode_records(source, &page.records).map_err(Failure::damaged)?;
        correlate_rows(&mut recent, &mut rows);

        if page.gap {
            total_gaps += 1;
        }
        total_records += rows.len() as u64;

        if page.gap || !rows.is_empty() {
            let write = (|| -> io::Result<()> {
                if page.gap {
                    if json {
                        write_json_record(
                            output,
                            StreamKind::Gap,
                            subject,
                            cursor_hex.as_deref(),
                            json!({
                                "reason": "ring_overrun",
                                "generation": page.generation.map(|g| g.to_string()),
                            }),
                        )?;
                    } else {
                        writeln!(output, "tail: earlier telemetry records overwritten")?;
                    }
                }
                if !rows.is_empty() {
                    if json {
                        for row in &rows {
                            write_json_record(
                                output,
                                StreamKind::Event,
                                subject,
                                cursor_hex.as_deref(),
                                row.json(),
                            )?;
                        }
                    } else {
                        let refs: Vec<&Row> = rows.iter().collect();
                        write_tree(output, &refs)?;
                    }
                }
                output.flush()
            })();
            match write {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                    return Ok(Ended::PipeClosed);
                }
                Err(error) => return Err(Failure::io(error)),
            }
        }

        env.set_result(json!({
            "group": page.group.name,
            "incarnation": page.group.incarnation.to_string(),
            "serving": page.generation.is_some(),
            "generation": page.generation.map(|g| g.to_string()),
            "cursor": cursor_hex.as_deref(),
            "records": total_records.to_string(),
            "gaps": total_gaps.to_string(),
        }));

        let Some(wait) = &wait else {
            return Ok(Ended::Done);
        };
        if raw_len >= MAX_TAIL_BYTES.saturating_sub(MAX_SINGLE_RECORD_BYTES) {
            wait.remaining()?;
        } else {
            wait.poll()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::session::{Group, Wire};
    use crate::operator::{Class, TelemetryTail};
    use hirsel_rt_kernel::telemetry::{self, Config, Mapping};
    use std::{
        fs,
        io::Read,
        os::{
            fd::AsFd,
            unix::{
                fs::PermissionsExt,
                net::{UnixListener, UnixStream},
            },
        },
        path::Path,
    };

    const AUTHORITY: u128 = 0x123456789abcdef0123456789abcdef0;
    const OTHER_AUTHORITY: u128 = 0x123456789abcdef0123456789abcdef1;

    fn frame(socket: &mut UnixStream) -> Option<Ask> {
        let mut size = [0; 4];
        if socket.read(&mut size[..1]).unwrap() == 0 {
            return None;
        }
        socket.read_exact(&mut size[1..]).unwrap();
        let mut body = vec![0; u32::from_le_bytes(size) as usize];
        socket.read_exact(&mut body).unwrap();
        Some(Ask::decode(&body).unwrap())
    }

    fn send(socket: &mut UnixStream, reply: Answer) {
        let bytes = reply.encode();
        socket
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .unwrap();
        socket.write_all(&bytes).unwrap();
    }

    fn listen(state: &Path) -> UnixListener {
        fs::create_dir_all(state).unwrap();
        fs::set_permissions(state, fs::Permissions::from_mode(0o700)).unwrap();
        crate::launcher::admit::write_envelope(
            &state,
            &hirsel_core_driver::code_admission::limits::control_limits(),
            Default::default(),
        )
        .unwrap();
        let path = state.join("operator.sock");
        let socket = UnixListener::bind(&path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        socket
    }

    fn pin_file(path: &Path, state: &Path, authority: u128) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let document = json!({
            "active": "test",
            "entries": {
                "test": {
                    "kind": "local",
                    "state": state,
                    "authority": format!("{authority:032x}"),
                }
            }
        });
        fs::write(path, document.to_string()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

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

    fn sample_ring_records() -> Vec<u8> {
        let cfg = Config {
            units: 4,
            tied: 1,
            ring_bytes: 16_384,
            open_spans: 32,
            counters: 8,
            histograms: 8,
        };
        let fd = Mapping::create(cfg).unwrap();
        let map = Mapping::open(fd.as_fd(), Some(cfg)).unwrap();
        let region = map.region();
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
        let mut http = [0u8; 96];
        http[15] = 9;
        http[40..48].copy_from_slice(&2u64.to_le_bytes());
        http[64..66].copy_from_slice(&201u16.to_le_bytes());
        http[66] = 2;
        head.open(22, 200);
        head.close(22, 10, &http, 250);
        region.peek_all(1, &[], MAX_TAIL_BYTES).records
    }

    #[test]
    fn tail_cursor_validation_enforces_hex_and_cap() {
        assert!(decode_cursor("").is_err());
        assert!(decode_cursor("abc").is_err());
        assert!(decode_cursor("zz").is_err());
        assert_eq!(decode_cursor("01ab").unwrap(), vec![0x01, 0xab]);

        let max_hex = "aa".repeat(MAX_TAIL_CURSOR_BYTES);
        assert_eq!(
            decode_cursor(&max_hex).unwrap().len(),
            MAX_TAIL_CURSOR_BYTES
        );
        let over_hex = "aa".repeat(MAX_TAIL_CURSOR_BYTES + 1);
        let err = decode_cursor(&over_hex).unwrap_err();
        assert_eq!(err.field(), Some("after"));
    }

    #[test]
    fn telemetry_tail_wire_round_trip() {
        let ask = Ask::TelemetryTail("orders".into(), Some(7), vec![1, 2, 3], 65_536);
        assert_eq!(Ask::decode(&ask.encode()).unwrap(), ask);

        let page = TelemetryTail {
            group: Group {
                name: "orders".into(),
                incarnation: 7,
            },
            generation: Some(3),
            cursor: vec![0xaa, 0xbb],
            gap: true,
            records: vec![0x10, 0x20],
        };
        let answer = Answer::TelemetryTail(page.clone());
        assert_eq!(Answer::decode(&answer.encode()).unwrap(), answer);
    }

    #[test]
    fn telemetry_tail_cli_streams_text_json_cursor_gap_and_refusals() {
        let temp = crate::operator_cli::test_root::operator_test_root();
        let root = temp.path().to_owned();
        let state = root.join("authority");
        let listener = listen(&state);
        let pin = root.join("contexts.json");
        pin_file(&pin, &state, AUTHORITY);
        let pin_str = pin.to_str().unwrap().to_owned();

        let records = sample_ring_records();
        let page2_records = {
            let cfg = Config {
                units: 2,
                tied: 1,
                ring_bytes: 8_192,
                open_spans: 16,
                counters: 4,
                histograms: 4,
            };
            let fd = Mapping::create(cfg).unwrap();
            let map = Mapping::open(fd.as_fd(), Some(cfg)).unwrap();
            let sink = map.region().sink(0).unwrap();
            sink.emit(7, &300u64.to_le_bytes(), 500);
            map.region().peek_all(1, &[], MAX_TAIL_BYTES).records
        };

        let expected_records = records.clone();
        let expected_page2 = page2_records.clone();
        let peer = std::thread::spawn(move || {
            let (hi, lo) = ((AUTHORITY >> 64) as u64, AUTHORITY as u64);
            let mut step = 0usize;
            while step < 8 {
                let (mut socket, _) = listener.accept().unwrap();
                assert_eq!(frame(&mut socket), Some(Ask::Identify));
                if step == 7 {
                    let (other_hi, other_lo) =
                        ((OTHER_AUTHORITY >> 64) as u64, OTHER_AUTHORITY as u64);
                    send(&mut socket, Answer::Catalog(other_hi, other_lo));
                    assert_eq!(frame(&mut socket), None);
                    step += 1;
                    continue;
                }
                send(&mut socket, Answer::Catalog(hi, lo));
                let Some(Ask::Pinned(got_hi, got_lo, inner)) = frame(&mut socket) else {
                    panic!("expected pinned operator ask at step {step}");
                };
                assert_eq!((got_hi, got_lo), (hi, lo));
                let Ask::TelemetryTail(group, inc, cursor, max_bytes) =
                    Ask::decode(&inner).unwrap()
                else {
                    panic!("expected TelemetryTail at step {step}");
                };
                assert_eq!(max_bytes, MAX_TAIL_BYTES as u64);
                match step {
                    0 => {
                        assert_eq!(
                            (group.as_str(), inc, cursor.as_slice()),
                            ("orders", None, &[][..])
                        );
                        send(
                            &mut socket,
                            Answer::TelemetryTail(TelemetryTail {
                                group: Group {
                                    name: "orders".into(),
                                    incarnation: 7,
                                },
                                generation: Some(2),
                                cursor: vec![0x01, 0x02],
                                gap: false,
                                records: expected_records.clone(),
                            }),
                        );
                    }
                    1 => {
                        assert_eq!(
                            (group.as_str(), inc, cursor.as_slice()),
                            ("orders", Some(7), &[0x01, 0x02][..])
                        );
                        send(
                            &mut socket,
                            Answer::TelemetryTail(TelemetryTail {
                                group: Group {
                                    name: "orders".into(),
                                    incarnation: 7,
                                },
                                generation: Some(2),
                                cursor: vec![0x03, 0x04],
                                gap: true,
                                records: expected_page2.clone(),
                            }),
                        );
                    }
                    2 => {
                        assert_eq!(group, "parked");
                        send(
                            &mut socket,
                            Answer::TelemetryTail(TelemetryTail {
                                group: Group {
                                    name: "parked".into(),
                                    incarnation: 4,
                                },
                                generation: None,
                                cursor: Vec::new(),
                                gap: false,
                                records: Vec::new(),
                            }),
                        );
                    }
                    3 => {
                        assert_eq!(group, "disabled");
                        send(
                            &mut socket,
                            Answer::Error(
                                Class::Invalid,
                                "telemetry is not enabled for this serving group".into(),
                            ),
                        );
                    }
                    4 => {
                        assert_eq!((group.as_str(), inc), ("orders", Some(99)));
                        send(
                            &mut socket,
                            Answer::Error(
                                Class::UnknownGroup,
                                "no group has this name and incarnation".into(),
                            ),
                        );
                    }
                    5 => {
                        assert_eq!(
                            (group.as_str(), inc, cursor.as_slice()),
                            ("orders", None, &[][..])
                        );
                        send(
                            &mut socket,
                            Answer::TelemetryTail(TelemetryTail {
                                group: Group {
                                    name: "orders".into(),
                                    incarnation: 7,
                                },
                                generation: Some(2),
                                cursor: vec![0xaa, 0xbb],
                                gap: false,
                                records: expected_page2.clone(),
                            }),
                        );
                    }
                    6 => {
                        assert_eq!(
                            (group.as_str(), inc, cursor.as_slice()),
                            ("orders", Some(7), &[0xaa, 0xbb][..])
                        );
                        send(
                            &mut socket,
                            Answer::Error(
                                Class::UnknownGroup,
                                "no group has this name and incarnation".into(),
                            ),
                        );
                    }
                    _ => unreachable!(),
                }
                step += 1;
            }
        });

        let invoke = |extra: &[&str], with_pin: bool, exit: i32| -> String {
            let mut argv: Vec<String> = vec!["tail".into()];
            if with_pin {
                argv.push("--context".into());
                argv.push(pin_str.clone());
            }
            argv.extend(extra.iter().map(|s| (*s).to_owned()));
            let hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Observe(req)) =
                hirsel_cli_args::parse(argv.into_iter()).unwrap()
            else {
                panic!("expected tail invocation for {extra:?}");
            };
            let mut out = Vec::new();
            let code = run_with(req, &mut out);
            let stdout = String::from_utf8(out).unwrap();
            assert_eq!(code, exit, "{extra:?}: got {code}\nstdout: {stdout}");
            stdout
        };

        let bad_cursor = invoke(
            &["--group", "orders", "--after", "not-hex", "--json"],
            true,
            2,
        );
        let bad_lines: Vec<Value> = bad_cursor
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        for record in &bad_lines {
            hirsel_envelope::schema::validate_stream_record(record).unwrap();
        }
        assert_eq!(bad_lines.last().unwrap()["kind"], "end");
        assert_eq!(
            bad_lines.last().unwrap()["payload"]["error"]["field"],
            "after"
        );

        let dev_ctx = invoke(
            &["--context", "dev", "--group", "orders", "--json"],
            false,
            2,
        );
        let dev_lines: Vec<Value> = dev_ctx
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            dev_lines.last().unwrap()["payload"]["error"]["field"],
            "context"
        );

        let text = invoke(&["--group", "orders"], true, 0);
        assert!(text.contains("place.wake Serving"), "{text}");
        assert!(text.contains("wire.call Raised entry=#4"), "{text}");
        assert!(text.contains("\n  store.txn Committed"), "{text}");
        assert!(text.contains("http.request POST 201 route=#2"), "{text}");

        let json_out = invoke(
            &["--group", "orders@7", "--after", "0102", "--json"],
            true,
            0,
        );
        let lines: Vec<Value> = json_out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3, "{lines:?}");
        for record in &lines {
            hirsel_envelope::schema::validate_stream_record(record).unwrap();
        }
        assert_eq!(lines[0]["kind"], "gap");
        assert_eq!(lines[0]["cursor"], "0304");
        assert_eq!(lines[0]["subject"]["group"], "orders");
        assert_eq!(lines[0]["subject"]["incarnation"], "7");
        assert_eq!(lines[1]["kind"], "event");
        assert_eq!(lines[1]["cursor"], "0304");
        assert_eq!(lines[1]["payload"]["name"], "place.idle_stop");
        assert_eq!(lines[1]["payload"]["fields"]["idle_ms"], "300");
        assert_eq!(lines[2]["kind"], "end");
        assert_eq!(lines[2]["cursor"], "0304");
        assert_eq!(lines[2]["payload"]["result"]["serving"], true);
        assert_eq!(lines[2]["payload"]["result"]["generation"], "2");
        assert_eq!(lines[2]["payload"]["result"]["cursor"], "0304");
        assert_eq!(lines[2]["payload"]["result"]["records"], "1");
        assert_eq!(lines[2]["payload"]["result"]["gaps"], "1");

        let parked = invoke(&["--group", "parked", "--json"], true, 0);
        let parked_lines: Vec<Value> = parked
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(parked_lines.len(), 1, "{parked_lines:?}");
        hirsel_envelope::schema::validate_stream_record(&parked_lines[0]).unwrap();
        assert_eq!(parked_lines[0]["kind"], "end");
        assert_eq!(parked_lines[0]["payload"]["result"]["serving"], false);
        assert_eq!(
            parked_lines[0]["payload"]["result"]["generation"],
            Value::Null
        );
        assert_eq!(parked_lines[0]["payload"]["result"]["records"], "0");

        let disabled = invoke(&["--group", "disabled", "--json"], true, 2);
        let disabled_lines: Vec<Value> = disabled
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        for record in &disabled_lines {
            hirsel_envelope::schema::validate_stream_record(record).unwrap();
        }
        assert_eq!(
            disabled_lines.last().unwrap()["payload"]["error"]["code"],
            "invalid_input"
        );

        let wrong = invoke(&["--group", "orders@99", "--json"], true, 1);
        let wrong_lines: Vec<Value> = wrong
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            wrong_lines.last().unwrap()["payload"]["error"]["code"],
            "unknown_group"
        );

        let follow = invoke(&["--group", "orders", "--follow", "--json"], true, 1);
        let follow_lines: Vec<Value> = follow
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        for record in &follow_lines {
            hirsel_envelope::schema::validate_stream_record(record).unwrap();
        }
        assert_eq!(follow_lines[0]["kind"], "event");
        assert_eq!(follow_lines[0]["cursor"], "aabb");
        assert_eq!(follow_lines.last().unwrap()["kind"], "end");
        assert_eq!(follow_lines.last().unwrap()["payload"]["contract"], "wait");
        assert_eq!(follow_lines.last().unwrap()["cursor"], "aabb");

        let bad_pin = invoke(&["--group", "orders", "--json"], true, 2);
        let bad_pin_lines: Vec<Value> = bad_pin
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            bad_pin_lines.last().unwrap()["payload"]["error"]["field"],
            "context"
        );

        peer.join().unwrap();
    }
}
