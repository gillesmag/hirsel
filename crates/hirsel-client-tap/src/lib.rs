//! The Tap build product. It has a body only when the kernel is compiled with
//! `--cfg hirsel_tap` (CAP-9): that build adds one hook to the driver, and this crate records
//! each kernel step through it.
#![cfg(hirsel_tap)]
use hirsel_client::codec::{decode, encode};
use hirsel_client::frame::Driver;
use hirsel_client::protocol::{
    CLIENT_CONTRACT_DIGEST, Completion, DriverRequest, EndReason, Fate, Frame, Group, HostCommand,
    Publication, PullResult, Row, SUBPROTOCOL, StepEffect, StepInput, StepOutput, Want,
};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub const TAP_RECORDING_FORMAT: &str = "hirsel.tap.v1";
pub const TAP_REPRO_FORMAT: &str = "hirsel.repro.v1";

/// `Payload` records codec bytes of step inputs and outputs. Only the host that makes the
/// recorder can choose it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TapCapture {
    Metadata,
    Payload,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TapImage {
    pub value: String,
    pub rows: BTreeMap<String, String>,
}

/// The client projection: what the session has published, by handle, and the intents still
/// pending.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TapProjection {
    pub version: Option<u64>,
    pub images: BTreeMap<u32, TapImage>,
    pub pending: Vec<String>,
    pub ended: Option<String>,
}

impl TapProjection {
    /// Applies one published unit. CLIENT-SPEC section 2: Complete replaces from empty, Delta
    /// edits, Gap and Ended drop.
    pub fn fold(&mut self, unit: &Publication) {
        let fates: &[Fate] = match unit {
            Publication::Room(_) | Publication::Latest(..) => return,
            Publication::Batch(batch) => {
                if batch.version.is_some() {
                    self.version = batch.version;
                }
                for group in &batch.groups {
                    match group {
                        Group::Complete(handle, value, rows) => {
                            let image = self.images.entry(*handle).or_default();
                            *image = TapImage {
                                value: hex(value),
                                rows: BTreeMap::new(),
                            };
                            edit(image, rows);
                        }
                        Group::Delta(handle, value, rows, _) => {
                            let Some(image) = self.images.get_mut(handle) else {
                                continue;
                            };
                            if let Some(value) = value {
                                image.value = hex(value);
                            }
                            edit(image, rows);
                        }
                    }
                }
                &batch.fates
            }
            Publication::Gap(gap) => {
                for handle in &gap.handles {
                    self.images.remove(handle);
                }
                &gap.fates
            }
            Publication::Ended(end) => {
                if let EndReason::Subscription(handle, _) = &end.reason {
                    self.images.remove(handle);
                } else {
                    self.images.clear();
                    self.ended = Some(label(end.reason.case()));
                }
                &end.fates
            }
        };
        self.pending
            .retain(|intent| !fates.iter().any(|fate| hex(&fate.intent) == *intent));
    }
}

fn edit(image: &mut TapImage, rows: &[Row]) {
    for row in rows {
        let name = format!("{}:{}", row.slot, hex(&row.key));
        match &row.value {
            Some(value) => drop(image.rows.insert(name, hex(value))),
            None => drop(image.rows.remove(&name)),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TapEntry {
    pub sequence: u64,
    /// Milliseconds since the Unix epoch.
    pub at: u64,
    /// The step input, as `tag.variant`.
    pub input: String,
    /// The intent a Call names.
    pub intent: Option<String>,
    /// Each effect as `operation:request`.
    pub effects: Vec<String>,
    /// The published unit's tag, when the step returned a page.
    pub page: Option<String>,
    pub refused: bool,
    /// Hex of the `StepInput` and `StepOutput` codec bytes. Present only at payload capture.
    pub payload_input: Option<String>,
    pub payload_output: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TapRange {
    pub from: u64,
    pub to: u64,
    /// `Evicted`, `Unencodable`, `MissingStart`, `CaptureLevel` or `Malformed`.
    pub reason: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TapRedaction {
    pub sequence: u64,
    /// `Hello.credential` or `Completed.Credential`.
    pub field: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TapRecording {
    pub format: &'static str,
    pub contract: Option<&'static str>,
    pub subprotocol: &'static str,
    /// The scope label the host gave, and the principal the Place bound.
    pub scope: String,
    pub principal: Option<String>,
    pub capture: TapCapture,
    /// The projection after every entry below `checkpoint_sequence`. Absent at metadata
    /// capture.
    pub checkpoint_sequence: u64,
    pub checkpoint: Option<TapProjection>,
    /// The next sequence number the recorder would assign.
    pub next: u64,
    pub entries: Vec<TapEntry>,
    pub redactions: Vec<TapRedaction>,
    pub lost: Vec<TapRange>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TapProjectionVerdict {
    Complete(TapProjection),
    /// A timeline with explicit holes.
    Partial {
        holes: Vec<TapRange>,
        timeline: Vec<String>,
    },
}

fn timeline<'a>(entries: impl Iterator<Item = &'a TapEntry>) -> Vec<String> {
    entries
        .map(|entry| format!("{} {}", entry.sequence, entry.input))
        .collect()
}

/// Grade 1. Folds the checkpoint and every recorded page into a projection, or names what is
/// missing.
pub fn tap_replay(recording: &TapRecording) -> TapProjectionVerdict {
    let mut holes = Vec::new();
    let first = recording
        .entries
        .first()
        .map_or(recording.next, |e| e.sequence);
    if recording.capture != TapCapture::Payload || recording.checkpoint.is_none() {
        holes.push(TapRange {
            from: 0,
            to: recording.next.saturating_sub(1),
            reason: "CaptureLevel",
        });
    } else if recording.checkpoint_sequence != first {
        holes.push(TapRange {
            from: recording.checkpoint_sequence,
            to: first.saturating_sub(1),
            reason: "MissingStart",
        });
    }
    holes.extend(recording.lost.iter().cloned());
    let mut projection = recording.checkpoint.clone().unwrap_or_default();
    if holes.is_empty() {
        for (expected, entry) in (first..).zip(&recording.entries) {
            let output = entry
                .payload_output
                .as_deref()
                .filter(|_| entry.sequence == expected)
                .and_then(unhex)
                .and_then(|bytes| decode::<StepOutput>(&bytes).ok());
            let Some(output) = output else {
                holes.push(TapRange {
                    from: entry.sequence,
                    to: entry.sequence,
                    reason: "Malformed",
                });
                break;
            };
            if let Some(intent) = entry.intent.as_ref().filter(|_| !entry.refused) {
                if entry.input == "host.call" {
                    projection.pending.push(intent.clone());
                }
            }
            if let Some(PullResult::Page(page)) = &output.pull {
                projection.fold(&page.unit);
            }
        }
    }
    if holes.is_empty() {
        return TapProjectionVerdict::Complete(projection);
    }
    TapProjectionVerdict::Partial {
        holes,
        timeline: timeline(recording.entries.iter()),
    }
}

/// Grade 2 evidence: the scenario verdict of a `sim.world` run of this capture over a
/// starting Store fixture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TapWorldEvidence {
    pub fixture: String,
    pub driver: String,
    pub verdict: String,
    /// False labels a scenario whose concurrent writers were not recorded.
    pub concurrent_writers_recorded: bool,
}

/// Grade 3 evidence: an operator-sealed serving tape and the verdict of its own replay.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TapServingEvidence {
    pub tape: String,
    pub verdict: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TapRepro {
    pub format: &'static str,
    /// The highest grade the attached evidence establishes. 0 is a partial timeline.
    pub grade: u8,
    pub recording: TapRecording,
    pub projection: TapProjectionVerdict,
    /// Present only when established. A client capture never produces either.
    pub world: Option<TapWorldEvidence>,
    pub serving: Option<TapServingEvidence>,
}

pub fn tap_export_repro(
    recording: TapRecording,
    world: Option<TapWorldEvidence>,
    serving: Option<TapServingEvidence>,
) -> TapRepro {
    let projection = tap_replay(&recording);
    let whole = matches!(projection, TapProjectionVerdict::Complete(_));
    let world = world.filter(|w| {
        whole && !w.fixture.is_empty() && !w.driver.is_empty() && !w.verdict.is_empty()
    });
    let serving = serving.filter(|s| !s.tape.is_empty() && !s.verdict.is_empty());
    let grade = match (&serving, &world) {
        (Some(_), _) => 3,
        (None, Some(_)) => 2,
        (None, None) => u8::from(whole),
    };
    TapRepro {
        format: TAP_REPRO_FORMAT,
        grade,
        recording,
        projection,
        world,
        serving,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObserveField {
    State,
    Timeline,
    Pending,
    Arguments,
    Images,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObserveDenial {
    PrivateEntry,
    PrivateField,
    Credential,
    StorageArguments,
    CaptureEscalation,
    Mutation,
}

/// What a local reader may ask. Every case past `Image` is denied whatever the grant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObserveQuery {
    State,
    /// Entries after this sequence, or every entry.
    Timeline(Option<u64>),
    Pending {
        arguments: bool,
    },
    Image(u32),
    Recording,
    Credential,
    Storage,
    Capture(TapCapture),
    Command(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservedIntent {
    pub intent: String,
    pub entry: String,
    pub arguments: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObserveAnswer {
    State { next: u64 },
    Timeline(Vec<String>, Vec<TapRange>),
    Pending(Vec<ObservedIntent>, usize),
    Image(Option<u64>, Option<TapImage>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObserveResult {
    Ok(ObserveAnswer),
    Denied(ObserveDenial),
}

/// Observe reads and nothing else: it holds no session, command or credential, so it has no
/// way to call.
pub struct Observe {
    recorder: Arc<Mutex<Recorder>>,
    allowed: Vec<String>,
    fields: Vec<ObserveField>,
}

impl Observe {
    /// The whole tool surface a local server may list for this handle.
    pub const TOOLS: [&'static str; 1] = ["read"];

    pub fn read(&self, query: &ObserveQuery) -> ObserveResult {
        let recorder = self.recorder.lock().unwrap();
        let has = |field| self.fields.contains(&field);
        let denied = ObserveResult::Denied;
        match query {
            ObserveQuery::Credential => denied(ObserveDenial::Credential),
            ObserveQuery::Storage => denied(ObserveDenial::StorageArguments),
            ObserveQuery::Recording => denied(ObserveDenial::PrivateField),
            ObserveQuery::Capture(_) => denied(ObserveDenial::CaptureEscalation),
            ObserveQuery::Command(_) => denied(ObserveDenial::Mutation),
            ObserveQuery::State if !has(ObserveField::State) => denied(ObserveDenial::PrivateField),
            ObserveQuery::State => ObserveResult::Ok(ObserveAnswer::State {
                next: recorder.next,
            }),
            ObserveQuery::Timeline(_) if !has(ObserveField::Timeline) => {
                denied(ObserveDenial::PrivateField)
            }
            ObserveQuery::Timeline(after) => {
                let later = recorder
                    .entries
                    .iter()
                    .filter(|entry| after.is_none_or(|after| entry.sequence > after));
                ObserveResult::Ok(ObserveAnswer::Timeline(
                    timeline(later),
                    recorder.lost.clone(),
                ))
            }
            ObserveQuery::Pending { arguments } => {
                if !has(ObserveField::Pending) || *arguments && !has(ObserveField::Arguments) {
                    return denied(ObserveDenial::PrivateField);
                }
                if *arguments && recorder.capture != TapCapture::Payload {
                    return denied(ObserveDenial::CaptureEscalation);
                }
                let visible: Vec<_> = recorder
                    .intents
                    .iter()
                    .filter(|intent| self.allowed.contains(&intent.entry))
                    .map(|intent| ObservedIntent {
                        arguments: intent.arguments.clone().filter(|_| *arguments),
                        ..intent.clone()
                    })
                    .collect();
                let withheld = recorder.intents.len() - visible.len();
                ObserveResult::Ok(ObserveAnswer::Pending(visible, withheld))
            }
            ObserveQuery::Image(handle) => {
                if !has(ObserveField::Images) {
                    return denied(ObserveDenial::PrivateField);
                }
                let granted = recorder
                    .handles
                    .get(handle)
                    .is_some_and(|entry| self.allowed.contains(entry));
                if !granted {
                    return denied(ObserveDenial::PrivateEntry);
                }
                if recorder.capture != TapCapture::Payload {
                    return denied(ObserveDenial::CaptureEscalation);
                }
                ObserveResult::Ok(ObserveAnswer::Image(
                    recorder.current.version,
                    recorder.current.images.get(handle).cloned(),
                ))
            }
        }
    }
}

struct Recorder {
    capture: TapCapture,
    ring: usize,
    scope: String,
    entries: VecDeque<TapEntry>,
    /// What each kept entry adds to a projection: its page and the intent it queued.
    folds: VecDeque<(Option<Publication>, Option<String>)>,
    checkpoint_sequence: u64,
    checkpoint: Option<TapProjection>,
    current: TapProjection,
    lost: Vec<TapRange>,
    redactions: Vec<TapRedaction>,
    intents: Vec<ObservedIntent>,
    handles: BTreeMap<u32, String>,
    principal: Option<String>,
    next: u64,
}

/// The recorder behind one tapped session. The host that made it holds the only reference.
pub struct TapRecorder {
    recorder: Arc<Mutex<Recorder>>,
}

impl TapRecorder {
    pub fn new(scope: &str, capture: TapCapture, ring: usize) -> Self {
        assert!(ring > 0, "Tap ring must be positive");
        let recorder = Recorder {
            capture,
            ring,
            scope: scope.to_owned(),
            entries: VecDeque::new(),
            folds: VecDeque::new(),
            checkpoint_sequence: 0,
            checkpoint: (capture == TapCapture::Payload).then(TapProjection::default),
            current: TapProjection::default(),
            lost: Vec::new(),
            redactions: Vec::new(),
            intents: Vec::new(),
            handles: BTreeMap::new(),
            principal: None,
            next: 0,
        };
        Self {
            recorder: Arc::new(Mutex::new(recorder)),
        }
    }

    pub fn capture(&self) -> TapCapture {
        self.recorder.lock().unwrap().capture
    }

    /// Records every later kernel step of `driver`. Attach before Open.
    pub fn attach(&self, driver: &mut Driver) {
        let recorder = self.recorder.clone();
        driver.install_tap(Box::new(move |input, output| {
            recorder.lock().unwrap().record(input, output);
        }));
    }

    /// A copy of the recording.
    pub fn recording(&self) -> TapRecording {
        let recorder = self.recorder.lock().unwrap();
        TapRecording {
            format: TAP_RECORDING_FORMAT,
            contract: CLIENT_CONTRACT_DIGEST,
            subprotocol: SUBPROTOCOL,
            scope: recorder.scope.clone(),
            principal: recorder.principal.clone(),
            capture: recorder.capture,
            checkpoint_sequence: recorder.checkpoint_sequence,
            checkpoint: recorder.checkpoint.clone(),
            next: recorder.next,
            entries: recorder.entries.iter().cloned().collect(),
            redactions: recorder.redactions.clone(),
            lost: recorder.lost.clone(),
        }
    }

    pub fn export_repro(
        &self,
        world: Option<TapWorldEvidence>,
        serving: Option<TapServingEvidence>,
    ) -> TapRepro {
        tap_export_repro(self.recording(), world, serving)
    }

    /// A read-only handle for a local reader, limited to these entries and fields. The grant
    /// never widens.
    pub fn observe(&self, entries: &[Want], fields: &[ObserveField]) -> Observe {
        Observe {
            recorder: self.recorder.clone(),
            allowed: entries.iter().map(|want| hex(&want.identity)).collect(),
            fields: fields.to_vec(),
        }
    }
}

impl Recorder {
    fn record(&mut self, input: &StepInput, output: &StepOutput) {
        let sequence = self.next;
        self.next += 1;
        let at = SystemTime::now().duration_since(UNIX_EPOCH);
        let mut entry = TapEntry {
            sequence,
            at: at.map_or(0, |at| at.as_millis() as u64),
            input: input_label(input),
            intent: None,
            effects: output.effects.iter().map(effect_label).collect(),
            page: None,
            refused: output.refusal.is_some(),
            payload_input: None,
            payload_output: None,
        };
        let mut call = None;
        match input {
            StepInput::Host(HostCommand::Call(id, want, argument, _, _)) => {
                entry.intent = Some(hex(id));
                if output.refusal.is_none() {
                    call = Some(hex(id));
                    self.intents.push(ObservedIntent {
                        intent: hex(id),
                        entry: hex(&want.identity),
                        arguments: (self.capture == TapCapture::Payload).then(|| hex(argument)),
                    });
                }
            }
            StepInput::Host(HostCommand::Subscribe(handle, want, _)) => {
                if output.refusal.is_none() {
                    self.handles.insert(*handle, hex(&want.identity));
                }
            }
            StepInput::Received(_, Frame::Welcome(caller, ..)) => {
                self.principal = Some(hex(&caller.subject));
            }
            _ => {}
        }
        let mut unit = None;
        if let Some(PullResult::Page(page)) = &output.pull {
            entry.page = Some(label(page.unit.case()));
            unit = Some(page.unit.clone());
        }
        let mut kept = true;
        if self.capture == TapCapture::Payload {
            match self.encode(sequence, input, output) {
                Some((typed, shown)) => {
                    entry.payload_input = Some(typed);
                    entry.payload_output = Some(shown);
                }
                None => {
                    self.lose(sequence, "Unencodable");
                    kept = false;
                }
            }
        }
        if kept {
            self.current.pending.extend(call.clone());
            if let Some(unit) = &unit {
                self.current.fold(unit);
                let pending = &self.current.pending;
                self.intents
                    .retain(|intent| pending.contains(&intent.intent));
            }
        }
        self.entries.push_back(entry);
        self.folds
            .push_back(if kept { (unit, call) } else { (None, None) });
        while self.entries.len() > self.ring {
            self.evict();
        }
    }

    /// The step's codec bytes as hex, without the credential.
    fn encode(
        &mut self,
        sequence: u64,
        input: &StepInput,
        output: &StepOutput,
    ) -> Option<(String, String)> {
        let mut shown = output.clone();
        for effect in &mut shown.effects {
            if let DriverRequest::Send(Frame::Hello(credential @ Some(_), ..)) = &mut effect.request
            {
                *credential = None;
                self.redactions.push(TapRedaction {
                    sequence,
                    field: "Hello.credential",
                });
            }
        }
        let redacted;
        let mut typed = input;
        if let StepInput::Completed(operation, Completion::Credential(Some(_))) = input {
            self.redactions.push(TapRedaction {
                sequence,
                field: "Completed.Credential",
            });
            redacted = StepInput::Completed(*operation, Completion::Credential(None));
            typed = &redacted;
        }
        Some((hex(&encode(typed).ok()?), hex(&encode(&shown).ok()?)))
    }

    fn lose(&mut self, sequence: u64, reason: &'static str) {
        match self.lost.last_mut() {
            Some(last) if last.reason == reason && last.to + 1 == sequence => last.to = sequence,
            _ => self.lost.push(TapRange {
                from: sequence,
                to: sequence,
                reason,
            }),
        }
    }

    fn evict(&mut self) {
        let (Some(entry), Some((unit, call))) = (self.entries.pop_front(), self.folds.pop_front())
        else {
            return;
        };
        match &mut self.checkpoint {
            Some(checkpoint) => {
                checkpoint.pending.extend(call);
                if let Some(unit) = &unit {
                    checkpoint.fold(unit);
                }
            }
            None => self.lose(entry.sequence, "Evicted"),
        }
        self.checkpoint_sequence = entry.sequence + 1;
        self.redactions.retain(|r| r.sequence > entry.sequence);
    }
}

/// A case name in the recording's spelling. A payload never reaches a label.
fn label(case: &str) -> String {
    let mut text = case.to_owned();
    text[..1].make_ascii_lowercase();
    text
}

fn input_label(input: &StepInput) -> String {
    let inner = match input {
        StepInput::Host(command) => command.case(),
        StepInput::Received(_, frame) => frame.case(),
        StepInput::Completed(_, completion) => completion.case(),
        _ => return label(input.case()),
    };
    format!("{}.{}", label(input.case()), label(inner))
}

fn effect_label(effect: &StepEffect) -> String {
    match &effect.request {
        DriverRequest::Send(frame) => format!("{}:send.{}", effect.operation, label(frame.case())),
        request => format!("{}:{}", effect.operation, label(request.case())),
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}
