use super::{Error, WIRE_BYTES, Workspace, build_wasm, installed, kit, prepare};
use hirsel_cli_args::{ComputeParityOption, Request};
use hirsel_core_contained::{
    compute_run::{Guest, HELD, Outcome as WasmOutcome, RETIRED},
    wasmtime::{Engine, Module, Trap},
};
use hirsel_core_driver::{
    Driver, Meter, NativeOptions, compute::Role, host::HOST_TARGET, installation::Flavour,
};
use hirsel_core_ids::{DefPath, hex};
use hirsel_pkg::package_lock::Mode;
use hirsel_test_runner::test_run::Runner;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Seek, Write},
    path::Path,
};

const BYTES: u64 = 32 * 1024 * 1024;
const STEPS: u64 = 20_000_000;
/// The two map keys each trace runs under on Wasm32.
const KEYS: [[u64; 2]; 2] = [
    [0x9e37_79b9_7f4a_7c15, 0x243f_6a88_85a3_08d3],
    [0xb7e1_5162_8aed_2a6b, 0x4528_21e6_38d0_1377],
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    export: String,
    input: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frames {
    open: Option<Input>,
    frames: Vec<Input>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Pair(Input),
    Trace(Frames),
}

struct Case {
    export: DefPath,
    input: Vec<u8>,
}

impl Case {
    fn new(export: DefPath, input: &str) -> Result<Self, Error> {
        if input.len() > 2 * WIRE_BYTES as usize {
            return Err(format!("{export}: input exceeds the {WIRE_BYTES}-byte wire limit").into());
        }
        let input =
            hex::decode(input).ok_or_else(|| format!("{export}: input must be hex bytes"))?;
        Ok(Self { export, input })
    }
}

/// One machine's run: the open, if the trace has one, then its frames. A
/// pair is a trace of one call.
struct Trace {
    open: Option<Case>,
    frames: Vec<Case>,
    pair: bool,
}

impl Trace {
    fn pair(case: Case) -> Self {
        Self {
            open: None,
            frames: vec![case],
            pair: true,
        }
    }

    fn cases(&self) -> impl Iterator<Item = &Case> {
        self.open.iter().chain(&self.frames)
    }

    /// The name of case `at` of input `number` in a report.
    fn label(&self, number: usize, at: usize) -> String {
        let export = &self.cases().nth(at).unwrap().export;
        if self.pair {
            format!("{export} input {number}")
        } else {
            let frame = at + usize::from(self.open.is_none());
            format!("{export} input {number} frame {frame}")
        }
    }
}

fn definition(input: &str) -> Result<DefPath, Error> {
    crate::definition_path::parse(input)
        .ok_or_else(|| crate::definition_path::refusal(input, []).into())
}

fn traces(options: Vec<ComputeParityOption>) -> Result<(Vec<Trace>, Option<String>), Error> {
    let mut exports = BTreeSet::new();
    let mut inputs = Vec::new();
    let mut file = None;
    let mut state = None;
    for option in options {
        match option {
            ComputeParityOption::ComputeExport(path) => {
                if !exports.insert(definition(&path)?) {
                    return Err(format!("duplicate compute export {path}").into());
                }
            }
            ComputeParityOption::ComputeInput(input) => inputs.push(input),
            ComputeParityOption::ComputeInputs(path) => file = Some(path),
            ComputeParityOption::ComputeState(path) => state = Some(path),
        }
    }
    if let Some(path) = file {
        if !inputs.is_empty() {
            return Err("compute parity accepts either --input or --inputs".into());
        }
        let entries: Vec<Entry> = serde_json::from_reader(fs::File::open(&path)?)
            .map_err(|error| format!("{path}: {error}"))?;
        let mut included = BTreeSet::new();
        let mut case = |Input { export, input }: Input| {
            let export = definition(&export)?;
            if !exports.is_empty() && !exports.contains(&export) {
                return Err(Error::from(format!(
                    "{path}: {export} is outside the selected exports"
                )));
            }
            included.insert(export.clone());
            Case::new(export, &input)
        };
        let mut traces = Vec::with_capacity(entries.len());
        for entry in entries {
            traces.push(match entry {
                Entry::Pair(input) => Trace::pair(case(input)?),
                Entry::Trace(Frames { open, frames }) => {
                    if open.is_none() && frames.is_empty() {
                        return Err(format!("{path}: expected at least one frame").into());
                    }
                    Trace {
                        open: open.map(&mut case).transpose()?,
                        frames: frames
                            .into_iter()
                            .map(&mut case)
                            .collect::<Result<_, _>>()?,
                        pair: false,
                    }
                }
            });
        }
        if let Some(missing) = exports.difference(&included).next() {
            return Err(format!("{path}: {missing} has no inputs").into());
        }
        if traces.is_empty() {
            return Err(format!("{path}: expected at least one compute input").into());
        }
        return Ok((traces, state));
    }
    if exports.is_empty() || inputs.is_empty() {
        return Err("compute parity requires --export and --input, or --inputs FILE".into());
    }
    let mut traces = Vec::new();
    for export in exports {
        for input in &inputs {
            traces.push(Trace::pair(Case::new(export.clone(), input)?));
        }
    }
    Ok((traces, state))
}

pub(in super::super) fn parity(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: Request<ComputeParityOption>,
) -> Result<i32, Error> {
    let (traces, state) = traces(request.options)?;
    let roots: Vec<_> = traces
        .iter()
        .flat_map(Trace::cases)
        .map(|case| case.export.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let dir = Path::new(request.positional.as_deref().unwrap_or("."));
    let installed = installed()?;
    let workspace = Workspace::discover(dir)?;
    let state = super::declared_state(state, workspace.as_ref())?;
    let (mut request, package, profile, pending_lock) =
        prepare(dir, workspace, None, None, None, Mode::UPDATE, false)?;
    request.capture_sources()?;
    let state = super::resolve_state(state, &request)?;
    if let Some((lock, workspace)) = pending_lock {
        lock.commit(&workspace)?;
    }
    let scratch = tempfile::tempdir()?;
    let target = HOST_TARGET.triple();
    let runtime = crate::toolchain::installed_runtime(&installed, target, Flavour::PLAIN)?;
    let link = crate::toolchain::installed_link(&installed, target)?;
    let mut options = NativeOptions::development(
        compiler,
        target.into(),
        runtime,
        link,
        scratch.path().join("compute"),
        request.store.clone(),
    );
    use hirsel_core_ids::launch::GrantKind;
    options.grant_mask = GrantKind::Stdin.bit() | GrantKind::Stdout.bit();
    let mut driver = Driver::new(compiler);
    let mut meter = Meter::new(false);
    let (descriptor, wasm) = build_wasm(
        &mut driver,
        request.clone(),
        &package,
        &roots,
        state.as_ref(),
        &kit(&installed)?,
        profile,
        &mut meter,
    )?;
    let (native, sources) = driver.compile_compute_native(
        request,
        &package,
        &descriptor.exports,
        state.as_ref(),
        &options,
        &mut meter,
    )?;
    let sites = SiteResolver::new(&wasm, &sources)?;
    let module = Module::new(&Engine::default(), &wasm)?;
    let entries: BTreeMap<_, _> = descriptor
        .exports
        .into_iter()
        .enumerate()
        .map(|(id, export)| (export.definition, (id as u32, export.role)))
        .collect();
    let mut failures = 0;
    let mut calls = 0;
    for (index, trace) in traces.iter().enumerate() {
        let number = index + 1;
        let frames: Vec<_> = trace
            .cases()
            .map(|case| (entries[&case.export], case.input.as_slice()))
            .collect();
        for (at, ((_, role), _)) in frames.iter().enumerate() {
            let opens = at == 0 && trace.open.is_some();
            let refusal = match role {
                Role::Open if opens => continue,
                Role::Open => "an open belongs in the trace's `open`",
                _ if opens => "expected an open export",
                Role::Call => continue,
                _ if trace.open.is_none() => "a step or view needs a trace with an `open`",
                _ => continue,
            };
            return Err(format!("{}: {refusal}", trace.label(number, at)).into());
        }
        let host = native_trace(&native.executable, &frames, &sites)
            .map_err(|error| format!("{} native: {error}", trace.label(number, 0)))?;
        // A frame that diverges under both keys is reported once.
        let mut reported = BTreeSet::new();
        for key in KEYS {
            let wasm = wasm_trace(&module, &frames, trace.open.is_some(), key, &sites)
                .map_err(|error| format!("{} Wasm32: {error}", trace.label(number, 0)))?;
            for (at, (host, wasm)) in host.iter().zip(&wasm).enumerate() {
                if let Some(difference) = difference(host, wasm)
                    && reported.insert(at)
                {
                    eprintln!("{}: {difference}", trace.label(number, at));
                    failures += 1;
                }
            }
        }
        calls += frames.len();
    }
    if failures == 0 {
        println!("{calls} calls agree on native and Wasm32");
    }
    Ok(i32::from(failures != 0))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CauseSite {
    None,
    At(String),
    Raw(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cause {
    kind: u32,
    site: CauseSite,
    a: u64,
    b: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CauseField {
    Site,
    A,
    #[allow(dead_code)]
    B,
}

#[derive(Clone, Copy, Debug)]
struct CauseExemption {
    kind: u32,
    field: CauseField,
    #[allow(dead_code)]
    reason: &'static str,
}

/// Fields an engine cannot produce by design for a specific trap kind.
/// Every non-exempt field of every cause is compared verbatim.
const CAUSE_EXEMPTIONS: &[CauseExemption] = &[
    CauseExemption {
        kind: 8, // OutOfTime
        field: CauseField::Site,
        reason: "native `bound steps` catches OutOfTime as Result[T, OutOfTime] without a Cause/Site; only Wasm32 hc_detail carries the failing site",
    },
    CauseExemption {
        kind: 8, // OutOfTime
        field: CauseField::A,
        reason: "native CauseKind::OutOfTime carries no payload; only Wasm32 DetailRecord.a carries current_steps->budget",
    },
];

fn field_exempt(kind: u32, field: CauseField) -> bool {
    CAUSE_EXEMPTIONS
        .iter()
        .any(|entry| entry.kind == kind && entry.field == field)
}

fn causes_match(native: &[Cause], wasm: &[Cause]) -> bool {
    native.len() == wasm.len()
        && native.iter().zip(wasm).all(|(n, w)| {
            n.kind == w.kind
                && (field_exempt(n.kind, CauseField::Site) || n.site == w.site)
                && (field_exempt(n.kind, CauseField::A) || n.a == w.a)
                && (field_exempt(n.kind, CauseField::B) || n.b == w.b)
        })
}

struct SiteResolver<'a> {
    sources: &'a hirsel_core_ir::source::SourceMap,
    starts: Vec<u64>,
    wasm_sites: Vec<CauseSite>,
}

impl<'a> SiteResolver<'a> {
    fn new(wasm: &[u8], sources: &'a hirsel_core_ir::source::SourceMap) -> Result<Self, Error> {
        let starts = sources.site_starts().map_err(Error::from)?;
        let positions = sources.positions();
        let wasm_sites = parse_compute_sites(wasm)?
            .into_iter()
            .map(|(def, offset)| {
                DefPath::from_full(&def)
                    .and_then(|path| positions.position(&path, offset))
                    .map_or_else(
                        || CauseSite::At(format!("{def}+{offset}")),
                        |(file, line, col)| CauseSite::At(format!("{}:{line}:{col}", file.path)),
                    )
            })
            .collect();
        Ok(Self {
            sources,
            starts,
            wasm_sites,
        })
    }

    fn wasm(&self, site: u32) -> CauseSite {
        if site == 0 {
            CauseSite::None
        } else if let Some(resolved) = self.wasm_sites.get(site as usize - 1) {
            resolved.clone()
        } else {
            CauseSite::Raw(u64::from(site))
        }
    }

    fn native(&self, site: u64) -> CauseSite {
        if site == 0 {
            return CauseSite::None;
        }
        let Some(row) = self
            .starts
            .partition_point(|&start| start <= site)
            .checked_sub(1)
        else {
            return CauseSite::Raw(site);
        };
        let offset = (site - self.starts[row]) as usize;
        let positions = self.sources.positions();
        match positions.file_position(row, offset) {
            Some((line, col)) => {
                CauseSite::At(format!("{}:{line}:{col}", self.sources.files[row].path))
            }
            None => CauseSite::Raw(site),
        }
    }
}

fn read_leb_u32(bytes: &mut &[u8]) -> Result<u32, Error> {
    let mut value = 0u32;
    let mut shift = 0u32;
    loop {
        let (&byte, tail) = bytes.split_first().ok_or("truncated Wasm section length")?;
        *bytes = tail;
        value |= u32::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift >= 35 {
            return Err("invalid Wasm LEB128".into());
        }
    }
}

fn parse_compute_sites(wasm: &[u8]) -> Result<Vec<(String, u32)>, Error> {
    #[derive(Deserialize)]
    struct Envelope {
        descriptor: DescriptorSites,
    }
    #[derive(Deserialize)]
    struct DescriptorSites {
        definitions: Vec<String>,
        sites: Vec<(usize, u32)>,
    }
    let mut rest = wasm
        .strip_prefix(b"\0asm\x01\0\0\0")
        .ok_or("invalid Wasm module header")?;
    while !rest.is_empty() {
        let (&id, tail) = rest.split_first().ok_or("truncated Wasm section")?;
        rest = tail;
        let size = read_leb_u32(&mut rest)? as usize;
        let (mut payload, tail) = rest
            .split_at_checked(size)
            .ok_or("truncated Wasm section payload")?;
        rest = tail;
        if id != 0 {
            continue;
        }
        let name_len = read_leb_u32(&mut payload)? as usize;
        let (name, body) = payload
            .split_at_checked(name_len)
            .ok_or("truncated Wasm custom section name")?;
        if name == b"hirsel.compute.v2" {
            let env: Envelope = serde_json::from_slice(body)?;
            return env
                .descriptor
                .sites
                .into_iter()
                .map(|(def_idx, offset)| {
                    let def = env
                        .descriptor
                        .definitions
                        .get(def_idx)
                        .ok_or("compute descriptor site references missing definition")?;
                    Ok((def.clone(), offset))
                })
                .collect();
        }
    }
    Err("missing hirsel.compute.v2 section".into())
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Value(Vec<u8>),
    Refusal(u32, u64),
    Trap(Vec<Cause>),
    WireLimit,
    /// The open gave no machine, so no frame ran.
    NoMachine,
    /// A step failed earlier in the trace.
    Retired,
    /// The state's charge exceeds the frame's credit.
    Held,
    HostMemory,
    /// An address formed through a null pointer stopped the run (FAIL-15).
    Null,
    EngineTrap(Trap),
    /// The instance stopped earlier in the trace.
    Stopped,
}

type Frame<'a> = ((u32, Role), &'a [u8]);

const TRAPS: &[&str] = &[
    "Overflow",
    "Bounds",
    "Division",
    "Unwrap",
    "Fail",
    "Cancelled",
    "Capacity",
    "OutOfTime",
    "Stack",
];

/// One instance runs the whole trace. The runtime says where the machine
/// rests after each frame; the frames after its end are not sent.
fn wasm_trace(
    module: &Module,
    frames: &[Frame<'_>],
    opens: bool,
    key: [u64; 2],
    sites: &SiteResolver<'_>,
) -> Result<Vec<Outcome>, Error> {
    let mut guest = Guest::new(module)?;
    let mut ended: Option<fn() -> Outcome> = None;
    let mut outcomes = Vec::with_capacity(frames.len());
    for (at, &((id, _), input)) in frames.iter().enumerate() {
        if let Some(end) = ended {
            outcomes.push(end());
            continue;
        }
        let outcome = guest.invoke(id, input, BYTES, STEPS, key)?;
        if matches!(
            outcome,
            WasmOutcome::HostMemory | WasmOutcome::Null | WasmOutcome::EngineTrap(_)
        ) {
            ended = Some(|| Outcome::Stopped);
        } else {
            let (phase, _) = guest.rest()?;
            if opens && at == 0 && phase != HELD {
                ended = Some(|| Outcome::NoMachine);
            } else if phase == RETIRED {
                ended = Some(|| Outcome::Retired);
            }
        }
        outcomes.push(match outcome {
            WasmOutcome::Returned(bytes) => Outcome::Value(bytes),
            WasmOutcome::Refused(error) => Outcome::Refusal(error.kind, error.a),
            WasmOutcome::Failed(causes) => Outcome::Trap(
                causes
                    .into_iter()
                    .map(|cause| Cause {
                        kind: cause.kind,
                        site: sites.wasm(cause.site),
                        a: cause.a,
                        b: cause.b,
                    })
                    .collect(),
            ),
            WasmOutcome::WireLimit => Outcome::WireLimit,
            WasmOutcome::Held(_) => Outcome::Held,
            WasmOutcome::HostMemory => Outcome::HostMemory,
            WasmOutcome::Null => Outcome::Null,
            WasmOutcome::EngineTrap(trap) => Outcome::EngineTrap(trap),
        });
    }
    Ok(outcomes)
}

fn word<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], Error> {
    let (word, tail) = rest
        .split_first_chunk()
        .ok_or("truncated native compute record")?;
    *rest = tail;
    Ok(*word)
}

/// Parse one stderr line emitted by native `format_cause_at`:
/// `Kind[(...)] at <site>[: detail]`.
fn parse_native_stderr_cause(line: &str) -> Option<Cause> {
    let name = line.split(|c: char| !c.is_ascii_alphabetic()).next()?;
    let kind = TRAPS.iter().position(|k| *k == name)? as u32 + 1;
    let rest = &line[name.len()..];
    let (a, b, after_head) = if kind == 7 {
        let inner = rest.strip_prefix("(requested: ")?;
        let (req, inner) = inner.split_once(", available: ")?;
        let (avail, after) = inner.split_once(')')?;
        (req.parse().ok()?, avail.parse().ok()?, after)
    } else if kind == 5 {
        // Fail("...") at <site>[: detail] — skip quoted string literal.
        let mut chars = rest.strip_prefix("(\"")?.char_indices();
        let mut escaped = false;
        let end = loop {
            let (i, ch) = chars.next()?;
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                break i;
            }
        };
        (0, 0, rest[2 + end + 1..].strip_prefix(')')?)
    } else {
        (0, 0, rest)
    };
    let site_part = after_head.strip_prefix(" at ")?;
    let site_str = site_part.split(": ").next().unwrap_or(site_part).trim();
    let site = if site_str == "0" {
        CauseSite::None
    } else {
        CauseSite::At(site_str.to_owned())
    };
    Some(Cause { kind, site, a, b })
}

/// One process runs the whole trace and writes a record per frame. A failed
/// open or step ends the process with the failure on stderr, a line per
/// cause, and leaves that frame and the later ones without a record.
fn native_trace(
    executable: &Path,
    frames: &[Frame<'_>],
    sites: &SiteResolver<'_>,
) -> Result<Vec<Outcome>, Error> {
    let mut input = tempfile::tempfile()?;
    for value in [u64::from(WIRE_BYTES), BYTES, STEPS] {
        input.write_all(&value.to_le_bytes())?;
    }
    for &((id, _), bytes) in frames {
        input.write_all(&id.to_le_bytes())?;
        input.write_all(&(bytes.len() as u64).to_le_bytes())?;
        input.write_all(bytes)?;
    }
    input.rewind()?;
    let output = Runner::Native
        .test_command(executable)?
        .stdin(input)
        .output()?;
    let stopped = || {
        Error::from(format!(
            "{}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ))
    };
    let mut rest = output.stdout.as_slice();
    let mut outcomes = Vec::with_capacity(frames.len());
    while outcomes.len() < frames.len() && !rest.is_empty() {
        let kind = u32::from_le_bytes(word(&mut rest)?);
        outcomes.push(match kind {
            0 => {
                let length = u64::from_le_bytes(word(&mut rest)?);
                let (body, tail) = usize::try_from(length)
                    .ok()
                    .and_then(|n| rest.split_at_checked(n))
                    .ok_or("truncated native compute result")?;
                rest = tail;
                Outcome::Value(body.to_vec())
            }
            2 => {
                let mut causes = Vec::new();
                loop {
                    match u32::from_le_bytes(word(&mut rest)?) {
                        0 => break Outcome::Trap(causes),
                        kind => {
                            let site = u64::from_le_bytes(word(&mut rest)?);
                            let a = u64::from_le_bytes(word(&mut rest)?);
                            let b = u64::from_le_bytes(word(&mut rest)?);
                            causes.push(Cause {
                                kind,
                                site: sites.native(site),
                                a,
                                b,
                            });
                        }
                    }
                }
            }
            5 => Outcome::WireLimit,
            16..=23 => Outcome::Refusal(kind, u64::from_le_bytes(word(&mut rest)?)),
            64 => Outcome::NoMachine,
            65 => Outcome::Retired,
            _ => return Err(format!("invalid native compute outcome {kind}").into()),
        });
    }
    if !rest.is_empty() {
        return Err("trailing native compute output".into());
    }
    // FAIL-15/PROG-3: a run stop ends the process with status 102, naming
    // itself; the instance runs no later frame.
    if output.status.code() == Some(102) && outcomes.len() < frames.len() {
        if output.stderr.trim_ascii_end() != b"run stop: Null" {
            return Err(stopped());
        }
        outcomes.push(Outcome::Null);
        outcomes.resize_with(frames.len(), || Outcome::Stopped);
        return Ok(outcomes);
    }
    if outcomes.len() == frames.len() {
        return if output.status.success() {
            Ok(outcomes)
        } else {
            Err(stopped())
        };
    }
    let after: fn() -> Outcome = match frames[outcomes.len()].0.1 {
        Role::Open => || Outcome::NoMachine,
        Role::Step => || Outcome::Retired,
        _ => return Err(stopped()),
    };
    if output.status.code() != Some(101) {
        return Err(stopped());
    }
    let causes = String::from_utf8_lossy(&output.stderr)
        .lines()
        .map(parse_native_stderr_cause)
        .collect::<Option<Vec<_>>>()
        .filter(|causes| !causes.is_empty())
        .ok_or_else(stopped)?;
    outcomes.push(Outcome::Trap(causes));
    outcomes.resize_with(frames.len(), after);
    Ok(outcomes)
}

fn difference(native: &Outcome, wasm: &Outcome) -> Option<String> {
    if let (Outcome::Value(native), Outcome::Value(wasm)) = (native, wasm) {
        if let Some(at) = native.iter().zip(wasm).position(|(a, b)| a != b) {
            return Some(format!(
                "result byte {at} differs (native {:02x}, Wasm32 {:02x})",
                native[at], wasm[at],
            ));
        }
        return (native.len() != wasm.len()).then(|| {
            format!(
                "result length differs at byte {} (native {}, Wasm32 {})",
                native.len().min(wasm.len()),
                native.len(),
                wasm.len(),
            )
        });
    }
    if let (Outcome::Trap(native_causes), Outcome::Trap(wasm_causes)) = (native, wasm) {
        return (!causes_match(native_causes, wasm_causes)).then(|| {
            format!(
                "outcome differs (native {}, Wasm32 {})",
                describe(native),
                describe(wasm),
            )
        });
    }
    (native != wasm).then(|| {
        format!(
            "outcome differs (native {}, Wasm32 {})",
            describe(native),
            describe(wasm),
        )
    })
}

fn describe_cause(cause: &Cause) -> String {
    let name = TRAPS
        .get(cause.kind.wrapping_sub(1) as usize)
        .copied()
        .unwrap_or("Unknown");
    let site = match &cause.site {
        CauseSite::None => "0".to_owned(),
        CauseSite::At(s) => s.clone(),
        CauseSite::Raw(w) => format!("raw:{w}"),
    };
    format!("{name}@{site}(a={}, b={})", cause.a, cause.b)
}

fn describe(outcome: &Outcome) -> String {
    const REFUSALS: &[&str] = &[
        "Truncated",
        "Invalid",
        "Utf8",
        "Duplicate",
        "Trailing",
        "Schema",
        "Value",
        "CountOverflow",
    ];
    match outcome {
        Outcome::Value(bytes) => format!("value ({} bytes)", bytes.len()),
        Outcome::Refusal(kind, at) => {
            format!("refusal {} at byte {at}", REFUSALS[(*kind - 16) as usize])
        }
        Outcome::Trap(causes) => format!(
            "trap [{}]",
            causes
                .iter()
                .map(describe_cause)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Outcome::WireLimit => "refusal WireLimit".into(),
        Outcome::NoMachine => "NoMachine".into(),
        Outcome::Retired => "Retired".into(),
        Outcome::Held => "Held".into(),
        Outcome::Stopped => "instance stopped".into(),
        Outcome::HostMemory => "stop HostMemory".into(),
        Outcome::Null => "stop Null".into(),
        Outcome::EngineTrap(trap) => format!("engine trap {trap}"),
    }
}
