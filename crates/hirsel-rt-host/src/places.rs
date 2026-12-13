//! The `places` service client (CAP-4, CAP-5, CAP-7): one `HIRSEL_PLACES` stream
//! per run, its root and narrowed `Places` designations, and the run's `Seed`.
//!
//! A request frame is `u64 len ‖ request ‖ param ‖ scope ‖ template ‖ partition`: `param`
//! is the position of the Hub's `Places` entry parameter, which names the class, the scope
//! is `u64 n` then `n` length-prefixed key prefixes, which the server applies to `list`,
//! the template is `u64 n` (0 or 1) then that many length-prefixed template hashes, the
//! template `places.on` narrowed to, and the partition is `u8 0`, or `u8 1` then the
//! length-prefixed label `places.in_pool` chose. A reply frame is `u64 len ‖ tag u8 ‖
//! payload`. All words are little-endian. A designation refuses with `Denied` before any
//! frame is written: either key outside its prefixes, `remove` or `ensure_from` when
//! ensure-only, `ensure_from` when fork was dropped, `upgrade` with no template,
//! incompatible templates for `ensure`, `ensure_from`, `list` and `upgrade`, `publish`
//! through a partition, or any call once the partition was contradicted.
use crate::{entry, host_file};
use hirsel_core_ids::launch::{GrantKind, exchange};
use hirsel_rt_kernel::{
    Context,
    provider::{Buffer, IoError, Outcome, Request, STEP_PENDING, Step},
    tasks::Outside,
};
use std::{
    io::{Read, Write},
    num::NonZeroU64,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
    time::Instant,
};

/// The answer tags the core `places` module reads.
const OK: u8 = 0;
const FULL: u8 = 1;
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
const PUBLISH: u8 = 5;
const STAGE_ASSETS: u8 = 14;
const UPGRADE: u8 = 6;
const RESOLVE_CUT: u8 = 7;
const ENSURE_FROM: u8 = 8;
/// `narrow`'s `how`: keep a prefix, drop remove and fork, keep a template, drop fork, or
/// keep a manager partition.
const NARROW_PREFIX: u64 = 0;
const NARROW_ENSURE_ONLY: u64 = 1;
const NARROW_TEMPLATE: u64 = 2;
const NARROW_WITHOUT_FORK: u64 = 3;
const NARROW_PARTITION: u64 = 4;

mod bound;
mod call;
mod carrier;
mod delegate;
mod fork;
mod link;
#[cfg(feature = "unit-check")]
mod link_check;
mod relay;
#[cfg(feature = "unit-check")]
mod relay_check;
mod wire;
#[cfg(feature = "unit-check")]
mod wire_check;
#[cfg(feature = "unit-check")]
mod wire_close_check;
#[cfg(feature = "unit-check")]
mod wire_send_check;
pub use bound::hirsel_core_child_call;
use call::{Call, Outgoing};
#[cfg(all(feature = "unit-check", feature = "record"))]
pub use fork::check_cut_recording_refusal;
#[cfg(feature = "unit-check")]
pub use fork::check_management_reply_shapes;
#[cfg(feature = "unit-check")]
pub use link_check::{
    check_cancelled_management_withdraws_unsent_and_drains_in_flight,
    check_dropped_tier0_offer_answers_gone, check_link_carriers, check_numbered_exchanges,
};
#[cfg(feature = "unit-check")]
pub use relay_check::check_split_hub_tier1_relay;
pub use wire::{
    hirsel_core_place_link_accept, hirsel_core_place_link_close, hirsel_core_place_link_open,
    hirsel_core_place_link_recv, hirsel_core_place_link_send,
};
#[cfg(feature = "unit-check")]
pub use wire_check::check_link_ops_225_to_228;
#[cfg(all(feature = "unit-check", feature = "record"))]
pub use wire_check::check_link_ops_recording_refusal;
#[cfg(all(feature = "unit-check", feature = "record"))]
pub use wire_close_check::check_link_close_recording_noop;
#[cfg(feature = "unit-check")]
pub use wire_close_check::{
    check_link_close_both, check_link_close_idempotent_and_unknown, check_link_close_split_half,
};
#[cfg(feature = "unit-check")]
pub use wire_send_check::check_link_send_parking_and_cancel;

type Answer = (u8, Vec<u8>);

/// The run's one attachment and its HC-6 links. Dropping the last designation closes it.
pub(crate) struct Service {
    link: Arc<link::Link>,
    links: Mutex<Links>,
}

/// The run's link ends by ordinal. Opens and accepts share one counter from 1; an ordinal
/// is never reused, and its end lives until the run ends.
#[derive(Default)]
struct Links {
    last: u64,
    ends: std::collections::HashMap<u64, Arc<carrier::Endpoint>>,
}

impl Service {
    fn new(link: Arc<link::Link>) -> Self {
        Self {
            link,
            links: Mutex::default(),
        }
    }

    /// The next ordinal, naming `end`. Assigned as the op retires, never by a helper.
    fn bind(&self, end: carrier::Endpoint) -> u64 {
        let mut links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        links.last += 1;
        let ordinal = links.last;
        links.ends.insert(ordinal, Arc::new(end));
        ordinal
    }

    fn end(&self, ordinal: u64) -> Option<Arc<carrier::Endpoint>> {
        let links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        links.ends.get(&ordinal).cloned()
    }

    /// Close the requested half(es) (`1 = IN`, `2 = OUT`, `3 = BOTH`) of `ordinal`.
    /// Frees the slot immediately once both halves have been closed. Idempotent on
    /// unknown or already-closed ordinals; zero heap allocations.
    fn close_link(&self, ordinal: u64, mask: u8) {
        let mask = mask & carrier::CLOSE_BOTH;
        if mask == 0 {
            return;
        }
        let (end, removed) = {
            let mut links = self
                .links
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(end) = links.ends.get(&ordinal).cloned() else {
                return;
            };
            let both_closed = end.mark_closed(mask);
            let removed = if both_closed {
                links.ends.remove(&ordinal)
            } else {
                None
            };
            (end, removed)
        };
        end.apply_close(mask);
        drop(removed);
        drop(end);
    }

    #[cfg(feature = "unit-check")]
    fn has_link(&self, ordinal: u64) -> bool {
        let links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        links.ends.contains_key(&ordinal)
    }

    #[cfg(feature = "unit-check")]
    fn link_count(&self) -> usize {
        let links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        links.ends.len()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.link.close();
    }
}

/// A waiting task's answer, and the descriptor that rode on it.
pub struct Completion(
    Mutex<(Option<Outside>, Option<Answer>)>,
    Mutex<Option<std::os::fd::OwnedFd>>,
);

impl Completion {
    fn new() -> Arc<Self> {
        Arc::new(Self(
            Mutex::new((Some(Outside::begin()), None)),
            Mutex::new(None),
        ))
    }
}

/// A seed read before the attachment's helpers start.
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
    if !valid_management_reply(frame.first().copied(), tag, &reply) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok((tag, reply))
}

fn valid_management_reply(request: Option<u8>, tag: u8, reply: &[u8]) -> bool {
    match request {
        Some(ENSURE_FROM) => fork::valid_fork_reply(tag, reply),
        Some(RESOLVE_CUT) => fork::valid_resolve_cut_reply(tag, reply),
        _ if tag == FULL => valid_full(reply),
        Some(ENSURE) if tag == 0x18 => reply.is_empty(),
        _ => tag <= LAST_TAG,
    }
}

/// A `Full` payload: a `places.Limit` kind, `Class` 0 through `AssetBytes` 14, then its bound,
/// which fits a u32 for `Class`, `KeyBytes`, `SeedBytes`, `Templates` and `Pools`.
fn valid_full(body: &[u8]) -> bool {
    let [kind @ 0..=14, bound @ ..] = body else {
        return false;
    };
    let Ok(word) = <[u8; 8]>::try_from(bound) else {
        return false;
    };
    !matches!(kind, 0 | 2..=4 | 13) || u32::try_from(u64::from_le_bytes(word)).is_ok()
}

fn take_field<'a>(body: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (word, rest) = body.split_first_chunk::<8>()?;
    let len = usize::try_from(u64::from_le_bytes(*word)).ok()?;
    let (value, rest) = rest.split_at_checked(len)?;
    *body = rest;
    Some(value)
}

/// A `Places` grant: the service, whether removal and fork are kept, every prefix a key
/// must start with, every template it was narrowed to, and its manager partition.
pub(crate) struct Designation {
    service: Arc<Service>,
    param: u64,
    slot: Slot,
    removes: bool,
    forks: bool,
    prefixes: Vec<Vec<u8>>,
    templates: Vec<Vec<u8>>,
    partition: Partition,
}

/// The partition `places.in_pool` kept: none, one label, or `Contradicted` once a label was
/// invalid, a second one differed, or the grant was delegated, so that nothing is left.
#[derive(Clone, PartialEq)]
enum Partition {
    Any,
    Label(Vec<u8>),
    Contradicted,
}

/// A partition label: 1–64 bytes of `[a-z0-9][a-z0-9_-]*`, with no folding.
fn partition_label(label: &[u8]) -> bool {
    let plain = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    match label {
        [first, rest @ ..] => {
            plain(first) && rest.len() < 64 && rest.iter().all(|b| plain(b) || b"_-".contains(b))
        }
        [] => false,
    }
}

#[derive(Clone)]
enum Slot {
    Manager,
    Called(Option<Arc<[u8]>>),
    Hub {
        serving: bool,
    },
    ChildCall,
    /// The run's attachment for op 228 (`places.accept`) when no `Places`, `Hub` or
    /// `ChildCall` grant is present; refuses management and link-open calls.
    Accept,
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
        match self.partition {
            Partition::Contradicted => return false,
            Partition::Label(_) if matches!(request.first(), Some(&PUBLISH | &STAGE_ASSETS)) => {
                return false;
            }
            _ => {}
        }
        match request {
            [ENSURE_FROM, body @ ..] => {
                self.forks
                    && self.template().is_some()
                    && fork::fork_keys(body).is_some_and(|(dst, src)| keyed(dst) && keyed(src))
            }
            [RESOLVE_CUT, body @ ..] => {
                self.forks
                    && self.template().is_some()
                    && fork::resolve_cut_key(body).is_some_and(keyed)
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
        match &self.partition {
            Partition::Label(label) => {
                frame.push(1);
                frame.extend_from_slice(&(label.len() as u64).to_le_bytes());
                frame.extend_from_slice(label);
            }
            _ => frame.push(0),
        }
        frame
    }

    fn charge(&self) -> u64 {
        let bytes: u64 = self
            .prefixes
            .iter()
            .chain(&self.templates)
            .chain(match &self.partition {
                Partition::Label(label) => Some(label),
                _ => None,
            })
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
/// the run's attachment designation for `Args`, and the owner that pins them through
/// the run.
pub(crate) struct Started {
    pub(crate) handles: Vec<u64>,
    pub(crate) attachment: u64,
    /// The Runner's end of a split Hub's launcher stream, behind the relay.
    pub(crate) upstream: Option<std::os::fd::OwnedFd>,
    _owner: Box<dyn Send + Sync>,
}

/// Start the client over the launcher's stream for a run with `requirements`. A split
/// Hub (`split_hub_places`) passes its launcher stream as `upstream`: the relay takes it,
/// and the Runner's end comes back in [`Started::upstream`].
pub(crate) fn start(
    stream: std::os::fd::OwnedFd,
    upstream: Option<std::os::fd::OwnedFd>,
    requirements: &[hirsel_rt_kernel::entry::Requirement],
    launch: &hirsel_core_ids::launch::Metadata,
) -> Result<Started, &'static str> {
    let seed = requirements.iter().any(|r| r.is(GrantKind::Seed));
    if requirements.iter().any(|r| r.bound_child_call())
        && (launch.serving_generation() == 0
            || launch.caller_birth().is_some()
            || launch.classes().is_empty())
    {
        return Err("ChildCall requires a serving root with an installed manager class");
    }
    let needs_birth = requirements
        .iter()
        .any(|r| r.called_places() || r.bound_hub());
    let partition = if !needs_birth {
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
    let params = requirements
        .iter()
        .enumerate()
        .filter_map(|(n, r)| {
            let slot = if r.called_places() {
                Slot::Called(partition.clone())
            } else if r.manager_places() {
                Slot::Manager
            } else if r.bound_child_call() {
                Slot::ChildCall
            } else if r.bound_hub() {
                Slot::Hub {
                    serving: partition.is_some(),
                }
            } else {
                return None;
            };
            Some((n as u64, slot))
        })
        .collect();
    let relayed = upstream
        .map(|upstream| {
            let pair = carrier::relay_pair();
            relay::start(upstream, pair).map(|runner| (pair, runner))
        })
        .transpose()
        .map_err(|_| "the places relay did not start")?;
    let (pair, upstream) = relayed.unzip();
    let binding = Binding::start(stream.into(), params, seed, launch.source_window, pair)?;
    let mut roots = binding.places.iter();
    #[expect(
        clippy::unwrap_used,
        reason = "start makes one root per Places parameter and a seed when one is required"
    )]
    let handles = requirements
        .iter()
        .filter(|r| r.uses_places_stream())
        .map(|r| match r.grant() {
            Some(GrantKind::Places | GrantKind::Hub | GrantKind::ChildCall) => {
                roots.next().unwrap().handle()
            }
            _ => binding.seed.as_ref().unwrap().handle(),
        })
        .collect();
    let attachment = binding
        .places
        .first()
        .or(binding.accept.as_ref())
        .map_or(0, |d| d.handle());
    Ok(Started {
        handles,
        attachment,
        upstream,
        _owner: Box::new(binding),
    })
}

/// The run's root designations, one per `Places` parameter in order, an attachment
/// designation for accept-only runs, and its seed, pinned through the run.
struct Binding {
    places: Vec<Box<Designation>>,
    accept: Option<Box<Designation>>,
    seed: Option<Box<Seed>>,
}

impl Binding {
    /// Take the launcher's stream. A run with a `Seed` grant reads its seed before
    /// `main`; a refused or broken fetch is a startup error.
    fn start(
        stream: UnixStream,
        params: Vec<(u64, Slot)>,
        seed: bool,
        window: hirsel_core_ids::launch::exchange::SourceWindow,
        relay: Option<u64>,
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
        let service = Arc::new(Service::new(
            link::Link::start(stream, window, relay)
                .map_err(|_| "the places helpers did not start")?,
        ));
        let (places, accept) = if params.is_empty() {
            (
                Vec::new(),
                Some(Box::new(Designation {
                    service,
                    param: 0,
                    slot: Slot::Accept,
                    removes: false,
                    forks: false,
                    prefixes: Vec::new(),
                    templates: Vec::new(),
                    partition: Partition::Any,
                })),
            )
        } else {
            let places = params
                .into_iter()
                .map(|(param, slot)| {
                    Box::new(Designation {
                        service: service.clone(),
                        param,
                        slot,
                        removes: true,
                        forks: true,
                        prefixes: Vec::new(),
                        templates: Vec::new(),
                        partition: Partition::Any,
                    })
                })
                .collect();
            (places, None)
        };
        Ok(Self {
            places,
            accept,
            seed,
        })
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
    issue: call::issue_call,
    step: call::step_call,
    abort: call::abort_call,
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
        if matches!(
            designation.slot,
            Slot::Hub { .. } | Slot::ChildCall | Slot::Accept
        ) {
            return Outcome {
                value: DENIED,
                ..Outcome::default()
            };
        }
        // A delegated call keeps its own wire, so only a contradicted partition stops it.
        let called = matches!(designation.slot, Slot::Called(_));
        if designation.partition == Partition::Contradicted
            || (!called && !designation.admits(request))
        {
            return Outcome {
                value: DENIED,
                ..Outcome::default()
            };
        }
        // Tag 7 (`RESOLVE_CUT`) and selector 3 (`ForkAt::Cut`) are not taped and fail
        // closed with `Unavailable` under recording before any frame is sent.
        #[cfg(feature = "record")]
        {
            let provider = *entry::hirsel_core_capability_provider(context, grant);
            if hirsel_rt_kernel::recording::owns(&provider) && fork::cut_surface_request(request) {
                return Outcome {
                    value: u64::from(UNAVAILABLE),
                    ..Outcome::default()
                };
            }
        }
        let outgoing = if called {
            match delegate::frame(designation, request) {
                Ok(argument) => Outgoing::Numbered {
                    slot: designation.param,
                    timeout_ms: 10_000,
                    child: None,
                    argument,
                    end: Instant::now() + std::time::Duration::from_secs(10),
                },
                Err(tag) => {
                    return Outcome {
                        value: u64::from(tag),
                        ..Outcome::default()
                    };
                }
            }
        } else {
            Outgoing::Management(designation.frame(request))
        };
        send_frame(
            context,
            designation,
            grant,
            outgoing,
            called.then(|| request[0]),
            output,
            site,
        )
    }
}

/// # Safety
/// The running execution owns the Hub handle and the two value carriers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_hub_call(
    context: *mut Context,
    grant: u64,
    input: *const hirsel_rt_kernel::process::View,
    timeout_ms: u32,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    let start = Instant::now();
    unsafe {
        let d = designation(context, grant);
        if !matches!(d.slot, Slot::Hub { serving: true }) {
            return Outcome {
                value: DENIED,
                ..Outcome::default()
            };
        }
        let input = *input;
        if timeout_ms == 0 || input.len > 65_536 {
            return Outcome {
                value: if timeout_ms == 0 { 20 } else { 21 },
                ..Outcome::default()
            };
        }
        let timeout = timeout_ms.min(10_000);
        let end = start + std::time::Duration::from_millis(u64::from(timeout));
        let arg = if input.len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(input.data, input.len)
        };
        let outgoing = Outgoing::Numbered {
            slot: d.param,
            timeout_ms: timeout,
            child: None,
            argument: arg.to_vec(),
            end,
        };
        send_frame(context, d, grant, outgoing, None, output, site)
    }
}

unsafe fn send_frame(
    context: *mut Context,
    designation: &Designation,
    grant: u64,
    outgoing: Outgoing,
    delegate_op: Option<u8>,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let numbered = matches!(outgoing, Outgoing::Numbered { .. });
        let mut call = Call::new(outgoing);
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
                value: if numbered { 24 } else { u64::from(UNAVAILABLE) },
                ..Outcome::default()
            };
        }
        if let Some(op) = delegate_op
            && outcome.value == 0
        {
            let Some((tag, payload)) = delegate::answer(op, &call.reply) else {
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
/// drops only `ensure_from` (3), or keeps the manager partition `with` (4).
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
        let mut partition = parent.partition.clone();
        match how {
            NARROW_PREFIX if !with.is_empty() => prefixes.push(with),
            NARROW_TEMPLATE => templates.push(with),
            NARROW_PARTITION => {
                // A delegated grant's Room comes from its caller, never from a label.
                let admitted = matches!(parent.slot, Slot::Manager) && partition_label(&with);
                partition = match partition {
                    Partition::Any if admitted => Partition::Label(with),
                    Partition::Label(held) if admitted && held == with => Partition::Label(held),
                    _ => Partition::Contradicted,
                };
            }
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
            partition,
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
