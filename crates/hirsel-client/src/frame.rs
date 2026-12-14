//! The frame adapter: a driver a host calls once per frame. It performs the step's effects
//! over a transport and never blocks, so a render loop can own the session.
use crate::bindings::PlaceConfiguration;
use crate::codec::{Wire, Writer, decode};
use crate::kernel::{ClientState, INITIAL_BACKOFF_MS, STABLE_MS, next_backoff};
use crate::live::{Address, DialError, Read, Transport, WebSocket};
use crate::protocol::{
    Budget, Completion, DriverRequest, EndReason, Frame, HostCommand, PullResult, StepEffect,
    StepInput, StepOutput,
};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, sync_channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Dialed = Result<Box<dyn Transport>, DialError>;
/// Runs on its own thread, may block, and presents the given credential in the upgrade request.
pub type Dial = Arc<dyn Fn(Option<&[u8]>) -> Dialed + Send + Sync>;

enum Link {
    Down,
    Dialing(u64, Receiver<Dialed>),
    Up(u64, Box<dyn Transport>, Instant),
}

pub struct Driver {
    state: ClientState,
    dial: Dial,
    credential: Option<Vec<u8>>,
    link: Link,
    work: VecDeque<StepEffect>,
    encoded: Vec<u8>,
    started: Instant,
    /// The delay before the next dial, when this driver dials again by itself.
    backoff: Option<u64>,
    retry: Option<Instant>,
    /// The `WaitUntil` operations not yet due, each with its instant.
    timers: Vec<(u64, Instant)>,
    dial_error: Option<DialError>,
    #[cfg(hirsel_tap)]
    tap: Option<Box<dyn FnMut(&StepInput, &StepOutput) + Send>>,
}

impl Driver {
    pub fn new(place: PlaceConfiguration, nonce: u64, dial: Dial) -> Self {
        Self {
            state: ClientState::new(place, nonce),
            dial,
            credential: None,
            link: Link::Down,
            work: VecDeque::with_capacity(16),
            encoded: Vec::new(),
            started: Instant::now(),
            backoff: None,
            retry: None,
            timers: Vec::new(),
            dial_error: None,
            #[cfg(hirsel_tap)]
            tap: None,
        }
    }

    /// A session over `ws://`. Each dial gives up after `patience`.
    pub fn websocket(
        place: PlaceConfiguration,
        address: Address,
        patience: Duration,
    ) -> std::io::Result<Self> {
        let nonce = u64::from_le_bytes(crate::live::random()?);
        Ok(Self::new(
            place,
            nonce,
            Arc::new(move |credential| {
                let socket =
                    WebSocket::connect(&address, credential, Instant::now() + patience, 262_144)?;
                Ok(Box::new(socket) as Box<dyn Transport>)
            }),
        ))
    }

    /// The credential every upgrade request carries, as `Authorization: Bearer`.
    pub fn credential(mut self, credential: Option<Vec<u8>>) -> Self {
        self.credential = credential;
        self
    }

    /// Dials again after a loss, doubling the delay until a connection stays up.
    pub fn reconnecting(mut self) -> Self {
        self.backoff = Some(INITIAL_BACKOFF_MS);
        self
    }

    pub fn state(&self) -> &ClientState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut ClientState {
        &mut self.state
    }

    pub fn dial_error(&self) -> Option<&DialError> {
        self.dial_error.as_ref()
    }

    /// The Tap product's only way in. A plain build has neither this method nor the field.
    #[cfg(hirsel_tap)]
    pub fn install_tap(&mut self, hook: Box<dyn FnMut(&StepInput, &StepOutput) + Send>) {
        self.tap = Some(hook);
    }

    /// Gives the session a command other than Pull.
    pub fn submit(&mut self, command: HostCommand) -> Result<(), EndReason> {
        let refusal = self.drive(StepInput::Host(command), 0, true).refusal;
        refusal.map_or(Ok(()), Err)
    }

    /// One frame's work: takes what the connection has, without blocking, and pulls one unit.
    pub fn frame(&mut self, budget: &Budget) -> PullResult {
        self.poll();
        let output = self.drive(StepInput::Host(HostCommand::Pull(budget.clone())), 0, true);
        output.pull.unwrap_or(PullResult::Empty)
    }

    pub fn release(&mut self, page: u64) {
        self.drive(StepInput::Host(HostCommand::Release(page)), 0, true);
    }

    /// `frame`, waiting until a unit arrives, the session ends or `deadline` passes.
    pub fn next(&mut self, budget: &Budget, deadline: Instant) -> PullResult {
        loop {
            let result = self.frame(budget);
            if result != PullResult::Empty || self.state.is_ended() || deadline <= Instant::now() {
                return result;
            }
            if matches!(self.link, Link::Down) && self.retry.is_none() && self.timers.is_empty() {
                return result;
            }
            self.wait(deadline);
        }
    }

    /// Blocks until the connection may have something new, or until `deadline`.
    pub fn wait(&mut self, deadline: Instant) {
        let timer = self.timers.iter().map(|(_, at)| *at).min();
        let until = [self.retry, timer]
            .into_iter()
            .flatten()
            .fold(deadline, Instant::min);
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        match &mut self.link {
            Link::Down if self.retry.is_some() || timer.is_some() => std::thread::sleep(left),
            Link::Down => {}
            Link::Dialing(_, arriving) => match arriving.recv_timeout(left) {
                Ok(dialed) => self.dialed(dialed),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.dialed(Err(DialError {
                        code: 1006,
                        reason: "the dial ended without an answer".into(),
                    }));
                }
            },
            Link::Up(_, transport, _) => {
                if self.state.can_receive() {
                    transport.wait(left);
                }
            }
        }
    }

    fn poll(&mut self) {
        let now = Instant::now();
        while let Some(at) = self.timers.iter().position(|(_, due)| *due <= now) {
            let (operation, _) = self.timers.swap_remove(at);
            self.drive(StepInput::Completed(operation, Completion::Done), 0, true);
        }
        if self.retry.is_some_and(|retry| retry <= Instant::now()) {
            self.retry = None;
            self.drive(StepInput::Host(HostCommand::Reconnect), 0, true);
        }
        if let Link::Dialing(_, arriving) = &self.link {
            match arriving.try_recv() {
                Ok(dialed) => self.dialed(dialed),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.dialed(Err(DialError {
                    code: 1006,
                    reason: "the dial ended without an answer".into(),
                })),
            }
        }
        while self.state.can_receive() {
            let limit = self.state.receive_limit();
            let Link::Up(attempt, transport, _) = &mut self.link else {
                break;
            };
            let attempt = *attempt;
            match transport.read(limit) {
                Read::Idle => break,
                Read::Message => {
                    let bytes = transport.message();
                    let (decoded, size) = (decode::<Frame>(bytes), bytes.len());
                    match decoded {
                        Ok(frame) => {
                            drop(self.drive(StepInput::Received(attempt, frame), size, true))
                        }
                        Err(_) => self.lost(1007, false),
                    }
                }
                Read::Closed(code, from_peer) => self.lost(code, from_peer),
            }
        }
    }

    fn dialed(&mut self, dialed: Dialed) {
        let Link::Dialing(attempt, _) = self.link else {
            return;
        };
        match dialed {
            Ok(transport) => {
                self.dial_error = None;
                self.link = Link::Up(attempt, transport, Instant::now());
                let done = StepInput::Completed(attempt, Completion::Done);
                self.drive(done, 0, true);
            }
            Err(error) => {
                let code = error.code;
                self.dial_error = Some(error);
                self.lost(code, false);
            }
        }
    }

    fn lost(&mut self, code: u32, from_peer: bool) {
        let attempt = match std::mem::replace(&mut self.link, Link::Down) {
            Link::Down => return,
            Link::Dialing(attempt, _) => attempt,
            Link::Up(attempt, mut transport, since) => {
                transport.close();
                if since.elapsed() >= Duration::from_millis(STABLE_MS) {
                    self.backoff = self.backoff.map(|_| INITIAL_BACKOFF_MS);
                }
                attempt
            }
        };
        self.drive(StepInput::Lost(attempt, code), 0, from_peer);
        if let Some(delay) = self.backoff.filter(|_| self.state.is_offline()) {
            self.retry = Some(Instant::now() + Duration::from_millis(delay));
            self.backoff = Some(next_backoff(delay));
        }
    }

    fn drive(&mut self, input: StepInput, bytes: usize, from_peer: bool) -> StepOutput {
        let output = self.apply(input, bytes, from_peer);
        while let Some(effect) = self.work.pop_front() {
            self.perform(effect);
        }
        output
    }

    fn apply(&mut self, input: StepInput, bytes: usize, from_peer: bool) -> StepOutput {
        #[cfg(hirsel_tap)]
        let seen = self.tap.is_some().then(|| input.clone());
        let arrival = self.started.elapsed().as_micros() as u64;
        let mut output = self.state.step_measured(input, bytes, arrival, from_peer);
        #[cfg(hirsel_tap)]
        if let (Some(tap), Some(seen)) = (&mut self.tap, seen) {
            tap(&seen, &output);
        }
        self.work.extend(output.effects.drain(..));
        output
    }

    fn perform(&mut self, effect: StepEffect) {
        let done = match effect.request {
            DriverRequest::Credential => Completion::Credential(self.credential.clone()),
            DriverRequest::Connect => {
                self.hangup();
                let (arrived, arriving) = sync_channel(1);
                let dial = self.dial.clone();
                let credential = self.credential.clone();
                let spawned = std::thread::Builder::new()
                    .name("hirsel-dial".into())
                    .spawn(move || drop(arrived.send(dial(credential.as_deref()))));
                self.link = Link::Dialing(effect.operation, arriving);
                if let Err(error) = spawned {
                    self.dialed(Err(error.into()));
                }
                return;
            }
            DriverRequest::Send(frame) => {
                if let Link::Up(_, transport, _) = &mut self.link {
                    let mut encoded = std::mem::take(&mut self.encoded);
                    encoded.clear();
                    let mut writer = Writer::into(encoded, false);
                    let written = frame.write(&mut writer);
                    self.encoded = writer.finish();
                    match written {
                        Ok(()) => transport.send(&self.encoded),
                        Err(_) => return self.lost(1007, false),
                    }
                }
                Completion::Done
            }
            DriverRequest::Hangup => {
                self.hangup();
                Completion::Done
            }
            DriverRequest::Clock => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                Completion::Time(now.map_or(0, |now| now.as_millis() as u64))
            }
            DriverRequest::WaitUntil(until) => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH);
                let now = now.map_or(0, |now| now.as_millis() as u64);
                let left = Duration::from_millis(until.saturating_sub(now));
                self.timers.push((effect.operation, Instant::now() + left));
                return;
            }
            DriverRequest::Storage(_) => Completion::Failed("CapabilityUnavailable".into()),
        };
        self.apply(StepInput::Completed(effect.operation, done), 0, true);
    }

    fn hangup(&mut self) {
        if let Link::Up(_, mut transport, _) = std::mem::replace(&mut self.link, Link::Down) {
            transport.close();
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.hangup();
    }
}
