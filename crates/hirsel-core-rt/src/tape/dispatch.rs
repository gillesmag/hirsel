//! Tape-provider operations installed at first use.
use super::{Cell, cell_of};
use hirsel_rt_kernel::{
    provider::{Provider, Request, Step},
    recording::group::Group,
};
use std::ptr;

pub(super) trait Hooks: Sync {
    fn source(&self, cell: &Cell, handle: u64) -> Option<(Provider, u64)>;
    fn net_rules(&self, cell: &Cell, handle: u64) -> u64;
    fn exec_rules(
        &self,
        cell: &Cell,
        key: u64,
    ) -> Option<std::sync::Arc<hirsel_core_net::exec::ExecRules>>;
    fn narrow_exec(
        &self,
        cell: &'static Cell,
        parent: u64,
        inner: Option<u64>,
        rules: hirsel_core_net::exec::ExecRules,
    ) -> u64;
    fn narrow_net(&self, cell: &'static Cell, parent: u64, rules: u64) -> (u64, Group);
    unsafe fn issue(&self, cell: &Cell, request: *mut Request, token: u64) -> Step;
}

const ISSUE: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Step = issue;

#[unsafe(export_name = "hirsel_rt_recording_owns")]
pub(crate) fn owns(provider: &Provider) -> bool {
    ptr::fn_addr_eq(provider.issue, ISSUE)
}

/// The source of a substituted capability, present only during recording.
#[unsafe(export_name = "hirsel_rt_recording_source")]
pub(crate) fn source(provider: &Provider, handle: u64) -> Option<(Provider, u64)> {
    let cell = cell_of(provider.state);
    cell.hooks.source(cell, handle)
}

/// The source rules in Record or the inert snapshot (or its intersection)
/// in Replay. A CLI Net grant stays live through the run's cleanup.
#[unsafe(export_name = "hirsel_rt_recording_net_rules")]
pub(crate) fn net_rules(provider: &Provider, handle: u64) -> u64 {
    let cell = cell_of(provider.state);
    cell.hooks.net_rules(cell, handle)
}

#[unsafe(export_name = "hirsel_rt_recording_exec_rules")]
pub(crate) fn exec_rules(
    provider: &Provider,
    handle: u64,
) -> Option<std::sync::Arc<hirsel_core_net::exec::ExecRules>> {
    let cell = cell_of(provider.state);
    cell.hooks.exec_rules(cell, handle)
}

#[unsafe(export_name = "hirsel_rt_recording_narrow_exec")]
pub(crate) fn narrow_exec(
    provider: &Provider,
    parent: u64,
    inner: Option<u64>,
    rules: hirsel_core_net::exec::ExecRules,
) -> u64 {
    let cell = cell_of(provider.state);
    cell.hooks.narrow_exec(cell, parent, inner, rules)
}

/// Successful local narrowing assigns the child ordinal in commit order.
#[unsafe(export_name = "hirsel_rt_recording_narrow_net")]
pub(crate) fn narrow_net(provider: &Provider, parent: u64, rules: u64) -> (u64, Group) {
    let cell = cell_of(provider.state);
    cell.hooks.narrow_net(cell, parent, rules)
}

/// Also identifies tape providers without retaining their issue implementation.
#[inline(never)]
pub(super) unsafe extern "C" fn issue(state: *mut u8, request: *mut Request, token: u64) -> Step {
    let cell = cell_of(state);
    // SAFETY: the provider driver pins the request for the duration of the call.
    unsafe { cell.hooks.issue(cell, request, token) }
}
