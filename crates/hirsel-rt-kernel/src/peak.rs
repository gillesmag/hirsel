//! Optional MEM-19 balances and native backing observations. Shipping builds
//! omit the module and all hooks. An active observer follows its running unit across workers.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::context;
use crate::{Context, funding::Funding, object_abi, region};
use hirsel_core_layout::abi_layout;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fmt::Write,
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Figures {
    pub charged: u64,
    pub retained: u64,
    pub slack: u64,
}
impl Figures {
    fn include(&mut self, value: Self) {
        self.charged = self.charged.max(value.charged);
        self.retained = self.retained.max(value.retained);
        self.slack = self.slack.max(value.slack);
    }
    #[expect(clippy::unwrap_used, reason = "writing a String never fails")]
    fn json(self, out: &mut String, prefix: &str) {
        write!(
            out,
            "\"{prefix}charged_bytes\":{},\"{prefix}retained_bytes\":{},\"{prefix}slack_bytes\":{}",
            self.charged, self.retained, self.slack
        )
        .unwrap();
    }
}
struct Phase {
    /// The harness's label bytes; `json` escapes them on write (`label_text`).
    name: Vec<u8>,
    current: Figures,
    peak: Figures,
}
struct Region {
    pointer: *const region::Region,
    reserved: u64,
    slack: u64,
}
pub struct Observation {
    root: Funding,
    allowance: Option<u64>,
    pub current: Figures,
    peak: Figures,
    phase_peak: Figures,
    allocations: BTreeMap<usize, usize>,
    regions: BTreeMap<usize, Region>,
    phases: Vec<Phase>,
}
impl Observation {
    pub fn sample(&mut self) {
        self.current.charged = self
            .allowance
            .unwrap_or_else(|| self.root.observation_capacity())
            .wrapping_sub(self.root.available());
        self.peak.include(self.current);
        self.phase_peak.include(self.current);
    }
    pub fn refresh_regions(&mut self, borrowed: Option<usize>) {
        for (&key, r) in &mut self.regions {
            if Some(key) != borrowed {
                // SAFETY: opaque ABI regions stay pinned and live until removal.
                // Emitted checkpoints have no Rust region borrow in progress;
                // a runtime region method supplies its own tail instead of aliasing it.
                let region = unsafe { &*r.pointer };
                r.slack = region.slack() as u64;
            }
        }
        self.current.slack = self.regions.values().map(|r| r.slack).sum();
    }
    fn checkpoint(&mut self, name: &[u8]) {
        self.refresh_regions(None);
        self.sample();
        self.phases.push(Phase {
            name: name.into(),
            current: self.current,
            peak: self.phase_peak,
        });
        self.phase_peak = self.current;
    }
    fn json(&self) -> String {
        let mut out = format!(
            "{{\"observation_mode\":true,\"metric_version\":2,\"peak_root_reserved_bytes\":{},",
            self.peak.charged
        );
        self.current.json(&mut out, "");
        out.push(',');
        self.peak.json(&mut out, "peak_");
        out.push_str(",\"charged_scope\":\"MEM-19 root reservations including bounds/tasks/grants/startup\",\"retained_scope\":\"live backing requests, not RSS or freed allocator arenas\",\"slack_scope\":\"unassigned region chunk tails, not capacity-length or trim waste\",\"phases\":[");
        for (i, phase) in self.phases.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            out.push_str("{\"name\":");
            json_string(&mut out, &label_text(&phase.name));
            out.push(',');
            phase.current.json(&mut out, "");
            out.push(',');
            phase.peak.json(&mut out, "peak_");
            out.push('}');
        }
        out.push_str("]}\n");
        out
    }
}
/// A label's bytes as text, one to one: UTF-8 stays itself except that `\`
/// doubles, and each byte that is not UTF-8 is written `\xNN`.
fn label_text(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c == '\\' {
                text.push('\\');
            }
            text.push(c);
        }
        for &byte in chunk.invalid() {
            text.extend(byte.escape_ascii().map(char::from));
        }
    }
    text
}
#[expect(clippy::unwrap_used, reason = "writing a String never fails")]
fn json_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
}
thread_local! {
    static THREAD_STACK: Stack = const { Stack(RefCell::new(Vec::new())) };
    pub static LAST: Cell<u64> = const { Cell::new(0) };
    pub static LAST_REPORT: RefCell<String> = const { RefCell::new(String::new()) };
    static STACK_LIKE: Cell<bool> = const { Cell::new(false) };
}
// When a program launches inside the unit pool, the root unit finishes on a
// worker thread while the launcher's exit report runs on the main thread.
static UNIT_LAST: std::sync::Mutex<(u64, String)> = std::sync::Mutex::new((0, String::new()));
#[derive(Default)]
pub(crate) struct Stack(RefCell<Vec<Observation>>);

pub fn with_active<R>(f: impl FnOnce(&RefCell<Vec<Observation>>) -> R) -> R {
    if let Some(unit) = crate::units::running() {
        f(&unit.observations.0)
    } else {
        THREAD_STACK.with(|stack| f(&stack.0))
    }
}

/// While held, a backing request stands in for a task stack and is not
/// retained backing: a stack is not one, and whether a waiting task keeps its
/// stack is not observable (tasks.md, "Every charged byte has one payer").
pub(crate) struct StackLike(());
impl StackLike {
    pub(crate) fn hold() -> Self {
        STACK_LIKE.set(true);
        Self(())
    }
}
impl Drop for StackLike {
    fn drop(&mut self) {
        STACK_LIKE.set(false);
    }
}
/// Retains the original root through forwarding; restores nested host observations.
pub struct Run(std::marker::PhantomData<std::rc::Rc<()>>);
impl Run {
    pub fn start(context: &Context) -> Self {
        Self::begin(context, None)
    }
    /// Sample fixtures exclude prepaid process startup and close this interval
    /// before releasing it. Shipping reports always observe the complete root.
    #[cfg(feature = "testing")]
    pub fn start_test_interval(context: &Context) -> Self {
        Self::begin(context, Some(context.available()))
    }
    fn begin(context: &Context, allowance: Option<u64>) -> Self {
        with_active(|active| {
            active.borrow_mut().push(Observation {
                root: context.current.clone(),
                allowance,
                current: Figures::default(),
                peak: Figures::default(),
                phase_peak: Figures::default(),
                allocations: BTreeMap::new(),
                regions: BTreeMap::new(),
                phases: Vec::new(),
            })
        });
        LAST.set(0);
        LAST_REPORT.with(|report| report.borrow_mut().clear());
        if crate::units::running().is_some() {
            let mut last = UNIT_LAST
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            last.0 = 0;
            last.1.clear();
        }
        checkpoint(b"run_start");
        Self(std::marker::PhantomData)
    }
}
impl Drop for Run {
    #[expect(clippy::unwrap_used, reason = "a run pops its own frame")]
    fn drop(&mut self) {
        with_active(|active| {
            let mut observation = active.borrow_mut().pop().unwrap();
            observation.checkpoint(b"run_end");
            let json = observation.json();
            LAST.set(observation.peak.charged);
            if crate::units::running().is_some() {
                let mut last = UNIT_LAST
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                last.0 = observation.peak.charged;
                last.1.clone_from(&json);
            }
            LAST_REPORT.with(|report| *report.borrow_mut() = json);
        });
    }
}
#[inline]
pub fn sample() {
    with_active(|active| {
        if let Some(o) = active.borrow_mut().last_mut() {
            o.sample();
        }
    });
}
pub fn checkpoint(name: &[u8]) {
    with_active(|active| {
        if let Some(o) = active.borrow_mut().last_mut() {
            o.checkpoint(name);
        }
    });
}
pub(crate) fn allocated(pointer: *const u8, bytes: usize) {
    if STACK_LIKE.get() {
        return;
    }
    with_active(|active| {
        if let Some(o) = active.borrow_mut().last_mut() {
            o.allocations.insert(pointer.addr(), bytes);
            o.current.retained += bytes as u64;
            o.sample();
        }
    });
}
pub(crate) fn resized(pointer: *const u8, bytes: usize) {
    with_active(|active| {
        for o in active.borrow_mut().iter_mut().rev() {
            if let Some(size) = o.allocations.get_mut(&pointer.addr()) {
                o.current.retained = o.current.retained - *size as u64 + bytes as u64;
                *size = bytes;
                o.sample();
                break;
            }
        }
    });
}
pub(crate) fn deallocated(pointer: *const u8) {
    with_active(|active| {
        // A nested host run can release backing allocated by an enclosing run.
        // Attribute that free to its owning observation, not the current one.
        for o in active.borrow_mut().iter_mut().rev() {
            if let Some(bytes) = o.allocations.remove(&pointer.addr()) {
                o.current.retained -= bytes as u64;
                o.sample();
                break;
            }
        }
    });
}
/// # Safety
/// ABI region is pinned until Drop; its cursor/end remain live at each sample.
pub(crate) unsafe fn region_open(pointer: *const region::Region) {
    with_active(|active| {
        if let Some(o) = active.borrow_mut().last_mut() {
            o.regions.insert(
                pointer.addr(),
                Region {
                    pointer,
                    reserved: 0,
                    slack: 0,
                },
            );
            o.sample();
        }
    });
}
pub(crate) fn region_refill(region: &region::Region, chunk: usize) {
    let key = std::ptr::from_ref(region).addr();
    with_active(|active| {
        for o in active.borrow_mut().iter_mut().rev() {
            if let Some(r) = o.regions.get_mut(&key) {
                r.reserved += chunk as u64;
                r.slack = region.slack() as u64;
                o.current.retained += chunk as u64;
                o.refresh_regions(Some(key));
                o.sample();
                break;
            }
        }
    });
}
pub(crate) fn region_close(pointer: *const region::Region) {
    with_active(|active| {
        for o in active.borrow_mut().iter_mut().rev() {
            if let Some(r) = o.regions.remove(&pointer.addr()) {
                o.current.retained -= r.reserved;
                o.refresh_regions(None);
                o.sample();
                break;
            }
        }
    });
}
/// Samples an emitted debit. No status/admission/refund delivery/event.
#[cfg(feature = "charge-observation")]
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_observe_charge() {
    with_active(|active| {
        if let Some(o) = active.borrow_mut().last_mut() {
            o.refresh_regions(None);
            o.sample();
        }
    });
}
/// Last completed run's root peak reservation, including bound/task/grant reserves.
#[cfg(feature = "charge-observation")]
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_peak_charge() -> u64 {
    let last = LAST.get();
    if last != 0 {
        last
    } else {
        UNIT_LAST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0
    }
}
/// Borrow the last completed report's UTF-8 bytes until an observed run next
/// starts or completes on this worker. No admission/event/failure status. `len` is an out pointer.
/// # Safety
/// `len` points to writable usize storage; caller does not mutate the returned bytes.
#[cfg(feature = "charge-observation")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_memory_report(len: *mut usize) -> *const u8 {
    LAST_REPORT.with(|report| {
        let mut report = report.borrow_mut();
        if report.is_empty() {
            let unit = UNIT_LAST
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !unit.1.is_empty() {
                report.clone_from(&unit.1);
            }
        }
        let text = if report.is_empty() {
            EMPTY_REPORT
        } else {
            &report
        };
        // SAFETY: caller supplies the writable length destination.
        unsafe {
            *len = text.len();
        }
        text.as_ptr()
    })
}
#[cfg(feature = "charge-observation")]
const EMPTY_REPORT: &str = "{\"observation_mode\":true,\"metric_version\":2,\"peak_root_reserved_bytes\":0,\"charged_bytes\":0,\"retained_bytes\":0,\"slack_bytes\":0,\"peak_charged_bytes\":0,\"peak_retained_bytes\":0,\"peak_slack_bytes\":0,\"phases\":[]}\n";
/// Record a native harness phase endpoint and start the next peak interval.
/// No language operation, admission, refund delivery or scheduler event.
/// # Safety
/// `name` borrows `len` readable bytes for the duration of this call.
#[cfg(feature = "charge-observation")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_memory_checkpoint(name: *const u8, len: usize) {
    // SAFETY: the native harness provides a live label view.
    checkpoint(unsafe { std::slice::from_raw_parts(name, len) });
}
