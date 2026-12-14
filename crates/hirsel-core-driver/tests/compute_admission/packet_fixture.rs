use super::*;
use hirsel_core_contained::wasmtime::{Engine, Instance, Memory, Module, Store};
use hirsel_core_driver::prelude::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

const NORMAL_BYTES: u64 = 128 * 1024;
const GRANT_BYTES: usize = 36;
const IDLE: u32 = 0;
const RETIRED: u32 = 4;
const HELD: u32 = 5;
const GUEST_FAILURE: u32 = 2;
const RUN_STOP: u32 = 3;
const BAD_ARGUMENT: u32 = 4;
const BOUNDS: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Send,
    Receive,
}

#[derive(Clone)]
struct AuthenticatedSession(Rc<()>);

struct Grant {
    session: AuthenticatedSession,
    target: Rc<()>,
    direction: Direction,
    input: RefCell<Option<[u8; 32]>>,
}

#[derive(Debug, PartialEq, Eq)]
enum DeliveryError {
    Instance,
    Session,
    Direction,
    Spent,
    Phase,
}

struct Machine {
    store: Store<()>,
    wasm: Instance,
    memory: Memory,
    session: AuthenticatedSession,
    identity: Rc<()>,
}

#[derive(Debug)]
struct Answer {
    status: u32,
    result: Vec<u8>,
    detail: u32,
    causes: Vec<String>,
}

impl Machine {
    fn new(engine: &Engine, module: &Module, session: &AuthenticatedSession) -> Self {
        let mut store = Store::new(engine, ());
        let wasm = Instance::new(&mut store, module, &[]).unwrap();
        let memory = wasm.get_memory(&mut store, "memory").unwrap();
        Self {
            store,
            wasm,
            memory,
            session: session.clone(),
            identity: Rc::new(()),
        }
    }

    fn issue(
        &self,
        session: &AuthenticatedSession,
        direction: Direction,
        input: [u8; 32],
    ) -> Grant {
        Grant {
            session: session.clone(),
            target: self.identity.clone(),
            direction,
            input: RefCell::new(Some(input)),
        }
    }

    fn stage_grants(&mut self, send: &Grant, receive: &Grant) -> Result<usize, DeliveryError> {
        for (grant, direction) in [(send, Direction::Send), (receive, Direction::Receive)] {
            if !Rc::ptr_eq(&grant.target, &self.identity) {
                return Err(DeliveryError::Instance);
            }
            if !Rc::ptr_eq(&grant.session.0, &self.session.0) {
                return Err(DeliveryError::Session);
            }
            if grant.direction != direction {
                return Err(DeliveryError::Direction);
            }
        }
        let mut send = send.input.borrow_mut();
        let mut receive = receive.input.borrow_mut();
        let (Some(send_bytes), Some(receive_bytes)) = (&*send, &*receive) else {
            return Err(DeliveryError::Spent);
        };
        let offset = self.no_args("hc_fixture_grants") as usize;
        if offset == 0 {
            return Err(DeliveryError::Phase);
        }
        let mut pair = [0; 2 * GRANT_BYTES];
        for (slot, bytes) in pair
            .chunks_exact_mut(GRANT_BYTES)
            .zip([send_bytes, receive_bytes])
        {
            slot[..32].copy_from_slice(bytes);
            slot[32] = 1;
        }
        self.memory.write(&mut self.store, offset, &pair).unwrap();
        *send = None;
        *receive = None;
        Ok(offset)
    }

    fn no_args(&mut self, name: &str) -> u32 {
        self.wasm
            .get_typed_func::<(), u32>(&mut self.store, name)
            .unwrap()
            .call(&mut self.store, ())
            .unwrap()
    }

    fn control(&mut self) -> [u32; 10] {
        let at = self.no_args("hc_control") as usize;
        let bytes = &self.memory.data(&self.store)[at..at + 40];
        std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()))
    }

    fn begin(&mut self, entry: u32, bytes: u64, input: &[u8]) -> u32 {
        let begin = self
            .wasm
            .get_typed_func::<(u32, u32, u64, u64, u64, u64), u32>(&mut self.store, "hc_begin")
            .unwrap();
        let status = begin
            .call(
                &mut self.store,
                (entry, input.len() as u32, bytes, 10_000_000, 0, 0),
            )
            .unwrap();
        if status == 0 && !input.is_empty() {
            let at = self.control()[2] as usize;
            self.memory.write(&mut self.store, at, input).unwrap();
        }
        status
    }

    fn finish(&mut self) -> Answer {
        let status = self.no_args("hc_run");
        let control = self.control();
        let start = control[4] as usize;
        let result = self.memory.data(&self.store)[start..start + control[5] as usize].to_vec();
        let detail = control[6];
        let causes = if status == GUEST_FAILURE {
            self.causes()
        } else {
            Vec::new()
        };
        if status != RUN_STOP {
            assert_eq!(self.no_args("hc_release"), 0);
        }
        Answer {
            status,
            result,
            detail,
            causes,
        }
    }

    fn causes(&mut self) -> Vec<String> {
        let detail = self
            .wasm
            .get_typed_func::<u32, u32>(&mut self.store, "hc_detail")
            .unwrap();
        let mut causes = Vec::new();
        for index in 0.. {
            if detail.call(&mut self.store, index).unwrap() != 0 {
                break;
            }
            let start = self.control()[4] as usize;
            let memory = self.memory.data(&self.store);
            let record = &memory[start..start + 32];
            let u32_at = |at| u32::from_le_bytes(record[at..at + 4].try_into().unwrap());
            let u64_at = |at| u64::from_le_bytes(record[at..at + 8].try_into().unwrap());
            let text = u32_at(24) as usize;
            let text_end = text + u32_at(28) as usize;
            causes.push(format!(
                "kind {} at site {}, a {}, b {}, {}",
                u32_at(0),
                u32_at(4),
                u64_at(8),
                u64_at(16),
                String::from_utf8_lossy(&memory[text..text_end]),
            ));
        }
        causes
    }

    fn call(&mut self, entry: u32, bytes: u64, input: &[u8]) -> Answer {
        assert_eq!(self.begin(entry, bytes, input), 0);
        self.finish()
    }

    fn open(&mut self, entry: u32, plan: u64, bytes: u64, send: &Grant, receive: &Grant) -> Answer {
        assert_eq!(self.begin(entry, bytes, &plan.to_le_bytes()), 0);
        let offset = self.stage_grants(send, receive).unwrap();
        let answer = self.finish();
        assert_eq!(
            &self.memory.data(&self.store)[offset..offset + 2 * GRANT_BYTES],
            &[0; 2 * GRANT_BYTES],
        );
        answer
    }

    fn held(&mut self) -> (u32, u64) {
        let control = self.control();
        (
            control[1],
            u64::from(control[8]) | u64::from(control[9]) << 32,
        )
    }

    fn contains_iv(&self, secret: &[u8; 32]) -> bool {
        // RFC 8446 HKDF-Expand-Label, one block for the 12-byte IV.
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret);
        let iv = ring::hmac::sign(&key, b"\x00\x0c\x08tls13 iv\x00\x01");
        self.memory
            .data(&self.store)
            .windows(12)
            .any(|bytes| bytes == &iv.as_ref()[..12])
    }
}

fn bytes_frame(bytes: &[u8]) -> Vec<u8> {
    [&(bytes.len() as u32).to_le_bytes()[..], bytes].concat()
}

fn packet_frame(sequence: u64, wire: &[u8], extra: &[u8]) -> Vec<u8> {
    [
        &sequence.to_le_bytes()[..],
        &bytes_frame(wire),
        &bytes_frame(extra),
    ]
    .concat()
}

fn seal_frame(sequence: u64, extra: &[u8]) -> Vec<u8> {
    [&sequence.to_le_bytes()[..], &bytes_frame(extra)].concat()
}

fn refusal(operation: u64, kind: u64, requested: u64, available: u64, returned: bool) -> Vec<u8> {
    let mut bytes = 1u32.to_le_bytes().to_vec();
    for field in [operation, kind, requested, available] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.push(u8::from(returned));
    bytes
}

#[test]
#[ignore = "requires an installed Compute kit; runs in test-wasm32-compute-dx"]
fn packet_boundary() -> Result<(), Box<dyn std::error::Error>> {
    let kit = ComputeKit::open(&PathBuf::from(
        std::env::var_os("HIRSEL_PACKET_FIXTURE_KIT").unwrap(),
    ))?;
    let dir = tempfile::tempdir()?;
    let app = dir.path().join("app");
    std::fs::create_dir(&app)?;
    let source = PathBuf::from(std::env::var_os("HIRSEL_PACKET_FIXTURE_SOURCE").unwrap());
    let source = std::fs::read_to_string(source)?;
    std::fs::write(
        app.join("main.hirsel"),
        source
            + r#"
fn import_pair(take sending: Secret, take receiving: Secret) -> Result[
    (packet.Sealer, packet.Opener), schedule.ScheduleError
] {
    let profile: schedule.Profile13 = Tls13(Aes128GcmSha256)
    let mut tx = match schedule.import_traffic(profile, take sending) {
        Ok(take schedule) => take schedule,
        Error((error, _)) => return Error(error),
    }
    let rx = match schedule.import_traffic(profile, take receiving) {
        Ok(take schedule) => take schedule,
        Error((error, _)) => return Error(error),
    }
    let sealer = schedule.sealer(mut tx, Application, 0u64, 0u64)?
    let opener = schedule.opener(rx, Application)?
    Ok((take sealer, take opener))
}

pub fn open_pair(take tx: Secret, take rx: Secret, plan: u64) -> Result[Keys, Refusal] {
    match import_pair(take tx, take rx) {
        Ok((take sealer, take opener)) => Ok(Keys(send: Some(take sealer), receive: Some(take opener))),
        Error(error) => Error(schedule_error(plan, error, false)),
    }
}
"#,
    )?;
    let mut request = CheckRequest::library_request(None, &dir.path().join("store"))?;
    let package = crate::package("local/app");
    let mut fixture =
        hirsel_core_resolve::PackageManifest::directory(&app, package.clone(), false)?;
    fixture.dependencies = vec![crate::package("core"), crate::package("std")];
    request.inputs.packages.push(fixture);
    let path = |name| DefPath::from_full(&format!("local/app@1/main/{name}")).unwrap();
    let roots = ["open", "open_pair", "seal", "receive", "discard", "stop"].map(path);
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let profile = ComputeProfile {
        memory_pages: 8,
        stack_bytes: 32768,
        cleanup_bytes: 4096,
    };
    let (descriptor, wasm) = driver.compile_compute_abi(
        request,
        &package,
        &roots,
        Some(&path("Keys")),
        &kit,
        profile,
        hirsel_core_ids::CodegenProfile::Speed,
        4096,
        &mut Meter::new(false),
    )?;
    assert!(
        hirsel_core_contained::compile::check_compute_abi(&wasm, profile.memory_pages).is_err()
    );
    let entry = |name| {
        let path = path(name);
        descriptor
            .exports
            .iter()
            .position(|row| row.definition == path)
            .unwrap() as u32
    };
    let (open, seal, receive, discard, stop) = (
        entry("open"),
        entry("seal"),
        entry("receive"),
        entry("discard"),
        entry("stop"),
    );
    let engine = Engine::default();
    let module = Module::new(&engine, &wasm)?;
    let session = AuthenticatedSession(Rc::new(()));
    let foreign_session = AuthenticatedSession(Rc::new(()));
    let fresh = || Machine::new(&engine, &module, &session);
    let mut left = fresh();
    let mut right = fresh();
    let c2s: [u8; 32] = std::array::from_fn(|i| i as u8);
    let s2c: [u8; 32] = std::array::from_fn(|i| (32 + i) as u8);
    let left_send = left.issue(&session, Direction::Send, c2s);
    let left_receive = left.issue(&session, Direction::Receive, s2c);
    let right_send = right.issue(&session, Direction::Send, s2c);
    let right_receive = right.issue(&session, Direction::Receive, c2s);
    let wrong = left.issue(&foreign_session, Direction::Receive, [0x58; 32]);

    assert_eq!(left.begin(open, NORMAL_BYTES, &0u64.to_le_bytes()), 0);
    assert_eq!(
        left.stage_grants(&right_send, &right_receive),
        Err(DeliveryError::Instance)
    );
    assert_eq!(
        left.stage_grants(&left_send, &wrong),
        Err(DeliveryError::Session)
    );
    assert_eq!(
        left.stage_grants(&left_receive, &left_send),
        Err(DeliveryError::Direction)
    );
    assert_eq!(left.finish().status, BAD_ARGUMENT);
    assert_eq!(left.held(), (IDLE, 0));

    assert_eq!(
        left.call(open, NORMAL_BYTES, &0x1_0000_0001u64.to_le_bytes())
            .status,
        BAD_ARGUMENT
    );
    for (entry, machine, send, recv) in [
        (open, &mut left, &left_send, &left_receive),
        (entry("open_pair"), &mut right, &right_send, &right_receive),
    ] {
        let answer = machine.open(entry, 2, NORMAL_BYTES, send, recv);
        assert_eq!(answer.status, 0, "{:?}", answer.causes);
        assert_eq!(answer.result, [0; 4], "{answer:?}");
        assert_eq!(machine.held(), (HELD, 2048));
        assert!(machine.contains_iv(&c2s));
        assert!(machine.contains_iv(&s2c));
    }

    let prospective_send = right.issue(&session, Direction::Send, [0xa1; 32]);
    let prospective_receive = right.issue(&session, Direction::Receive, [0xa2; 32]);
    assert_eq!(
        left.stage_grants(&prospective_send, &prospective_receive),
        Err(DeliveryError::Instance)
    );
    assert_eq!(
        right.stage_grants(&prospective_send, &prospective_receive),
        Err(DeliveryError::Phase)
    );

    let header = [0x45, 0x34, 0x12, 0x01, 0, 0, 0];
    let left_wire = [
        header.as_slice(),
        &hirsel_core_ids::hex::decode("3b984a7cc2064cca20c2275af14959796dcb33459b3cde").unwrap(),
    ]
    .concat();
    let right_wire = [
        header.as_slice(),
        &hirsel_core_ids::hex::decode("87c1460314b760869b70a1f6cbe13b025a7006470e82d1").unwrap(),
    ]
    .concat();
    assert_eq!(
        left.call(seal, NORMAL_BYTES, &seal_frame(1, &[])).result,
        bytes_frame(&left_wire)
    );
    assert_eq!(
        right.call(seal, NORMAL_BYTES, &seal_frame(1, &[])).result,
        bytes_frame(&right_wire)
    );
    assert_eq!(
        left.call(receive, NORMAL_BYTES, &packet_frame(1, &left_wire, &[]))
            .result,
        bytes_frame(&[])
    );
    let mut changed_header = right_wire.clone();
    changed_header[0] ^= 1;
    assert_eq!(
        left.call(
            receive,
            NORMAL_BYTES,
            &packet_frame(1, &changed_header, &[])
        )
        .result,
        bytes_frame(&[])
    );
    assert_eq!(
        left.call(receive, NORMAL_BYTES, &packet_frame(1, &right_wire, &[]))
            .result,
        bytes_frame(b"netcode")
    );
    assert_eq!(
        right
            .call(receive, NORMAL_BYTES, &packet_frame(1, &left_wire, &[]))
            .result,
        bytes_frame(b"netcode")
    );

    let answer = left.call(
        receive,
        NORMAL_BYTES,
        &packet_frame(1, &right_wire, b"extra"),
    );
    assert_eq!((answer.status, answer.detail), (GUEST_FAILURE, BOUNDS));
    assert_eq!(left.held(), (HELD, 2048));
    assert!(left.contains_iv(&c2s) && left.contains_iv(&s2c));
    let answer = left.call(seal, NORMAL_BYTES, &seal_frame(2, b"extra"));
    assert_eq!((answer.status, answer.detail), (GUEST_FAILURE, BOUNDS));
    assert_eq!(left.held(), (RETIRED, 0));
    assert!(!left.contains_iv(&c2s) && !left.contains_iv(&s2c));
    assert_eq!(left.no_args("hc_close"), BAD_ARGUMENT);

    assert_eq!(right.call(discard, NORMAL_BYTES, &[]).status, 0);
    assert_eq!(right.held(), (HELD, 0));
    assert!(!right.contains_iv(&c2s) && !right.contains_iv(&s2c));
    assert_eq!(right.no_args("hc_close"), 0);
    assert_eq!(right.begin(open, NORMAL_BYTES, &0u64.to_le_bytes()), 0);
    assert_eq!(
        right.stage_grants(&right_send, &right_receive),
        Err(DeliveryError::Spent)
    );
    assert_eq!(right.finish().status, BAD_ARGUMENT);

    let mut partial = fresh();
    for (plan, bytes, expected) in [
        (1, 512 + 1040 + 511, refusal(3, 5, 512, 511, true)),
        (3, NORMAL_BYTES, refusal(4, 5, 1024, 0, false)),
    ] {
        let outbound = [0xb0 + plan as u8; 32];
        let inbound = [0xc0 + plan as u8; 32];
        let send = partial.issue(&session, Direction::Send, outbound);
        let receive = partial.issue(&session, Direction::Receive, inbound);
        let answer = partial.open(open, plan, bytes, &send, &receive);
        assert_eq!(answer.status, 0, "plan {plan}, causes {:?}", answer.causes);
        assert_eq!(answer.result, expected);
        assert_eq!(partial.held(), (IDLE, 0));
        assert!(!partial.contains_iv(&outbound) && !partial.contains_iv(&inbound));
        assert_eq!(partial.begin(open, NORMAL_BYTES, &0u64.to_le_bytes()), 0);
        assert_eq!(
            partial.stage_grants(&send, &receive),
            Err(DeliveryError::Spent)
        );
        assert_eq!(partial.finish().status, BAD_ARGUMENT);
    }
    let outbound = [0xd1; 32];
    let inbound = [0xe1; 32];
    let send = partial.issue(&session, Direction::Send, outbound);
    let recv = partial.issue(&session, Direction::Receive, inbound);
    assert_eq!(partial.begin(open, NORMAL_BYTES, &0u64.to_le_bytes()), 0);
    assert!(partial.stage_grants(&send, &recv).is_ok());
    let spare_send = partial.issue(&session, Direction::Send, [0xd2; 32]);
    let spare_recv = partial.issue(&session, Direction::Receive, [0xe2; 32]);
    assert_eq!(
        partial.stage_grants(&spare_send, &spare_recv),
        Err(DeliveryError::Phase)
    );
    assert_eq!(partial.finish().result, [0; 4]);
    assert_eq!(partial.held(), (HELD, 2048));
    assert!(partial.contains_iv(&outbound) && partial.contains_iv(&inbound));
    assert_eq!(partial.no_args("hc_close"), 0);
    assert!(!partial.contains_iv(&outbound) && !partial.contains_iv(&inbound));

    partial.session = foreign_session.clone();
    assert_eq!(partial.begin(open, NORMAL_BYTES, &0u64.to_le_bytes()), 0);
    assert_eq!(
        partial.stage_grants(&spare_send, &spare_recv),
        Err(DeliveryError::Session)
    );
    assert_eq!(partial.finish().status, BAD_ARGUMENT);
    let send = partial.issue(&foreign_session, Direction::Send, [0xd3; 32]);
    let recv = partial.issue(&foreign_session, Direction::Receive, [0xe3; 32]);
    assert_eq!(
        partial.open(open, 0, NORMAL_BYTES, &send, &recv).result,
        [0; 4]
    );
    assert_eq!(partial.call(stop, 12_000_000, &[]).status, RUN_STOP);
    assert_eq!(partial.held(), (RETIRED, 0));
    assert!(!partial.contains_iv(&[0xd3; 32]) && !partial.contains_iv(&[0xe3; 32]));
    println!(
        "packet_boundary: paired grants, packet vectors, payer settlement and lifecycle passed"
    );
    Ok(())
}
