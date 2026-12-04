//! Qualify the freestanding Tls13(Aes128GcmSha256) packet provider against hirsel-core-net.
//!
//! Builds `tools/native-toolchain/wasm32/packet.cpp` with the compute kit under the
//! runtime archive's flags, links it with fixed memory and no imports, then runs it
//! in raw Wasmtime beside the native schedule, sealer and opener.
//! Usage: wasm_packet CHECKOUT COMPUTE_KIT
#[path = "wasm_packet/native.rs"]
mod native;
#[path = "wasm_packet/vectors.rs"]
mod vectors;
use hirsel_core_contained::wasmtime::{
    Engine, ExternType, Instance, Memory, Module, Store, TypedFunc,
};
use hirsel_core_driver::compute::ComputeKit;
use hirsel_core_net::{
    ImportUse,
    packet_aead::{self, PacketError},
    packet_epoch::{ImportError, IssueError},
    packet_schedule::Schedule,
};
use native::{NativeOpener, NativeSealer, native_import, native_opener, native_sealer};
use std::{error::Error, path::Path, process::Command};
hirsel_guard::install!();

const PAGES: u64 = 4;
const SCRATCH: usize = 3 * 65536;
const RESULT: usize = SCRATCH;
const HANDLE: usize = SCRATCH + 16;
const SECRET: usize = SCRATCH + 32;
const HEADER: usize = SCRATCH + 128;
const EXTRA: usize = SCRATCH + 256;
const INPUT: usize = SCRATCH + 1024;
const OUT: usize = SCRATCH + 8192;

const ENTRIES: &[&str] = &[
    "hirsel_core_packet_import_traffic",
    "hirsel_core_packet_sealer",
    "hirsel_core_packet_opener",
    "hirsel_core_packet_retire",
    "hirsel_core_packet_seal_into",
    "hirsel_core_packet_open_into",
    "hirsel_core_packet_schedule_release",
    "hirsel_core_packet_sealer_release",
    "hirsel_core_packet_opener_release",
];

// Provider codes. Refusal tags are the native adapters' (media::schedule::refusal,
// packet_aead::outcome); the import's custody bit mirrors their before-issue code.
const OK: u64 = 0;
const DENIED: u64 = 1;
const INVALID: u64 = 2;
const CAPACITY: u64 = 5;
const CUSTODY_RETURNED: u64 = 0x100;
const FAULT: u64 = 255;
const TLS13: u64 = 2;
const AES128_GCM: u64 = 0;
const SEND: u64 = 0;
const RECEIVE: u64 = 1;
const HANDSHAKE: u64 = 1;
const APPLICATION: u64 = 2;
const SCHEDULE: usize = 0;
const SEALER: usize = 1;
const OPENER: usize = 2;
const TABLE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Answer {
    tag: u64,
    value: u64,
    written: u64,
}

impl Answer {
    const OK: Self = Self::tag(OK);

    const fn tag(tag: u64) -> Self {
        Self {
            tag,
            value: 0,
            written: 0,
        }
    }

    fn packet(answer: Result<usize, PacketError>) -> Self {
        let (value, tag, written) = packet_aead::outcome(answer);
        Self {
            tag: u64::from(tag),
            value,
            written,
        }
    }

    fn issue(error: IssueError) -> Self {
        let (tag, value, written) = match error {
            IssueError::Invalid => (2, 0, 0),
            IssueError::Issued => (3, 0, 0),
            IssueError::Spent => (4, 0, 0),
            IssueError::Capacity {
                requested,
                available,
            } => (5, requested, available),
        };
        Self {
            tag,
            value,
            written,
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [checkout, kit] = &args[..] else {
        return Err("expected CHECKOUT COMPUTE_KIT".into());
    };
    let bytes = build(Path::new(checkout), &ComputeKit::open(Path::new(kit))?)?;
    let engine = Engine::default();
    let module = structure(&engine, &bytes)?;
    let fresh = || Wasm::new(&engine, &module);
    oracle(&mut fresh()?);
    netcode(&mut fresh()?);
    sequence(&mut fresh()?);
    open_rules(&mut fresh()?);
    issue_rules(&mut fresh()?);
    import_rules(&mut fresh()?);
    duplicates(&mut fresh()?);
    capacity(&mut fresh()?);
    isolation(&mut fresh()?, &mut fresh()?);
    zeroization(&mut fresh()?);
    println!(
        "wasm_packet: {} vectors and the provider rules match hirsel-core-net",
        vectors::VECTORS.len()
    );
    Ok(())
}

fn build(checkout: &Path, kit: &ComputeKit) -> Result<Vec<u8>, Box<dyn Error>> {
    let kit = kit.directory();
    let units = checkout
        .canonicalize()?
        .join("tools/native-toolchain/wasm32");
    let dir = tempfile::tempdir()?;
    let mut objects = Vec::new();
    for unit in ["packet", "sha"] {
        let object = dir.path().join(format!("{unit}.bc"));
        // The runtime archive's C++ flags, with the kit's headers in place of the LLVM tree.
        run(Command::new(kit.join("bin/clang"))
            .current_dir(&units)
            .env("LD_LIBRARY_PATH", kit.join("lib"))
            .args([
                "--driver-mode=g++",
                "--no-default-config",
                "--target=wasm32-unknown-unknown",
                "-mcpu=mvp",
                "-mbulk-memory",
                "-msign-ext",
                "-mnontrapping-fptoint",
                "-ffreestanding",
                "-ffp-contract=off",
                "-Oz",
                "-flto=full",
                "-c",
                "-std=c++17",
                "-fno-exceptions",
                "-fno-rtti",
                "-nostdinc",
                "-isystem",
            ])
            .arg(kit.join("include"))
            .arg(format!("{unit}.cpp"))
            .arg("-o")
            .arg(&object))?;
        objects.push(object);
    }
    let wasm = dir.path().join("packet.wasm");
    let memory = PAGES * 65536;
    // The product link profile (compute/raw.rs LINK_PROFILE) with fixed memory.
    run(Command::new(kit.join("bin/wasm-ld"))
        .env("LD_LIBRARY_PATH", kit.join("lib"))
        .args([
            "--no-entry",
            "--gc-sections",
            "--strip-all",
            "--compress-relocations",
            "--export-memory",
            "--lto-O2",
            "--export=__heap_base",
        ])
        .args(ENTRIES.iter().map(|name| format!("--export={name}")))
        .arg(format!("--initial-memory={memory}"))
        .arg(format!("--max-memory={memory}"))
        .args(&objects)
        .arg("-o")
        .arg(&wasm))?;
    Ok(std::fs::read(wasm)?)
}

fn run(command: &mut Command) -> Result<(), Box<dyn Error>> {
    let status = command.status()?;
    if !status.success() {
        return Err(format!("{command:?}: {status}").into());
    }
    Ok(())
}

/// No imports (so no host calls, WASI or allocator), the entry points and memory
/// as the only exports, and memory that cannot grow.
fn structure(engine: &Engine, bytes: &[u8]) -> Result<Module, Box<dyn Error>> {
    let module = Module::new(engine, bytes)?;
    assert_eq!(module.imports().count(), 0, "the provider imports nothing");
    let mut exports: Vec<_> = module.exports().map(|e| e.name().to_owned()).collect();
    let mut expected: Vec<_> = ENTRIES
        .iter()
        .chain(&["memory", "__heap_base"])
        .map(|name| name.to_string())
        .collect();
    exports.sort();
    expected.sort();
    assert_eq!(exports, expected);
    let Some(ExternType::Memory(memory)) = module.get_export("memory") else {
        return Err("no exported memory".into());
    };
    assert_eq!((memory.minimum(), memory.maximum()), (PAGES, Some(PAGES)));
    Ok(module)
}

struct Wasm {
    store: Store<()>,
    memory: Memory,
    import: TypedFunc<(u64, u64, u64, u32, u64, u32, u32), u64>,
    sealer: TypedFunc<(u64, u64, u64, u64, u32, u32), u64>,
    opener: TypedFunc<(u64, u64, u32, u32), u64>,
    retire: TypedFunc<(u64, u64), u64>,
    #[allow(clippy::type_complexity)]
    seal: TypedFunc<(u64, u64, u32, u64, u32, u64, u32, u64, u32, u64, u32), u64>,
    #[allow(clippy::type_complexity)]
    open: TypedFunc<(u64, u64, u64, u32, u64, u32, u64, u32, u64, u32, u64, u32), u64>,
    release: [TypedFunc<u64, u64>; 3],
}

impl Wasm {
    fn new(engine: &Engine, module: &Module) -> Result<Self, Box<dyn Error>> {
        let mut store = Store::new(engine, ());
        let instance = Instance::new(&mut store, module, &[])?;
        let heap = instance
            .get_global(&mut store, "__heap_base")
            .ok_or("no heap base")?
            .get(&mut store)
            .i32()
            .ok_or("heap base type")? as usize;
        assert!(
            heap <= SCRATCH,
            "static data and stack end below the scratch region"
        );
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or("no memory")?;
        let mut f = |name: &str| instance.get_func(&mut store, name).ok_or(name.to_owned());
        let (import, sealer, opener, retire, seal, open) = (
            f(ENTRIES[0])?,
            f(ENTRIES[1])?,
            f(ENTRIES[2])?,
            f(ENTRIES[3])?,
            f(ENTRIES[4])?,
            f(ENTRIES[5])?,
        );
        let release = [f(ENTRIES[6])?, f(ENTRIES[7])?, f(ENTRIES[8])?];
        Ok(Self {
            import: import.typed(&store)?,
            sealer: sealer.typed(&store)?,
            opener: opener.typed(&store)?,
            retire: retire.typed(&store)?,
            seal: seal.typed(&store)?,
            open: open.typed(&store)?,
            release: [
                release[0].typed(&store)?,
                release[1].typed(&store)?,
                release[2].typed(&store)?,
            ],
            store,
            memory,
        })
    }

    fn write(&mut self, at: usize, bytes: &[u8]) {
        self.memory.write(&mut self.store, at, bytes).unwrap();
    }

    fn read(&self, at: usize, len: usize) -> Vec<u8> {
        self.memory.data(&self.store)[at..at + len].to_vec()
    }

    fn word(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.read(at, 8).try_into().unwrap())
    }

    fn answer(&self, tag: u64) -> Answer {
        Answer {
            tag,
            value: self.word(RESULT),
            written: self.word(RESULT + 8),
        }
    }

    fn import(&mut self, profile: u64, suite: u64, side: u64, secret: &[u8]) -> (Answer, u64) {
        self.write(SECRET, secret);
        let args = (
            profile,
            suite,
            side,
            SECRET as u32,
            secret.len() as u64,
            HANDLE as u32,
            RESULT as u32,
        );
        let tag = self.import.call(&mut self.store, args).unwrap();
        (self.answer(tag), self.word(HANDLE))
    }

    fn sealer(&mut self, schedule: u64, space: u64, domain: u64, floor: u64) -> (Answer, u64) {
        let args = (schedule, space, domain, floor, HANDLE as u32, RESULT as u32);
        let tag = self.sealer.call(&mut self.store, args).unwrap();
        (self.answer(tag), self.word(HANDLE))
    }

    fn opener(&mut self, schedule: u64, space: u64) -> (Answer, u64) {
        let args = (schedule, space, HANDLE as u32, RESULT as u32);
        let tag = self.opener.call(&mut self.store, args).unwrap();
        (self.answer(tag), self.word(HANDLE))
    }

    fn seal(
        &mut self,
        sealer: u64,
        seq: u64,
        p: &Packet<'_>,
        available: usize,
    ) -> (Answer, Vec<u8>) {
        self.write(HEADER, p.header);
        self.write(EXTRA, p.extra);
        self.write(INPUT, p.body);
        let args = (
            sealer,
            seq,
            INPUT as u32,
            p.body.len() as u64,
            HEADER as u32,
            p.header.len() as u64,
            EXTRA as u32,
            p.extra.len() as u64,
            OUT as u32,
            available as u64,
            RESULT as u32,
        );
        let tag = self.seal.call(&mut self.store, args).unwrap();
        let answer = self.answer(tag);
        let out = if tag == OK {
            self.read(OUT, answer.value as usize)
        } else {
            Vec::new()
        };
        (answer, out)
    }

    fn open(
        &mut self,
        opener: u64,
        domain: u64,
        seq: u64,
        p: &Packet<'_>,
        available: usize,
    ) -> (Answer, Vec<u8>) {
        self.write(HEADER, p.header);
        self.write(EXTRA, p.extra);
        self.write(INPUT, p.body);
        let args = (
            opener,
            domain,
            seq,
            HEADER as u32,
            p.header.len() as u64,
            INPUT as u32,
            p.body.len() as u64,
            EXTRA as u32,
            p.extra.len() as u64,
            OUT as u32,
            available as u64,
            RESULT as u32,
        );
        let tag = self.open.call(&mut self.store, args).unwrap();
        let answer = self.answer(tag);
        let out = if tag == OK {
            self.read(OUT, answer.value as usize)
        } else {
            Vec::new()
        };
        (answer, out)
    }

    fn retire(&mut self, schedule: u64, space: u64) -> u64 {
        self.retire
            .call(&mut self.store, (schedule, space))
            .unwrap()
    }

    fn release(&mut self, kind: usize, handle: u64) -> u64 {
        self.release[kind].call(&mut self.store, handle).unwrap()
    }

    fn snapshot(&self) -> Vec<u8> {
        self.memory.data(&self.store).to_vec()
    }
}

struct Packet<'a> {
    header: &'a [u8],
    extra: &'a [u8],
    body: &'a [u8],
}

/// One direction on both sides: a Wasm sealer and opener with their native twins.
struct Pair {
    wasm: [u64; 4],
    sealer: NativeSealer,
    opener: NativeOpener,
}

fn pair(w: &mut Wasm, secret: &[u8; 32], floor: u64) -> Pair {
    let (a, send) = w.import(TLS13, AES128_GCM, SEND, secret);
    assert_eq!(a, Answer::OK);
    let (a, sealer) = w.sealer(send, APPLICATION, 0, floor);
    assert_eq!(a, Answer::OK);
    let (a, receive) = w.import(TLS13, AES128_GCM, RECEIVE, secret);
    assert_eq!(a, Answer::OK);
    let (a, opener) = w.opener(receive, APPLICATION);
    assert_eq!(a, Answer::OK);
    let mut native_send = native_import(ImportUse::TrafficSend, secret).unwrap();
    let native_receive = native_import(ImportUse::TrafficReceive, secret).unwrap();
    Pair {
        wasm: [send, sealer, receive, opener],
        sealer: native_sealer(&mut native_send, APPLICATION, 0, floor).unwrap(),
        opener: native_opener(&native_receive, APPLICATION).unwrap(),
    }
}

impl Pair {
    fn seal(
        &mut self,
        w: &mut Wasm,
        seq: u64,
        p: &Packet<'_>,
        available: usize,
    ) -> (Answer, Vec<u8>) {
        let wasm = w.seal(self.wasm[1], seq, p, available);
        let native = self.sealer.seal(seq, p, available);
        assert_eq!(wasm, native, "seal seq {seq}");
        wasm
    }

    fn open(
        &self,
        w: &mut Wasm,
        domain: u64,
        seq: u64,
        p: &Packet<'_>,
        available: usize,
    ) -> (Answer, Vec<u8>) {
        let wasm = w.open(self.wasm[3], domain, seq, p, available);
        let native = self.opener.open(domain, seq, p, available);
        assert_eq!(wasm, native, "open seq {seq}");
        wasm
    }

    fn release(self, w: &mut Wasm) {
        let [send, sealer, receive, opener] = self.wasm;
        assert_eq!(w.release(SCHEDULE, send), OK);
        assert_eq!(w.release(SEALER, sealer), OK);
        assert_eq!(w.release(SCHEDULE, receive), OK);
        assert_eq!(w.release(OPENER, opener), OK);
    }
}

// ---- Cases ----

/// Independent OpenSSL packets across block, batch and AAD boundaries, sealed and
/// opened on both sides.
fn oracle(w: &mut Wasm) {
    for v in vectors::VECTORS {
        let mut pair = pair(w, v.secret, 0);
        let plain = Packet {
            header: v.header,
            extra: v.extra,
            body: v.plain,
        };
        let (a, sealed) = pair.seal(w, v.seq, &plain, v.plain.len() + 16);
        assert_eq!(
            a,
            Answer {
                tag: OK,
                value: v.sealed.len() as u64,
                written: 0
            }
        );
        assert_eq!(sealed, v.sealed, "sealed bytes at seq {}", v.seq);
        let wire = Packet {
            header: v.header,
            extra: v.extra,
            body: v.sealed,
        };
        let (a, opened) = pair.open(w, 0, v.seq, &wire, v.plain.len());
        assert_eq!(a.tag, OK);
        assert_eq!(opened, v.plain);
        pair.release(w);
    }
}

/// Netcode's law anchors (RFC 8446 HKDF-Expand-Label and an independent AES-GCM):
/// both directions, and a packet reflected to its sender is rejected.
fn netcode(w: &mut Wasm) {
    let c2s: [u8; 32] = std::array::from_fn(|i| i as u8);
    let s2c: [u8; 32] = std::array::from_fn(|i| 32 + i as u8);
    let header = [0x45, 0x34, 0x12, 0x01, 0x00, 0x00, 0x00];
    let c_wire = hex("3b984a7cc2064cca20c2275af14959796dcb33459b3cde");
    let s_wire = hex("87c1460314b760869b70a1f6cbe13b025a7006470e82d1");
    let body = Packet {
        header: &header,
        extra: &[],
        body: b"netcode",
    };
    let mut client = pair(w, &c2s, 0);
    let mut server = pair(w, &s2c, 0);
    assert_eq!(client.seal(w, 1, &body, 64).1, c_wire);
    assert_eq!(server.seal(w, 1, &body, 64).1, s_wire);
    let c = Packet {
        header: &header,
        extra: &[],
        body: &c_wire,
    };
    let s = Packet {
        header: &header,
        extra: &[],
        body: &s_wire,
    };
    assert_eq!(client.open(w, 0, 1, &c, 64).1, b"netcode");
    assert_eq!(server.open(w, 0, 1, &s, 64).1, b"netcode");
    // The s2c opener refuses the c2s packet.
    assert_eq!(server.open(w, 0, 1, &c, 64).0, Answer::tag(4));
    client.release(w);
    server.release(w);
}

/// Sender floor, strictly increasing sequence, the u64 ceiling, and no advance on
/// a refused seal.
fn sequence(w: &mut Wasm) {
    let mut p = pair(w, &[7; 32], 5);
    let body = Packet {
        header: &[1, 2, 3, 4, 5, 6, 7],
        extra: &[],
        body: &[9; 40],
    };
    let steps: &[(u64, usize, u64)] = &[
        (4, 56, 1), // below the floor
        (5, 56, OK),
        (5, 56, 1), // reuse
        (7, 56, OK),
        (6, 56, 1), // behind the last
        (8, 55, CAPACITY),
        (8, 56, OK), // the refused seal left 8 unused
        (u64::MAX, 56, OK),
        (u64::MAX, 56, 1),
    ];
    for &(seq, available, tag) in steps {
        let (a, _) = p.seal(w, seq, &body, available);
        assert_eq!(a.tag, tag, "seq {seq}");
    }
    p.release(w);
}

/// Opener refusal order and statelessness: domain, capacity, short and forged
/// packets, and a genuine packet accepted after a forgery at its sequence. That
/// is the provider's half of Netcode's advance-only-on-authentication replay window.
fn open_rules(w: &mut Wasm) {
    let mut p = pair(w, &[3; 32], 0);
    let header = [0x45, 0, 0, 9, 0, 0, 0];
    let plain = Packet {
        header: &header,
        extra: &[],
        body: &[0x5a; 100],
    };
    let (_, sealed) = p.seal(w, 9, &plain, 116);
    let wire = Packet {
        header: &header,
        extra: &[],
        body: &sealed,
    };
    assert_eq!(p.open(w, 1, 9, &wire, 100).0, Answer::tag(2));
    assert_eq!(
        p.open(w, 0, 9, &wire, 99).0,
        Answer {
            tag: CAPACITY,
            value: 100,
            written: 99
        }
    );
    let short = Packet {
        header: &header,
        extra: &[],
        body: &sealed[..10],
    };
    assert_eq!(p.open(w, 0, 9, &short, 0).0, Answer::tag(4));
    let mut forged = sealed.clone();
    forged[20] ^= 1;
    w.write(OUT, &[0xaa; 100]);
    let forged = Packet {
        header: &header,
        extra: &[],
        body: &forged,
    };
    assert_eq!(p.open(w, 0, 9, &forged, 100).0, Answer::tag(4));
    assert_eq!(
        w.read(OUT, 100),
        [0; 100],
        "a rejected packet leaves no plaintext"
    );
    let other_header = Packet {
        header: &[0x45, 0, 0, 9, 0, 0, 1],
        extra: &[],
        body: &sealed,
    };
    assert_eq!(p.open(w, 0, 9, &other_header, 100).0, Answer::tag(4));
    assert_eq!(p.open(w, 0, 10, &wire, 100).0, Answer::tag(4));
    assert_eq!(p.open(w, 0, 9, &wire, 100).1, [0x5a; 100]);
    assert_eq!(p.open(w, 0, 9, &wire, 100).1, [0x5a; 100]);
    p.release(w);
}

/// Direction, space and domain checks, one sealer per domain even after it is
/// released, repeated openers, and keys that outlive their schedule.
fn issue_rules(w: &mut Wasm) {
    let secret = [5; 32];
    let (_, send) = w.import(TLS13, AES128_GCM, SEND, &secret);
    let (_, receive) = w.import(TLS13, AES128_GCM, RECEIVE, &secret);
    let mut n_send = native_import(ImportUse::TrafficSend, &secret).unwrap();
    let n_receive = native_import(ImportUse::TrafficReceive, &secret).unwrap();
    let both_sealer = |w: &mut Wasm, schedule, native: &mut Schedule<()>, space, domain| {
        let (a, handle) = w.sealer(schedule, space, domain, 0);
        let n = native_sealer(native, space, domain, 0)
            .err()
            .unwrap_or(Answer::OK);
        assert_eq!(a, n, "sealer space {space} domain {domain}");
        (a, handle)
    };
    let mut n_receive_mut = native_import(ImportUse::TrafficReceive, &secret).unwrap();
    assert_eq!(
        both_sealer(w, receive, &mut n_receive_mut, APPLICATION, 0).0,
        Answer::tag(INVALID)
    );
    assert_eq!(
        both_sealer(w, send, &mut n_send, HANDSHAKE, 0).0,
        Answer::tag(INVALID)
    );
    assert_eq!(
        both_sealer(w, send, &mut n_send, 9, 0).0,
        Answer::tag(INVALID)
    );
    assert_eq!(
        both_sealer(w, send, &mut n_send, APPLICATION, 1).0,
        Answer::tag(INVALID)
    );
    let (a, sealer) = both_sealer(w, send, &mut n_send, APPLICATION, 0);
    assert_eq!(a, Answer::OK);
    assert_eq!(
        both_sealer(w, send, &mut n_send, APPLICATION, 0).0,
        Answer::tag(3)
    );
    assert_eq!(w.release(SEALER, sealer), OK);
    assert_eq!(
        both_sealer(w, send, &mut n_send, APPLICATION, 0).0,
        Answer::tag(3)
    );

    let both_opener = |w: &mut Wasm, schedule, native: &Schedule<()>, space| {
        let (a, handle) = w.opener(schedule, space);
        let n = native_opener(native, space).err().unwrap_or(Answer::OK);
        assert_eq!(a, n, "opener space {space}");
        (a, handle)
    };
    assert_eq!(
        both_opener(w, send, &n_send, APPLICATION).0,
        Answer::tag(INVALID)
    );
    assert_eq!(
        both_opener(w, receive, &n_receive, HANDSHAKE).0,
        Answer::tag(INVALID)
    );
    let (a, first) = both_opener(w, receive, &n_receive, APPLICATION);
    assert_eq!(a, Answer::OK);
    let (a, second) = both_opener(w, receive, &n_receive, APPLICATION);
    assert_eq!(a, Answer::OK);

    // A traffic import has no handshake space to retire (the native adapter's Invalid).
    assert_eq!(w.retire(send, HANDSHAKE), INVALID);

    // Released schedules leave issued resources working with their own keys.
    let (_, other) = w.import(TLS13, AES128_GCM, SEND, &[6; 32]);
    let (_, sealer) = w.sealer(other, APPLICATION, 0, 0);
    assert_eq!(w.release(SCHEDULE, other), OK);
    assert_eq!(w.release(SCHEDULE, receive), OK);
    let body = Packet {
        header: &[],
        extra: &[],
        body: b"after release",
    };
    let (a, sealed) = w.seal(sealer, 1, &body, 64);
    assert_eq!(a.tag, OK);
    let mut n_other = native_import(ImportUse::TrafficSend, &[6; 32]).unwrap();
    let mut n_sealer = native_sealer(&mut n_other, APPLICATION, 0, 0).unwrap();
    assert_eq!(n_sealer.seal(1, &body, 64).1, sealed);
    let (a, _) = w.seal(sealer, 2, &body, 64);
    assert_eq!(a.tag, OK);
    let (_, sealed) = w.seal(sealer, 3, &Packet { body: b"x", ..body }, 64);
    let wire = Packet {
        header: &[],
        extra: &[],
        body: &sealed,
    };
    assert_eq!(
        w.open(first, 0, 3, &wire, 64).0.tag,
        4,
        "another secret's opener refuses it"
    );

    // Dead and wrong-kind handles fault.
    assert_eq!(w.release(SCHEDULE, other), FAULT);
    assert_eq!(w.seal(first, 4, &body, 64).0.tag, FAULT);
    assert_eq!(w.open(sealer, 0, 4, &wire, 64).0.tag, FAULT);
    assert_eq!(w.sealer(receive, APPLICATION, 0, 0).0.tag, FAULT);
    for (kind, handle) in [
        (OPENER, first),
        (OPENER, second),
        (SEALER, sealer),
        (SCHEDULE, send),
    ] {
        assert_eq!(w.release(kind, handle), OK);
    }
}

/// Import refusal order and custody: refusals before issue leave the secret,
/// a consumed secret is zeroed whatever the outcome.
fn import_rules(w: &mut Wasm) {
    let secret = [0x11; 32];
    let (a, _) = w.import(TLS13, AES128_GCM, 7, &secret);
    assert_eq!(a.tag, DENIED | CUSTODY_RETURNED);
    assert_eq!(
        native_import(ImportUse::SrtpSend, &secret).err(),
        Some(ImportError::Denied)
    );
    assert_eq!(w.read(SECRET, 32), secret);
    // Only Tls13(Aes128Gcm) is provided; other known profiles refuse explicitly.
    for (profile, suite) in [(0, 0), (TLS13, 1), (TLS13, 2), (4, 0), (TLS13, 3)] {
        let (a, _) = w.import(profile, suite, SEND, &secret);
        assert_eq!(
            a.tag,
            INVALID | CUSTODY_RETURNED,
            "profile {profile} suite {suite}"
        );
        assert_eq!(w.read(SECRET, 32), secret);
    }
    let (a, _) = w.import(TLS13, AES128_GCM, SEND, &secret[..31]);
    assert_eq!(a.tag, INVALID);
    assert_eq!(
        native_import(ImportUse::TrafficSend, &secret[..31]).err(),
        Some(ImportError::Invalid)
    );
    assert_eq!(w.read(SECRET, 31), [0; 31], "a consumed secret is zeroed");
    let (a, schedule) = w.import(TLS13, AES128_GCM, RECEIVE, &secret);
    assert_eq!(a, Answer::OK);
    assert_eq!(w.read(SECRET, 32), [0; 32], "a consumed secret is zeroed");
    assert_eq!(w.release(SCHEDULE, schedule), OK);
}

/// Equal secret bytes imported twice issue two independent senders on both sides:
/// preventing duplicate senders is the issuer's job, not the provider's.
fn duplicates(w: &mut Wasm) {
    let secret = [0x22; 32];
    let body = Packet {
        header: &[1; 7],
        extra: &[],
        body: b"twice",
    };
    let mut first = pair(w, &secret, 0);
    let mut second = pair(w, &secret, 0);
    let (_, a) = first.seal(w, 1, &body, 64);
    let (_, b) = second.seal(w, 1, &body, 64);
    assert_eq!(a, b);
    first.release(w);
    second.release(w);
}

/// Fixed tables refuse with the native charge when full and reuse released slots.
fn capacity(w: &mut Wasm) {
    let secret = [0x33; 32];
    let mut schedules: Vec<_> = (0..TABLE)
        .map(|_| {
            let (a, h) = w.import(TLS13, AES128_GCM, SEND, &secret);
            assert_eq!(a, Answer::OK);
            h
        })
        .collect();
    let (a, _) = w.import(TLS13, AES128_GCM, SEND, &secret);
    assert_eq!(
        a,
        Answer {
            tag: CAPACITY | CUSTODY_RETURNED,
            value: 512,
            written: 0
        }
    );
    assert_eq!(w.read(SECRET, 32), secret);
    let sealers: Vec<_> = schedules
        .iter()
        .map(|&s| {
            let (a, h) = w.sealer(s, APPLICATION, 0, 0);
            assert_eq!(a, Answer::OK);
            h
        })
        .collect();
    let last = schedules.pop().unwrap();
    assert_eq!(w.release(SCHEDULE, last), OK);
    let (a, extra) = w.import(TLS13, AES128_GCM, SEND, &secret);
    assert_eq!(a, Answer::OK);
    assert_eq!(
        w.sealer(extra, APPLICATION, 0, 0).0,
        Answer {
            tag: CAPACITY,
            value: 1040,
            written: 0
        }
    );
    assert_eq!(w.release(SEALER, sealers[0]), OK);
    assert_eq!(w.sealer(extra, APPLICATION, 0, 0).0, Answer::OK);
    let (_, receive) = {
        assert_eq!(w.release(SCHEDULE, extra), OK);
        w.import(TLS13, AES128_GCM, RECEIVE, &secret)
    };
    for _ in 0..TABLE {
        assert_eq!(w.opener(receive, APPLICATION).0, Answer::OK);
    }
    assert_eq!(
        w.opener(receive, APPLICATION).0,
        Answer {
            tag: CAPACITY,
            value: 1024,
            written: 0
        }
    );
}

/// Two instances of one module share nothing: handles, counters and keys are per
/// instance.
fn isolation(a: &mut Wasm, b: &mut Wasm) {
    let secret = [0x44; 32];
    let body = Packet {
        header: &[],
        extra: &[],
        body: b"isolated",
    };
    let (_, schedule) = a.import(TLS13, AES128_GCM, SEND, &secret);
    let (_, sealer) = a.sealer(schedule, APPLICATION, 0, 0);
    assert_eq!(b.sealer(schedule, APPLICATION, 0, 0).0.tag, FAULT);
    assert_eq!(b.seal(sealer, 1, &body, 64).0.tag, FAULT);
    let (_, schedule_b) = b.import(TLS13, AES128_GCM, SEND, &secret);
    let (_, sealer_b) = b.sealer(schedule_b, APPLICATION, 0, 0);
    let (x, one) = a.seal(sealer, 1, &body, 64);
    let (y, two) = b.seal(sealer_b, 1, &body, 64);
    assert_eq!(
        (x.tag, y.tag),
        (OK, OK),
        "each instance has its own counter"
    );
    assert_eq!(one, two);
}

/// After every resource is released, linear memory below the scratch region
/// equals a fresh instance's except the issue counter: no secret, key, IV, hash
/// key, round keys or stack residue survive.
fn zeroization(w: &mut Wasm) {
    let fresh = w.snapshot();
    let mut p = pair(w, &[0x55; 32], 0);
    let header = [0x45, 1, 2, 3, 4, 5, 6];
    for seq in 0..4u64 {
        let plain = Packet {
            header: &header,
            extra: &[8; 9],
            body: &[seq as u8; 600],
        };
        let (_, sealed) = p.seal(w, seq, &plain, 616);
        let wire = Packet {
            header: &header,
            extra: &[8; 9],
            body: &sealed,
        };
        p.open(w, 0, seq, &wire, 600);
        let mut forged = sealed.clone();
        forged[0] ^= 1;
        p.open(
            w,
            0,
            seq,
            &Packet {
                body: &forged,
                ..wire
            },
            600,
        );
    }
    let live = diff(&fresh, &w.snapshot());
    assert!(
        live.len() > 400,
        "live keys show in memory ({} bytes)",
        live.len()
    );
    p.release(w);
    let end = w.memory.data_size(&w.store);
    w.write(SCRATCH, &vec![0; end - SCRATCH]);
    let left = diff(&fresh, &w.snapshot());
    assert!(
        left.iter().all(|&i| i / 4 == left[0] / 4),
        "bytes left after release: {left:?}"
    );
}

fn diff(a: &[u8], b: &[u8]) -> Vec<usize> {
    (0..SCRATCH).filter(|&i| a[i] != b[i]).collect()
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}
