//! The `places` service client (CAP-4, CAP-5, CAP-7): one `HIRSEL_PLACES` stream
//! per run, its root and narrowed `Places` designations, and the run's `Seed`.
//!
//! A request frame is `u64 len ‖ request ‖ param ‖ scope ‖ template`: `param` is the
//! position of the Hub's `Places` entry parameter, which names the class, the scope is
//! `u64 n` then `n` length-prefixed key prefixes, which the server applies to `list`, and
//! the template is `u64 n` (0 or 1) then that many length-prefixed template hashes, the
//! template `places.on` narrowed to. A reply frame is `u64 len ‖ tag u8 ‖ payload`. All
//! words are little-endian. A designation refuses with `Denied` before any frame is
//! written: either key outside its prefixes, `remove` or `ensure_from` when ensure-only,
//! `ensure_from` when fork was dropped, `upgrade` with no template, or incompatible templates
//! for `ensure`, `ensure_from`, `list` and `upgrade`.
use crate::{entry, host_file};
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, IoError, Outcome, Request, STEP_PENDING, Step},
    tasks::Outside,
};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc},
};

/// The answer tags the core `places` module reads.
const OK: u8 = 0;
const DENIED: u64 = 4;
const UNAVAILABLE: u8 = 5;
/// The last answer tag, `Failed`.
const LAST_TAG: u8 = 12;
/// The largest reply frame the client reads; a longer one breaks the stream.
const REPLY_LIMIT: u64 = 1 << 26;
const ENSURE: u8 = 1;
const REMOVE: u8 = 2;
const LIST: u8 = 3;
const SEED: u8 = 4;
const UPGRADE: u8 = 6;
const ENSURE_FROM: u8 = 8;
/// `narrow`'s `how`: keep a prefix, drop remove and fork, keep a template, or drop fork.
const NARROW_PREFIX: u64 = 0;
const NARROW_ENSURE_ONLY: u64 = 1;
const NARROW_TEMPLATE: u64 = 2;
const NARROW_WITHOUT_FORK: u64 = 3;

mod bound;
mod delegate;

type Answer = (u8, Vec<u8>);

/// The stream and its one helper. Frames are answered in order, so a cancelled
/// call's reply is still read and dropped.
pub(crate) struct Service {
    jobs: Jobs,
}

enum Jobs {
    Manager(mpsc::Sender<Job>),
    Bound(mpsc::SyncSender<Job>, Arc<std::sync::atomic::AtomicBool>),
}

struct Job {
    frame: Vec<u8>,
    token: u64,
    completion: Arc<Completion>,
    end: Option<std::time::Instant>,
}

pub struct Completion(Mutex<(Option<Outside>, Option<Answer>)>);

impl Service {
    fn start(stream: UnixStream, called: bool) -> std::io::Result<Arc<Self>> {
        let (jobs, queue, held) = if called {
            let (send, receive) = mpsc::sync_channel::<Job>(1);
            let held = Arc::new(std::sync::atomic::AtomicBool::new(false));
            (Jobs::Bound(send, held.clone()), receive, Some(held))
        } else {
            let (send, receive) = mpsc::channel();
            (Jobs::Manager(send), receive, None)
        };
        std::thread::Builder::new()
            .name("hirsel-places".into())
            .spawn(move || {
                let mut stream = Some(stream);
                for job in queue {
                    let answer = match stream.as_mut().map(|s| match job.end {
                        Some(end) => bound::exchange(s, &job.frame, end),
                        None => exchange(s, &job.frame),
                    }) {
                        Some(Ok(answer)) => answer,
                        Some(Err(_)) => {
                            stream = None;
                            (if job.end.is_some() { 24 } else { UNAVAILABLE }, Vec::new())
                        }
                        None => (UNAVAILABLE, Vec::new()),
                    };
                    if let Some(held) = &held {
                        held.store(false, std::sync::atomic::Ordering::Release);
                    }
                    let mut state = job
                        .completion
                        .0
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(waiter) = state.0.take() {
                        state.1 = Some(answer);
                        waiter.complete(job.token);
                    }
                }
            })?;
        Ok(Arc::new(Self { jobs }))
    }
}

fn exchange(stream: &mut UnixStream, frame: &[u8]) -> std::io::Result<Answer> {
    stream.write_all(&(frame.len() as u64).to_le_bytes())?;
    stream.write_all(frame)?;
    let mut word = [0; 8];
    stream.read_exact(&mut word)?;
    let len = u64::from_le_bytes(word);
    if len == 0 || len > REPLY_LIMIT {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut reply = vec![0; len as usize];
    stream.read_exact(&mut reply)?;
    let tag = reply.remove(0);
    let valid = match frame.first() {
        Some(&ENSURE_FROM) => valid_fork_reply(tag, &reply),
        Some(&ENSURE) if tag == 0x18 => reply.is_empty(),
        _ => tag <= LAST_TAG,
    };
    if !valid {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok((tag, reply))
}

fn valid_fork_reply(tag: u8, mut body: &[u8]) -> bool {
    match tag {
        OK => {
            let [0 | 1, rest @ ..] = body else {
                return false;
            };
            body = rest;
            (0..2).all(|_| {
                take_field(&mut body).is_some_and(|value| std::str::from_utf8(value).is_ok())
            }) && body.is_empty()
        }
        1 => {
            let [kind @ 0..=12, bound @ ..] = body else {
                return false;
            };
            let Ok(word) = <[u8; 8]>::try_from(bound) else {
                return false;
            };
            !matches!(kind, 0 | 2..=4) || u32::try_from(u64::from_le_bytes(word)).is_ok()
        }
        15 => matches!(body, [0..=5]),
        2..=6 | 10 | 13 | 14 | 16..=19 => body.is_empty(),
        _ => false,
    }
}

fn take_field<'a>(body: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (word, rest) = body.split_first_chunk::<8>()?;
    let len = usize::try_from(u64::from_le_bytes(*word)).ok()?;
    let (value, rest) = rest.split_at_checked(len)?;
    *body = rest;
    Some(value)
}

fn fork_keys(mut body: &[u8]) -> Option<(&[u8], &[u8])> {
    let destination = take_field(&mut body)?;
    let _seed = take_field(&mut body)?;
    let source = take_field(&mut body)?;
    match body {
        [0] | [1 | 2, _, _, _, _, _, _, _, _] => Some((destination, source)),
        _ => None,
    }
}

/// A `Places` grant: the service, whether removal and fork are kept, every prefix a key
/// must start with, and every template it was narrowed to.
pub(crate) struct Designation {
    service: Arc<Service>,
    param: u64,
    slot: Slot,
    removes: bool,
    forks: bool,
    prefixes: Vec<Vec<u8>>,
    templates: Vec<Vec<u8>>,
}

#[derive(Clone)]
enum Slot {
    Manager,
    Called(Option<Arc<[u8]>>),
}

impl Designation {
    pub(crate) fn handle(&self) -> u64 {
        std::ptr::from_ref(self) as u64
    }

    /// The one template every narrowing named: `Some(None)` when there was none, and None
    /// when two named different templates, so that no template is left.
    fn template(&self) -> Option<Option<&[u8]>> {
        match self.templates.split_first() {
            None => Some(None),
            Some((first, rest)) => rest
                .iter()
                .all(|t| t == first)
                .then_some(Some(first.as_slice())),
        }
    }

    fn admits(&self, request: &[u8]) -> bool {
        let keyed = |key: &[u8]| self.prefixes.iter().all(|p| key.starts_with(p));
        match request {
            [ENSURE_FROM, body @ ..] => {
                self.forks
                    && self.template().is_some()
                    && fork_keys(body).is_some_and(|(dst, src)| keyed(dst) && keyed(src))
            }
            [ENSURE, ..] => self.template().is_some() && keyed(field(request, 1)),
            [REMOVE, ..] => self.removes && keyed(field(request, 1)),
            [LIST, ..] => self.template().is_some(),
            [UPGRADE, ..] => matches!(self.template(), Some(Some(_))) && keyed(field(request, 1)),
            _ => true,
        }
    }

    fn frame(&self, request: &[u8]) -> Vec<u8> {
        let mut frame = request.to_vec();
        frame.extend_from_slice(&self.param.to_le_bytes());
        frame.extend_from_slice(&(self.prefixes.len() as u64).to_le_bytes());
        for prefix in &self.prefixes {
            frame.extend_from_slice(&(prefix.len() as u64).to_le_bytes());
            frame.extend_from_slice(prefix);
        }
        // Any template tells the server the grant is narrowed. A call that two different
        // templates leave nothing to act on never gets here, and `remove` and `publish`
        // ignore which template it is.
        let template = self.templates.first();
        frame.extend_from_slice(&u64::from(template.is_some()).to_le_bytes());
        if let Some(t) = template {
            frame.extend_from_slice(&(t.len() as u64).to_le_bytes());
            frame.extend_from_slice(t);
        }
        frame
    }

    fn charge(&self) -> u64 {
        let bytes: u64 = self
            .prefixes
            .iter()
            .chain(&self.templates)
            .map(|p| 24 + p.len() as u64)
            .sum();
        (std::mem::size_of::<Designation>() as u64 + 24 + bytes + 7) & !7
    }
}

/// The length-prefixed field at `at`; core builds every request, so it is well formed.
fn field(bytes: &[u8], at: usize) -> &[u8] {
    #[expect(clippy::unwrap_used, reason = "an 8-byte slice converts to [u8; 8]")]
    let len = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
    &bytes[at + 8..at + 8 + len]
}

/// The run's own seed, fetched once at startup: seed bytes, application key and
/// PlaceKey text.
pub(crate) struct Seed([Vec<u8>; 3]);

impl Seed {
    pub(crate) fn handle(&self) -> u64 {
        std::ptr::from_ref(self) as u64
    }
}

/// A started client: one grant handle per Places or Seed requirement, in order,
/// and the owner that pins them through the run.
pub(crate) struct Started {
    pub(crate) handles: Vec<u64>,
    _owner: Box<dyn Send + Sync>,
}

/// Start the client over the launcher's stream for a run with `requirements`.
pub(crate) fn start(
    stream: std::os::fd::OwnedFd,
    requirements: &[hirsel_rt_kernel::entry::Requirement],
    launch: &hirsel_core_ids::launch::Metadata,
) -> Result<Started, &'static str> {
    let params = (0..requirements.len() as u64)
        .filter(|&n| requirements[n as usize].kind == GrantKind::Places as u8)
        .collect();
    let seed = requirements.iter().any(|r| r.is(GrantKind::Seed));
    let called: Vec<u64> = requirements
        .iter()
        .enumerate()
        .filter(|(_, req)| req.called_places())
        .map(|(i, _)| i as u64)
        .collect();
    let partition = if called.is_empty() {
        None
    } else if let Some(name) = launch.caller_birth() {
        let raw = name.as_bytes();
        if raw.len() != 41
            || raw[0] != b'c'
            || !raw[1..]
                .iter()
                .all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(c))
        {
            return Err("invalid calling PlaceKey");
        }
        let mut prefix = Vec::with_capacity(42);
        prefix.push(41);
        prefix.extend_from_slice(raw);
        Some(Arc::from(prefix))
    } else {
        None
    };
    let binding = Binding::start(stream.into(), params, seed, &called, partition)?;
    let mut roots = binding.places.iter();
    #[expect(
        clippy::unwrap_used,
        reason = "start makes one root per Places parameter and a seed when one is required"
    )]
    let handles = requirements
        .iter()
        .filter(|r| matches!(r.grant(), Some(GrantKind::Places | GrantKind::Seed)))
        .map(|r| match r.grant() {
            Some(GrantKind::Places) => roots.next().unwrap().handle(),
            _ => binding.seed.as_ref().unwrap().handle(),
        })
        .collect();
    Ok(Started {
        handles,
        _owner: Box::new(binding),
    })
}

/// The run's root designations, one per `Places` parameter in order, and its seed,
/// pinned through the run.
struct Binding {
    places: Vec<Box<Designation>>,
    seed: Option<Box<Seed>>,
}

impl Binding {
    /// Take the launcher's stream. A run with a `Seed` grant reads its seed before
    /// `main`; a refused or broken fetch is a startup error.
    fn start(
        stream: UnixStream,
        params: Vec<u64>,
        seed: bool,
        called: &[u64],
        partition: Option<Arc<[u8]>>,
    ) -> Result<Self, &'static str> {
        let mut stream = stream;
        let seed = if seed {
            let mut request = [0; 17];
            request[0] = SEED;
            match exchange(&mut stream, &request) {
                Ok((OK, payload)) => {
                    let mut at = 0;
                    let mut part = || {
                        let len = payload.get(at..at + 8)?;
                        #[expect(
                            clippy::unwrap_used,
                            reason = "an 8-byte slice converts to [u8; 8]"
                        )]
                        let len = u64::from_le_bytes(len.try_into().unwrap()) as usize;
                        let bytes = payload.get(at + 8..at.checked_add(8 + len)?)?.to_vec();
                        at += 8 + len;
                        Some(bytes)
                    };
                    let parts = [part(), part(), part()];
                    let [Some(bytes), Some(key), Some(place)] = parts else {
                        return Err("the places service sent a malformed seed");
                    };
                    if std::str::from_utf8(&place).is_err() {
                        return Err("the places service sent a malformed seed");
                    }
                    Some(Box::new(Seed([bytes, key, place])))
                }
                Ok(_) => return Err("the places service refused the seed"),
                Err(_) => return Err("the places stream failed before the seed arrived"),
            }
        } else {
            None
        };
        let places = if params.is_empty() {
            Vec::new()
        } else {
            let service = Service::start(stream, !called.is_empty())
                .map_err(|_| "the places helper did not start")?;
            params
                .into_iter()
                .map(|param| {
                    Box::new(Designation {
                        service: service.clone(),
                        param,
                        slot: if called.contains(&param) {
                            Slot::Called(partition.clone())
                        } else {
                            Slot::Manager
                        },
                        removes: true,
                        forks: true,
                        prefixes: Vec::new(),
                        templates: Vec::new(),
                    })
                })
                .collect()
        };
        Ok(Self { places, seed })
    }
}

/// Run-owned storage for a narrowed designation.
pub(crate) struct Grant {
    /// Erased, so the run's teardown links the client only through this owner.
    _designation: Box<dyn Send + Sync>,
    payer: hirsel_rt_kernel::funding::Payer,
    charge: u64,
}

impl Drop for Grant {
    fn drop(&mut self) {
        self.payer.refund(self.charge);
    }
}

unsafe fn designation<'a>(context: *mut Context, grant: u64) -> &'a Designation {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        &*(entry::hirsel_core_capability_handle(context, grant) as *const Designation)
    }
}

/// The OS provider's `PLACES_CALL` steps. Each call carries them, so only a
/// build that calls a Places links the client.
pub struct Operations {
    pub(crate) issue: unsafe fn(&mut Request, u64) -> Step,
    pub(crate) step: unsafe fn(&mut Request, u64, bool) -> Step,
    pub(crate) abort: unsafe fn(&mut Request) -> Outcome,
}

static OPERATIONS: Operations = Operations {
    issue: issue_call,
    step: step_call,
    abort: abort_call,
};

/// # Safety
/// `request` is an outstanding `PLACES_CALL`, which pins its Call.
unsafe fn operations(request: *const Request) -> &'static Operations {
    unsafe { (*(*request).path.cast::<Call>()).operations }
}

/// Issue a `PLACES_CALL` through the operations its Call carries.
///
/// # Safety
/// As for the provider's issue.
pub(crate) unsafe fn issue(row: &mut Request, token: u64) -> Step {
    unsafe { (operations(row).issue)(row, token) }
}

/// # Safety
/// `row` is an outstanding `PLACES_CALL`.
pub(crate) unsafe fn step(row: &mut Request, token: u64, first: bool) -> Step {
    unsafe { (operations(row).step)(row, token, first) }
}

/// # Safety
/// `row` is an outstanding `PLACES_CALL`.
pub(crate) unsafe fn abort(row: &mut Request) -> Outcome {
    unsafe { (operations(row).abort)(row) }
}

/// The provider row's call state, pinned by the caller until delivery or abort.
struct Call {
    operations: &'static Operations,
    frame: Vec<u8>,
    end: Option<std::time::Instant>,
    pub reply: Vec<u8>,
    pub pending: Option<Arc<Completion>>,
}

/// Send one request and install the answer's payload in `output`; the value is
/// the answer's tag.
///
/// # Safety
/// `grant` is a live Places. `input` borrows the request and `output` lends a
/// fresh empty Bytes carrier until the call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_places_call(
    context: *mut Context,
    grant: u64,
    input: *const hirsel_rt_kernel::process::View,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let designation = designation(context, grant);
        let input = *input;
        let request = if input.len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(input.data, input.len)
        };
        let called = matches!(designation.slot, Slot::Called(_));
        if !called && !designation.admits(request) {
            return Outcome {
                value: DENIED,
                ..Outcome::default()
            };
        }
        let end = called.then(|| std::time::Instant::now() + std::time::Duration::from_secs(10));
        let frame = if called {
            match delegate::frame(designation, request) {
                Ok(frame) => frame,
                Err(tag) => {
                    return Outcome {
                        value: u64::from(tag),
                        ..Outcome::default()
                    };
                }
            }
        } else {
            designation.frame(request)
        };
        let mut call = Call {
            operations: &OPERATIONS,
            frame,
            end,
            reply: Vec::new(),
            pending: None,
        };
        let mut row = Request {
            operation: crate::provider::PLACES_CALL,
            mode: 0,
            handle: designation.handle(),
            path: (&raw mut call).cast(),
            path_len: 0,
            buffer: Buffer {
                data: std::ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            site,
        };
        let provider = entry::hirsel_core_capability_provider(context, grant);
        let outcome = crate::provider::hirsel_core_host(context, provider, &mut row);
        if outcome.status != 0 {
            return outcome;
        }
        if outcome.error != IoError::OK {
            return Outcome {
                value: if called { 24 } else { u64::from(UNAVAILABLE) },
                ..Outcome::default()
            };
        }
        if called && outcome.value == 0 {
            let Some((tag, payload)) = delegate::answer(request[0], &call.reply) else {
                return Outcome {
                    value: 24,
                    ..Outcome::default()
                };
            };
            return crate::host_ops::install_reply(
                context,
                &payload,
                output,
                Outcome {
                    value: u64::from(tag),
                    ..outcome
                },
            );
        }
        crate::host_ops::install_reply(context, &call.reply, output, outcome)
    }
}

/// Reads the birth partition. A manager root supplies no partition.
///
/// # Safety
/// The execution owns the Places designation and lends a fresh Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_places_scope(
    context: *mut Context,
    grant: u64,
    part: u64,
    output: *mut Buffer,
    _site: u64,
) -> Outcome {
    let d = unsafe { designation(context, grant) };
    let Slot::Called(ref birth) = d.slot else {
        return Outcome::default();
    };
    let denied = Outcome {
        value: DENIED,
        ..Outcome::default()
    };
    let Some(birth) = birth else { return denied };
    if part != 0 {
        return denied;
    }
    let value = birth.as_ref();
    unsafe {
        crate::host_ops::install_reply(
            context,
            value,
            output,
            Outcome {
                value: 1,
                ..Outcome::default()
            },
        )
    }
}

/// A narrower designation of `grant`; no host effect. `how` keeps the key prefix `with`
/// (0), drops `remove` and `ensure_from` (1), keeps the template whose hash is `with` (2),
/// or drops only `ensure_from` (3).
///
/// # Safety
/// `grant` is a live Places. `with` borrows a live Bytes carrier for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_places_narrow(
    context: *mut Context,
    grant: u64,
    with: *const hirsel_rt_kernel::process::View,
    how: u64,
    _site: u64,
) -> Outcome {
    unsafe {
        let parent = designation(context, grant);
        let with = *with;
        let with = if with.len == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(with.data, with.len).to_vec()
        };
        let mut prefixes = parent.prefixes.clone();
        let mut templates = parent.templates.clone();
        match how {
            NARROW_PREFIX if !with.is_empty() => prefixes.push(with),
            NARROW_TEMPLATE => templates.push(with),
            _ => {}
        }
        let narrowed = Box::new(Designation {
            service: parent.service.clone(),
            param: parent.param,
            slot: parent.slot.clone(),
            removes: parent.removes && how != NARROW_ENSURE_ONLY,
            forks: parent.forks && !matches!(how, NARROW_ENSURE_ONLY | NARROW_WITHOUT_FORK),
            prefixes,
            templates,
        });
        let charge = narrowed.charge();
        let payer = (*context).current.payer();
        if let Err(capacity) = payer.admit_run_owned(Some(charge)) {
            return Outcome {
                value: capacity.requested,
                error: IoError { tag: 2, code: 0 },
                written: capacity.available,
                ..Outcome::default()
            };
        }
        let handle = narrowed.handle();
        let provider = *entry::hirsel_core_capability_provider(context, grant);
        let files = &*host_file::files(context);
        files.registry.run_grants().places_grants.push(Grant {
            _designation: narrowed,
            payer,
            charge,
        });
        Outcome {
            value: files
                .registry
                .host_grant(provider, handle, GrantKind::Places as u8),
            ..Outcome::default()
        }
    }
}

/// Write one part of the run's seed to the empty `output`.
///
/// # Safety
/// `grant` is a live Seed. `output` lends a fresh empty Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_seed_read(
    context: *mut Context,
    grant: u64,
    part: u64,
    output: *mut Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let seed = &*(entry::hirsel_core_capability_handle(context, grant) as *const Seed);
        crate::host_ops::install_reply(context, &seed.0[part as usize], output, Outcome::default())
    }
}

/// The OS provider's issue of `PLACES_CALL`, on the host stack.
///
/// # Safety
/// As for [`step`].
unsafe fn issue_call(row: &mut Request, token: u64) -> Step {
    hirsel_rt_kernel::tasks::on_host_stack(
        false,
        #[cfg(feature = "prof")]
        row.site,
        || unsafe { step_call(row, token, true) },
    )
}

/// The OS provider's step for `PLACES_CALL`.
///
/// # Safety
/// The adapter pins the row's Call and designation until delivery or abort.
unsafe fn step_call(row: &mut Request, token: u64, first: bool) -> Step {
    let call = unsafe { &mut *row.path.cast_mut().cast::<Call>() };
    let answer = if first {
        let designation = unsafe { &*(row.handle as *const Designation) };
        let completion = Arc::new(Completion(Mutex::new((Some(Outside::begin()), None))));
        let job = Job {
            frame: std::mem::take(&mut call.frame),
            token,
            completion: completion.clone(),
            end: call.end,
        };
        let refusal = match &designation.service.jobs {
            Jobs::Manager(queue) => queue.send(job).err().map(|_| UNAVAILABLE),
            Jobs::Bound(queue, held) => {
                if held.swap(true, std::sync::atomic::Ordering::AcqRel) {
                    Some(10)
                } else if let Err(e) = queue.try_send(job) {
                    held.store(false, std::sync::atomic::Ordering::Release);
                    Some(match e {
                        mpsc::TrySendError::Disconnected(_) => UNAVAILABLE,
                        mpsc::TrySendError::Full(_) => 10,
                    })
                } else {
                    None
                }
            }
        };
        if refusal.is_none() {
            call.pending = Some(completion);
            None
        } else {
            completion
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0
                .take();
            refusal.map(|tag| (tag, Vec::new()))
        }
    } else {
        #[expect(
            clippy::unwrap_used,
            reason = "a later step follows the first, which set pending"
        )]
        let pending = call.pending.as_ref().unwrap();
        pending
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .1
            .take()
    };
    match answer {
        Some((tag, reply)) => {
            call.reply = reply;
            call.pending = None;
            Step {
                outcome: Outcome {
                    value: u64::from(tag),
                    ..Outcome::default()
                },
                ..Step::default()
            }
        }
        None => Step {
            kind: STEP_PENDING,
            ..Step::default()
        },
    }
}

/// # Safety
/// As for [`step`].
unsafe fn abort_call(row: &mut Request) -> Outcome {
    let call = unsafe { &mut *row.path.cast_mut().cast::<Call>() };
    if let Some(pending) = call.pending.take() {
        pending
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0
            .take();
    }
    Outcome::CANCELLED
}

#[cfg(feature = "unit-check")]
pub fn check_registry_durability_refusal() -> std::io::Result<()> {
    for (request, payload, expected) in [
        (ENSURE, &[0x18][..], true),
        (ENSURE, &[0x18, 0], false),
        (LIST, &[0x18], false),
    ] {
        let (mut client, mut registry) = UnixStream::pair()?;
        registry.write_all(&(payload.len() as u64).to_le_bytes())?;
        registry.write_all(payload)?;
        let response = exchange(&mut client, &[request]);
        if expected {
            assert_eq!(response?, (0x18, Vec::new()));
        } else {
            assert!(matches!(response, Err(e) if e.kind() == std::io::ErrorKind::InvalidData));
        }
    }
    Ok(())
}
