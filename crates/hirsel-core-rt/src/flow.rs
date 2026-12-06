//! The owner-driven CONC-14 reference. A merge sees FIFO positions, including
//! the marks between items. Taking an item is the only operation that frees a slot.
use hirsel_rt_kernel::cause;
use hirsel_rt_kernel::context;
#[doc(hidden)]
pub mod bench;
pub(crate) mod native;
#[cfg(test)]
pub(crate) use native::fixtures;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Terminal {
    End,
    Dropped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Entry {
    Mark,
    Item,
    Terminal(Terminal),
}

pub(crate) struct Slot<T> {
    key: u64,
    following: u64,
    value: T,
}

pub(crate) trait Fifo<T> {
    fn new(cap: usize, size: usize) -> Self;
    fn len(&self) -> usize;
    fn first(&self) -> Option<u64>;
    fn value<R>(&self, read: impl FnOnce(&T) -> R) -> R;
    fn push(&mut self, key: u64, value: T);
    fn pop(&mut self) -> Slot<T>;
    fn advance(&mut self, mark: u64) -> bool;
}

impl<T> Fifo<T> for VecDeque<Slot<T>> {
    fn new(cap: usize, _: usize) -> Self {
        Self::with_capacity(cap)
    }
    fn len(&self) -> usize {
        self.len()
    }
    fn first(&self) -> Option<u64> {
        self.front().map(|slot| slot.key)
    }
    #[expect(clippy::unwrap_used, reason = "a merge reads a nonempty queue")]
    fn value<R>(&self, read: impl FnOnce(&T) -> R) -> R {
        read(&self.front().unwrap().value)
    }
    fn push(&mut self, key: u64, value: T) {
        self.push_back(Slot {
            key,
            following: key,
            value,
        });
    }
    #[expect(clippy::expect_used, reason = "taking the merge selected item")]
    fn pop(&mut self) -> Slot<T> {
        self.pop_front().expect("taking the merge's selected item")
    }
    fn advance(&mut self, mark: u64) -> bool {
        if let Some(last) = self.back_mut() {
            last.following = mark;
            true
        } else {
            false
        }
    }
}

struct Port<T, Q> {
    cap: usize,
    slots: Q,
    head_mark: Option<u64>,
    bound: u64,
    terminal: Option<Terminal>,
    terminal_taken: bool,
    /// The occupied slots are retained when the reader is gone. Their count
    /// is pushes minus takes for this port, so fullness is exactly i > t + cap.
    reader_gone: bool,
    payload: std::marker::PhantomData<T>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Push {
    Ready,
    Ended,
    Order,
    Closed,
    Full,
}

impl<T, Q: Fifo<T>> Port<T, Q> {
    fn new(cap: usize, size: usize) -> Self {
        Self {
            cap,
            slots: Q::new(cap, size),
            head_mark: None,
            bound: 0,
            terminal: None,
            terminal_taken: false,
            reader_gone: false,
            payload: std::marker::PhantomData,
        }
    }

    fn push_status(&self, key: u64) -> Push {
        if self.terminal.is_some() {
            Push::Ended
        } else if key < self.bound {
            Push::Order
        } else if self.slots.len() < self.cap {
            Push::Ready
        } else if self.reader_gone {
            Push::Closed
        } else {
            Push::Full
        }
    }

    fn push(&mut self, key: u64, value: T) {
        self.slots.push(key, value);
        self.bound = key;
    }

    fn advance(&mut self, key: u64) {
        if self.terminal.is_some() || key <= self.bound {
            return;
        }
        self.bound = key;
        if !self.slots.advance(key) {
            self.head_mark = Some(key);
        }
    }

    fn end(&mut self) {
        self.terminal.get_or_insert(Terminal::End);
    }

    fn drop_at(&mut self, key: u64) {
        self.bound = key;
        self.terminal = Some(Terminal::Dropped);
    }

    fn head(&self) -> Option<(u64, Entry)> {
        if let Some(key) = self.head_mark {
            Some((key, Entry::Mark))
        } else if let Some(key) = self.slots.first() {
            Some((key, Entry::Item))
        } else {
            self.terminal
                .filter(|_| !self.terminal_taken)
                .map(|terminal| (self.bound, Entry::Terminal(terminal)))
        }
    }

    fn take(&mut self, entry: Entry) -> Option<T> {
        match entry {
            Entry::Mark => self.head_mark = None,
            Entry::Terminal(_) => self.terminal_taken = true,
            Entry::Item => {
                let slot = self.slots.pop();
                self.head_mark = (slot.following != slot.key).then_some(slot.following);
                return Some(slot.value);
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Head {
    Entry {
        index: usize,
        key: u64,
        entry: Entry,
    },
    End,
    Stalled,
}

/// Merge lower bounds with (key, port index) ordering. An empty live port
/// with equal key and lower index can still produce an earlier entry.
fn merge_head<T, Q: Fifo<T>>(ports: &[Port<T, Q>], merge: &[usize]) -> Head {
    let mut least = None;
    for (index, &port) in merge.iter().enumerate() {
        let port = &ports[port];
        if port.terminal_taken {
            continue;
        }
        let head = port.head();
        let key = head.map_or(port.bound, |(key, _)| key);
        if least.is_none_or(|(other, _, _)| key < other) {
            least = Some((key, index, head.map(|(_, entry)| entry)));
        }
    }
    match least {
        None => Head::End,
        Some((key, index, Some(entry))) => Head::Entry { index, key, entry },
        Some((_, _, None)) => Head::Stalled,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Halt {
    OutOfTime,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Failure {
    pub stage: usize,
    pub key: u64,
    pub halt: Halt,
}

// A cheap four-worker wave costs about 1.3 us above local execution. A
// 1,024-step mix takes about 1.5 us on one worker, enough to amortize a handoff.
const BESIDE_MIN_STEPS: u64 = 1024;

type Transform<T> = Box<dyn FnMut(u64, &T) -> (Result<Option<T>, Halt>, bool)>;

struct Stage<T> {
    input: usize,
    output: usize,
    body: Transform<T>,
    /// Whether the last item charged at least BESIDE_MIN_STEPS.
    expensive: bool,
    /// Only an item awaiting its output credit needs a prepared result. The
    /// input head is still present until that step can commit.
    prepared: Option<Result<Option<T>, Halt>>,
    live: bool,
    failure: Option<Failure>,
}

impl<T> Stage<T> {
    fn prepare(&mut self, key: u64, slots: &impl Fifo<T>) {
        let (result, expensive) = slots.value(|value| (self.body)(key, value));
        self.prepared = Some(result);
        self.expensive = expensive;
    }

    fn beside_item<'a, Q: Fifo<T>>(
        &self,
        ports: &'a [Port<T, Q>],
        input: &[usize],
    ) -> Option<(u64, &'a Q)> {
        if !self.expensive || !self.live || self.prepared.is_some() {
            return None;
        }
        match merge_head(ports, input) {
            Head::Entry {
                index,
                key,
                entry: Entry::Item,
            } => Some((key, &ports[input[index]].slots)),
            _ => None,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Pull<T> {
    Item(u64, usize, T),
    Dropped(usize, u64),
    End,
    Stalled,
}

#[derive(Debug, Eq, PartialEq)]
pub enum PushError<T> {
    Ended(T),
    Order(T),
    Closed(T),
    Stalled(T),
    Foreign(T),
}

#[derive(Debug, Eq, PartialEq)]
pub enum WireError {
    Started,
    Zero,
    Foreign,
    Refused(hirsel_rt_kernel::limit::Capacity),
}

#[derive(Clone, Copy)]
pub struct Endpoint(u64);

/// Endpoints are plain words and may outlive the flow that made them.
static NEXT_ENDPOINT: AtomicU64 = AtomicU64::new(1);

fn endpoint_id() -> u64 {
    NEXT_ENDPOINT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"FlowIds"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Foreign;

pub struct StageCharge {
    pub output: u64,
    pub working: u64,
    pub state: u64,
    pub item_steps: u64,
}

/// The ordered graph. Items are plain, so preparing a stage's call can view
/// the head until the step commits its take. Each stage owns its callback and
/// state, so preparing a result reads nothing any other stage can observe.
pub(crate) struct Reference<T, Q = VecDeque<Slot<T>>> {
    endpoints: BTreeMap<u64, usize>,
    ports: Vec<Port<T, Q>>,
    merges: Vec<Vec<usize>>,
    sinks: Vec<usize>,
    writers: Vec<usize>,
    stages: Vec<Stage<T>>,
    sealed: bool,
    charges: Vec<hirsel_rt_kernel::block::Block>,
}

impl<T, Q> Default for Reference<T, Q> {
    fn default() -> Self {
        Self {
            endpoints: BTreeMap::new(),
            ports: Vec::new(),
            merges: Vec::new(),
            sinks: Vec::new(),
            writers: Vec::new(),
            stages: Vec::new(),
            sealed: false,
            charges: Vec::new(),
        }
    }
}

impl<T, Q: Fifo<T>> Reference<T, Q> {
    fn endpoint(&mut self, index: usize) -> Endpoint {
        let id = endpoint_id();
        self.endpoints.insert(id, index);
        Endpoint(id)
    }

    fn index(&self, endpoint: Endpoint) -> Result<usize, Foreign> {
        self.endpoints.get(&endpoint.0).copied().ok_or(Foreign)
    }

    fn admit(
        &mut self,
        context: &hirsel_rt_kernel::Context,
        charge: Option<u64>,
    ) -> Result<(), WireError> {
        let debit = hirsel_rt_kernel::block::Block::new(context, charge, 1, 8)
            .map_err(WireError::Refused)?;
        self.charges.push(debit);
        Ok(())
    }
    fn merge(&mut self) -> usize {
        let merge = self.merges.len();
        self.merges.push(Vec::new());
        merge
    }

    pub fn sink(&mut self) -> Result<Endpoint, WireError> {
        if self.sealed {
            return Err(WireError::Started);
        }
        let merge = self.merge();
        self.sinks.push(merge);
        Ok(self.endpoint(merge))
    }

    fn connect(
        &mut self,
        to: Endpoint,
        cap: u32,
        size: usize,
        context: &hirsel_rt_kernel::Context,
        charge: Option<u64>,
    ) -> Result<usize, WireError> {
        if self.sealed {
            return Err(WireError::Started);
        }
        if cap == 0 {
            return Err(WireError::Zero);
        }
        let to = self.index(to).map_err(|Foreign| WireError::Foreign)?;
        self.admit(context, charge)?;
        let port = self.ports.len();
        self.merges[to].push(port);
        self.ports.push(Port::new(cap as usize, size));
        Ok(port)
    }

    #[cfg(test)]
    pub fn port(
        &mut self,
        context: &hirsel_rt_kernel::Context,
        to: Endpoint,
        cap: u32,
        item_size: u64,
    ) -> Result<Endpoint, WireError> {
        self.port_with_size(context, to, cap, item_size, 0)
    }

    pub fn port_with_size(
        &mut self,
        context: &hirsel_rt_kernel::Context,
        to: Endpoint,
        cap: u32,
        item_size: u64,
        physical: usize,
    ) -> Result<Endpoint, WireError> {
        let charge = hirsel_core_layout::charge::port(u64::from(cap), item_size);
        let port = self.connect(to, cap, physical, context, charge)?;
        self.writers.push(port);
        Ok(self.endpoint(port))
    }

    #[cfg(test)]
    pub fn stage(
        &mut self,
        context: &hirsel_rt_kernel::Context,
        to: Endpoint,
        cap: u32,
        charge: StageCharge,
        body: impl FnMut(&mut hirsel_rt_kernel::Context, u64, &T) -> Result<Option<T>, Halt> + 'static,
    ) -> Result<Endpoint, WireError> {
        self.stage_with_size(context, to, cap, charge, 0, || body)
    }

    #[expect(clippy::unwrap_used, reason = "a stage runs under a step bound")]
    pub fn stage_with_size<F>(
        &mut self,
        context: &hirsel_rt_kernel::Context,
        to: Endpoint,
        cap: u32,
        charge: StageCharge,
        physical: usize,
        make: impl FnOnce() -> F,
    ) -> Result<Endpoint, WireError>
    where
        F: FnMut(&mut hirsel_rt_kernel::Context, u64, &T) -> Result<Option<T>, Halt> + 'static,
    {
        let total =
            hirsel_core_layout::charge::port(u64::from(cap), charge.output).and_then(|port| {
                port.checked_add(charge.working)?
                    .checked_add(charge.state)?
                    .checked_add(320)
            });
        let output = self.connect(to, cap, physical, context, total)?;
        let input = self.merge();
        let mut body = make();
        let beside_at = charge
            .item_steps
            .checked_sub(BESIDE_MIN_STEPS)
            .filter(|_| self.beside());
        let mut stage = hirsel_rt_kernel::tasks::private_flow_step(|| context::new(charge.working));
        stage.primary = Some(hirsel_rt_kernel::causes::Cell::startup(unsafe {
            stage.current.payer()
        }));
        stage.run = context.run;
        hirsel_rt_kernel::steps::copy(&mut stage, context);
        self.stages.push(Stage {
            input,
            output,
            body: Box::new(move |key, input| {
                hirsel_rt_kernel::tasks::private_flow_step(|| {
                    stage.current.bind();
                    // SAFETY: the reference exclusively owns this context, and no
                    // stage code can park or enter another task.
                    unsafe {
                        if !hirsel_rt_kernel::steps::hirsel_core_step_enter(
                            &mut stage,
                            charge.item_steps,
                        ) {
                            return (Err(Halt::OutOfTime), false);
                        }
                        let result = body(&mut stage, key, input);
                        let expensive = beside_at.is_some_and(|at| {
                            hirsel_rt_kernel::steps::remaining(&stage).unwrap() <= at
                        });
                        hirsel_rt_kernel::steps::hirsel_core_step_leave(&mut stage);
                        let result = match stage.causes.iter().next() {
                            Some(cause) if cause.kind() == cause::OUT_OF_TIME => {
                                Err(Halt::OutOfTime)
                            }
                            Some(_) => Err(Halt::Failed),
                            None => result,
                        };
                        (result, expensive)
                    }
                })
            }),
            expensive: false,
            prepared: None,
            live: true,
            failure: None,
        });
        Ok(self.endpoint(input))
    }

    fn enabled(&mut self, index: usize, defer_expensive: bool) -> Option<Head> {
        let stage = &mut self.stages[index];
        if !stage.live {
            return None;
        }
        let input = &self.merges[stage.input];
        let head = merge_head(&self.ports, input);
        match head {
            Head::Stalled => None,
            Head::Entry {
                index,
                key,
                entry: Entry::Item,
            } => {
                if stage.prepared.is_none() {
                    if defer_expensive && stage.expensive {
                        return None;
                    }
                    stage.prepare(key, &self.ports[input[index]].slots);
                }
                if matches!(stage.prepared, Some(Ok(Some(_))))
                    && self.ports[stage.output].push_status(key) == Push::Full
                {
                    None
                } else {
                    Some(head)
                }
            }
            _ => Some(head),
        }
    }

    fn step(&mut self, stage: usize, head: Head) {
        self.take_step(stage, head);
        self.publish_step(stage, head);
    }

    fn take_step(&mut self, stage: usize, head: Head) -> Option<usize> {
        let Head::Entry { index, entry, .. } = head else {
            return None;
        };
        let port = self.merges[self.stages[stage].input][index];
        self.ports[port].take(entry);
        (entry == Entry::Item).then_some(port)
    }

    #[expect(
        clippy::unreachable,
        clippy::unwrap_used,
        reason = "a completed step has prepared output"
    )]
    fn publish_step(&mut self, stage: usize, head: Head) {
        let s = &mut self.stages[stage];
        let input = &self.merges[s.input];
        let output = &mut self.ports[s.output];
        let (key, entry) = match head {
            Head::End => {
                output.end();
                s.live = false;
                return;
            }
            Head::Entry { key, entry, .. } => (key, entry),
            Head::Stalled => unreachable!("a stalled merge has no step"),
        };
        match entry {
            Entry::Mark => output.advance(key),
            Entry::Terminal(Terminal::End) => {}
            Entry::Terminal(Terminal::Dropped) => {
                output.drop_at(key);
                s.live = false;
            }
            Entry::Item => match s.prepared.take().unwrap() {
                Ok(None) => output.advance(key),
                Ok(Some(value)) => match output.push_status(key) {
                    Push::Ready => output.push(key, value),
                    Push::Closed => s.live = false,
                    _ => unreachable!("a completed step has output credit or Closed"),
                },
                Err(halt) => {
                    output.drop_at(key);
                    s.failure = Some(Failure { stage, key, halt });
                    s.live = false;
                }
            },
        }
        if !s.live {
            for &port in input {
                self.ports[port].reader_gone = true;
            }
        }
    }

    fn close(&mut self, drain: bool) {
        let beside = self.beside();
        loop {
            if drain {
                for &sink in &self.sinks {
                    while let Head::Entry { index, entry, .. } =
                        merge_head(&self.ports, &self.merges[sink])
                    {
                        self.ports[self.merges[sink][index]].take(entry);
                    }
                }
            }
            if !self.progress(beside) {
                break;
            }
        }
    }

    /// One step toward the closure. On a worker pool, run cheap calls locally
    /// and try a parallel wave once only expensive calls remain.
    fn progress(&mut self, beside: bool) -> bool {
        if beside {
            if self.step_ready() {
                return true;
            }
            self.prepare_beside();
        }
        self.step_one()
    }

    /// On a worker pool the owner's operations take steps only as their
    /// answers need them, as the scripted lazy mode does, so items queue up
    /// and stage calls can run side by side. A prepared head stays the head
    /// until its step commits, and each call reads only its own stage and
    /// input port, so each stage makes the same calls in the same order.
    fn beside(&self) -> bool {
        #[cfg(any(test, feature = "testing"))]
        if hirsel_rt_kernel::tasks::flow_script().is_some() {
            return false;
        }
        hirsel_rt_kernel::units::running().is_some_and(|_| hirsel_rt_kernel::units::pool().w > 1)
    }

    fn step_ready(&mut self) -> bool {
        let Some((stage, head)) = (0..self.stages.len())
            .find_map(|stage| self.enabled(stage, true).map(|head| (stage, head)))
        else {
            return false;
        };
        self.step(stage, head);
        true
    }

    fn prepare_beside(&mut self) {
        let (ports, merges) = (&self.ports, &self.merges);
        if self
            .stages
            .iter()
            .filter_map(|stage| stage.beside_item(ports, &merges[stage.input]))
            .nth(1)
            .is_none()
        {
            return;
        }
        let mut calls: Vec<_> = self
            .stages
            .iter_mut()
            .filter_map(|stage| {
                let (key, slots) = stage.beside_item(ports, &merges[stage.input])?;
                Some(move || stage.prepare(key, slots))
            })
            .collect();
        let mut jobs: Vec<&mut dyn FnMut()> = calls
            .iter_mut()
            .map(|call| call as &mut dyn FnMut())
            .collect();
        // SAFETY: stage code cannot park. Each call writes only its own stage
        // and reads only its own input port's head, and the flow's owner
        // stays parked until every call returns.
        if !unsafe { hirsel_rt_kernel::tasks::run_beside(&mut jobs) } {
            jobs.iter_mut().for_each(|call| call());
        }
    }

    fn step_one(&mut self) -> bool {
        #[cfg(any(test, feature = "testing"))]
        if let Some((script, domain)) = hirsel_rt_kernel::tasks::flow_script() {
            use hirsel_rt_kernel::schedule_script::{FlowStep, PausePoint, StepBoundary};
            let enabled: Vec<_> = (0..self.stages.len())
                .filter_map(|stage| self.enabled(stage, false).map(|head| (stage, head)))
                .collect();
            if enabled.is_empty() {
                return false;
            }
            let (stage, head) = enabled[script.choose_flow_step(domain, enabled.len())];
            let step = match head {
                Head::Entry {
                    entry: Entry::Mark, ..
                } => FlowStep::Mark,
                Head::Entry {
                    key,
                    entry: Entry::Item,
                    ..
                } => {
                    let s = &self.stages[stage];
                    if matches!(s.prepared, Some(Ok(Some(_))))
                        && self.ports[s.output].push_status(key) == Push::Closed
                    {
                        FlowStep::Closed
                    } else {
                        FlowStep::Item
                    }
                }
                _ => FlowStep::Terminal,
            };
            let boundary = |boundary| PausePoint::Flow {
                domain,
                stage,
                step,
                boundary,
            };
            script.pause(boundary(StepBoundary::Before));
            self.step(stage, head);
            script.pause(boundary(StepBoundary::After));
            return true;
        }
        let Some((stage, head)) = (0..self.stages.len())
            .find_map(|stage| self.enabled(stage, false).map(|head| (stage, head)))
        else {
            return false;
        };
        self.step(stage, head);
        true
    }

    fn lazy(&self) -> bool {
        #[cfg(any(test, feature = "testing"))]
        if let Some((script, _)) = hirsel_rt_kernel::tasks::flow_script() {
            return script.flow_mode() == hirsel_rt_kernel::schedule_script::FlowMode::Lazy;
        }
        self.beside()
    }

    fn operate(&mut self) {
        self.sealed = true;
        if !self.lazy() {
            self.close(false);
        }
    }

    pub fn push(&mut self, port: Endpoint, key: u64, value: T) -> Result<(), PushError<T>> {
        self.operate();
        let port = match self.index(port) {
            Ok(port) => port,
            Err(Foreign) => return Err(PushError::Foreign(value)),
        };
        if self.lazy() {
            let beside = self.beside();
            while self.ports[port].push_status(key) == Push::Full && self.progress(beside) {}
        }
        let port = &mut self.ports[port];
        match port.push_status(key) {
            Push::Ready => {
                port.push(key, value);
                Ok(())
            }
            Push::Ended => Err(PushError::Ended(value)),
            Push::Order => Err(PushError::Order(value)),
            Push::Closed => Err(PushError::Closed(value)),
            Push::Full => Err(PushError::Stalled(value)),
        }
    }

    pub fn advance(&mut self, port: Endpoint, key: u64) -> Result<(), Foreign> {
        self.operate();
        let port = self.index(port)?;
        self.ports[port].advance(key);
        Ok(())
    }

    pub fn end(&mut self, port: Endpoint) -> Result<(), Foreign> {
        self.operate();
        let port = self.index(port)?;
        self.ports[port].end();
        Ok(())
    }

    pub fn next(&mut self, sink: Endpoint) -> Result<Pull<T>, Foreign> {
        self.operate();
        let sink = self.index(sink)?;
        let beside = self.lazy() && self.beside();
        loop {
            let (index, key, entry) = match merge_head(&self.ports, &self.merges[sink]) {
                Head::End => return Ok(Pull::End),
                Head::Stalled if self.lazy() && self.progress(beside) => continue,
                Head::Stalled => return Ok(Pull::Stalled),
                Head::Entry { index, key, entry } => (index, key, entry),
            };
            if let Some(value) = self.ports[self.merges[sink][index]].take(entry) {
                return Ok(Pull::Item(key, index, value));
            }
            if entry == Entry::Terminal(Terminal::Dropped) {
                return Ok(Pull::Dropped(index, key));
            }
        }
    }

    pub fn finish(mut self) -> Result<(), Failure> {
        for &writer in &self.writers {
            self.ports[writer].end();
        }
        self.close(true);
        self.stages
            .iter()
            .find_map(|s| s.failure)
            .map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests;
