//! Front attachment (docs/spec/launch.md "Ingress rights"): the selected serving child
//! of each group, once its Store is accepted, has the Front end of its stream sent to
//! the ingress Execution with a duplicate of the group's listener. A cutover withdraws
//! the old generation and attaches the new one only after the ingress has answered.
use super::super::ingress::{Ingress, Notice, Route};
use super::super::ready::{Readiness, ReadyEvent};
use super::super::session::{Child, EdgeRefused, Event, Group, Role};
use super::{ChildNotice, ChildSupervisor};
use rustc_hash::FxHashMap;
use std::io;
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// The launcher's end of a serving child's Front stream.
pub(super) enum FrontEnd {
    /// Not a serving child.
    Absent,
    /// Held until the child is selected with an accepted Store.
    Held(UnixStream),
    /// Store accepted. The stream and its declared socket count transfer together.
    Accepted(UnixStream, u64),
    /// Sent to the ingress Execution, which now holds the only host-side copy.
    Sent(u64),
    /// A live certs child waiting for the next ingress challenge.
    Detached(u64),
}

struct Accepting {
    transfer: u64,
    child: Child,
    withdrawing: bool,
}

#[derive(Default)]
pub(super) struct Fronts {
    ingress: Option<Ingress>,
    /// The transfer that accepts on each group's listener.
    accepting: FxHashMap<Group, Accepting>,
    // Readers have no listener and cannot answer a holder Link.
    readers: FxHashMap<u64, Child>,
    /// The certificate rows the running ingress last reported refused, for a host's `Hello`.
    refused: Vec<EdgeRefused>,
    /// Each Link order the ingress has not answered: the caller and its `places` request.
    links: FxHashMap<u64, (Child, u64)>,
}

use super::control::Input;

impl Child {
    pub(in crate::launcher) fn wake_mark(&self, phase: &'static str) {
        if let Role::Serving(generation) = self.role {
            wake_mark(&self.group.name, generation, phase);
        }
    }
}

// Sought keys do not have a generation until the catalog authorizes Start.
pub(super) fn wake_mark(group: &str, generation: u64, phase: &'static str) {
    use hirsel_rt_kernel::wake_phases;
    if wake_phases::enabled() {
        wake_phases::emit_direct(
            "launcher",
            group,
            generation,
            None,
            phase,
            wake_phases::now_ns(),
        );
    }
}

impl Fronts {
    /// The child whose Front the ingress accepts under `transfer`, unless it is
    /// withdrawing: the holder a same-host link to that registration reaches.
    pub(super) fn holder(&self, transfer: u64) -> Option<&Child> {
        self.accepting
            .values()
            .find(|a| a.transfer == transfer && !a.withdrawing)
            .map(|a| &a.child)
    }

    /// Order the ingress to answer `caller`'s `0c` request `n` from its directory, the
    /// Hub having admitted it. None when no ready ingress takes the order.
    pub(super) fn link(&mut self, caller: &Child, n: u64, end: u64, key: &[u8]) -> Option<u64> {
        let ticket = self.ingress.as_mut()?.link(end, key)?;
        self.links.insert(ticket, (caller.clone(), n));
        Some(ticket)
    }

    /// The caller and request a Link order's answer is for, once.
    pub(super) fn unlink(&mut self, ticket: u64) -> Option<(Child, u64)> {
        self.links.remove(&ticket)
    }

    #[cfg(test)]
    pub(super) fn set_accepting(
        &mut self,
        group: Group,
        transfer: u64,
        child: Child,
        withdrawing: bool,
    ) {
        self.accepting.insert(
            group,
            Accepting {
                transfer,
                child,
                withdrawing,
            },
        );
    }
}

impl ChildSupervisor {
    /// The certificate rows the running ingress holds refused.
    pub(in crate::launcher) fn edge_refused(&self) -> &[EdgeRefused] {
        &self.fronts.refused
    }

    pub(in crate::launcher) fn suspend_serving(&mut self, child: &Child) {
        if matches!(child.role, Role::Serving(_)) {
            self.deselect_serving(child);
            self.signal(child, libc::SIGTERM);
        }
    }

    pub(super) fn deselect_serving(&mut self, child: &Child) {
        if self.control.change_front(Input::SuspendFront(child)) {
            self.withdraw_front(&child.group);
        }
    }

    pub(in crate::launcher) fn select_serving(&mut self, child: &Child, cut: u64) {
        if self
            .listener(&child.group)
            .is_some_and(|listener| !listener.retiring)
            && self.control.change_front(Input::SelectFront(child, cut))
        {
            // SelectFront accepted this exact generation synchronously.
            self.attach_selected(&child.group, cut);
        }
    }

    pub(in crate::launcher) fn supervise_ingress(&mut self, ingress: Ingress) {
        self.fronts.ingress = Some(ingress);
    }

    pub(in crate::launcher) fn ingress_timeout(&self) -> Option<Duration> {
        self.fronts.ingress.as_ref().and_then(Ingress::timeout)
    }

    fn attachable(&mut self, child: &Child) -> bool {
        self.children.get(child).is_some_and(|kept| {
            kept.process.as_ref().is_some_and(|process| {
                matches!(process.front, FrontEnd::Accepted(..))
                    && process
                        .endpoint
                        .as_ref()
                        .is_none_or(|conn| !conn.offering_front())
            })
        }) && self
            .control
            .inspect(child)
            .flatten()
            .is_some_and(|row| row.store_accepted)
    }

    pub(super) fn sync_child_front(&mut self, child: &Child) {
        let Role::Reader(generation) = child.role else {
            return self.sync_front(&child.group);
        };
        if !self.attachable(child) {
            return;
        }
        let Some(ingress) = self.fronts.ingress.as_mut().filter(|i| i.ready()) else {
            return;
        };
        let Some(process) = self
            .children
            .get_mut(child)
            .and_then(|k| k.process.as_mut())
        else {
            return;
        };
        let FrontEnd::Accepted(stream, sockets) = &process.front else {
            return;
        };
        match ingress.attach(
            None,
            stream,
            generation,
            *sockets,
            Route::Reader(&child.group.name),
        ) {
            Ok(transfer) => {
                self.fronts.readers.insert(transfer, child.clone());
                process.front = FrontEnd::Sent(*sockets);
            }
            Err(_) => self.signal(child, libc::SIGTERM),
        }
    }

    /// Move the group's Front toward its selected child.
    pub(super) fn sync_front(&mut self, group: &Group) {
        if self
            .listener(group)
            .is_none_or(|listener| listener.retiring)
        {
            return;
        }
        let Some(cut) = self.control.selected(group) else {
            return;
        };
        self.attach_selected(group, cut);
    }

    fn attach_selected(&mut self, group: &Group, cut: u64) {
        let wanted = Child {
            group: group.clone(),
            role: Role::Serving(cut),
        };
        if !self.attachable(&wanted) {
            return;
        }
        let Some(ingress) = self.fronts.ingress.as_mut().filter(|i| i.ready()) else {
            return;
        };
        if let Some(held) = self.fronts.accepting.get_mut(group) {
            if !held.withdrawing {
                ingress.withdraw(held.transfer);
                held.withdrawing = true;
            }
            return;
        }
        let process = self
            .children
            .get_mut(&wanted)
            .and_then(|kept| kept.process.as_mut())
            .expect("attachable");
        let FrontEnd::Accepted(stream, sockets_max) = &process.front else {
            unreachable!("attachable")
        };
        let binding = &self.listeners[group.name.as_str()];
        match ingress.attach(
            binding.socket.as_ref().map(|socket| &socket.listener),
            stream,
            cut,
            *sockets_max,
            Route::Holder(binding.key.as_deref()),
        ) {
            Ok(transfer) => {
                wanted.wake_mark("launcher_front_attached");
                process.front = FrontEnd::Sent(*sockets_max);
                self.fronts.accepting.insert(
                    group.clone(),
                    Accepting {
                        transfer,
                        child: wanted,
                        withdrawing: false,
                    },
                );
            }
            Err(error) => {
                eprintln!("hirsel launcher: cannot attach a Front: {error}");
                // A failed datagram leaves us holding the right. The next ingress
                // can take it without changing the selected certs child.
                if !process.reattach_front {
                    self.signal(&wanted, libc::SIGTERM);
                }
            }
        }
    }

    /// The host's answer about a key the ingress sought. A lost ingress asks again.
    pub(in crate::launcher) fn found_place(&mut self, key: &str, finding: u64) {
        if let Some(ingress) = &mut self.fronts.ingress {
            ingress.found(key, finding);
        }
    }

    /// Keep the catalog's latest edge routing table and relay it to the ingress.
    pub(in crate::launcher) fn set_edge_routes(&mut self, table: Vec<u8>) {
        if let Some(ingress) = &mut self.fronts.ingress {
            ingress.set_routes(table);
        }
    }

    /// The group stops accepting: its listener retires or closes.
    pub(super) fn withdraw_front(&mut self, group: &Group) {
        if let Some(held) = self.fronts.accepting.get_mut(group)
            && !held.withdrawing
            && let Some(ingress) = &mut self.fronts.ingress
        {
            ingress.withdraw(held.transfer);
            held.withdrawing = true;
        }
    }

    /// Withdraw `group`'s Front and stop every live, pending or queued child of `group`
    /// so retiring or closing never leaves a run alive and unregistered (G-131 v1.3 D-9).
    pub(super) fn withdraw_and_stop(&mut self, group: &Group) {
        self.withdraw_front(group);
        let mut live = Vec::new();
        for (child, kept) in &self.children {
            if &child.group == group && kept.process.is_some() && !live.contains(child) {
                live.push(child.clone());
            }
        }
        for child in self.pending.keys().chain(self.start_queue.keys()) {
            if &child.group == group && !live.contains(child) {
                live.push(child.clone());
            }
        }
        for pack in self.named_packs.values() {
            for child in pack.starting.keys().chain(pack.serving.iter()) {
                if &child.group == group && !live.contains(child) {
                    live.push(child.clone());
                }
            }
        }
        for child in live {
            let sig = match child.role {
                Role::Install(_) => libc::SIGKILL,
                _ => libc::SIGTERM,
            };
            self.signal(&child, sig);
        }
    }

    /// A serving child ended: its Front group ends with its stream.
    pub(super) fn front_ended(&mut self, child: &Child) {
        if matches!(child.role, Role::Reader(_)) {
            if let Some(process) = self
                .children
                .get_mut(child)
                .and_then(|k| k.process.as_mut())
            {
                process.front = FrontEnd::Absent;
            }
            if let Some((&transfer, _)) = self.fronts.readers.iter().find(|(_, c)| *c == child) {
                self.fronts.readers.remove(&transfer);
                if let Some(ingress) = &mut self.fronts.ingress {
                    ingress.withdraw(transfer);
                }
            }
            return;
        }
        if self
            .fronts
            .accepting
            .get(&child.group)
            .is_some_and(|held| &held.child == child)
        {
            let held = self.fronts.accepting.remove(&child.group).expect("held");
            if !held.withdrawing
                && let Some(ingress) = &mut self.fronts.ingress
            {
                ingress.withdraw(held.transfer);
            }
            self.sync_front(&child.group);
        }
    }

    fn detach_certs(&mut self, child: &Child) -> bool {
        let Role::Serving(cut) = child.role else {
            return false;
        };
        if self
            .listener(&child.group)
            .is_none_or(|listener| listener.retiring)
            || self.control.selected(&child.group) != Some(cut)
        {
            return false;
        }
        let Some(process) = self
            .children
            .get_mut(child)
            .and_then(|kept| kept.process.as_mut())
            .filter(|process| process.reattach_front)
        else {
            return false;
        };
        let FrontEnd::Sent(sockets_max) = process.front else {
            return false;
        };
        process.front = FrontEnd::Detached(sockets_max);
        true
    }

    fn reattach_certs(&mut self, group: &Group) -> io::Result<()> {
        let Some(cut) = self.control.selected(group) else {
            return Ok(());
        };
        let child = Child {
            group: group.clone(),
            role: Role::Serving(cut),
        };
        let Some(process) = self
            .children
            .get_mut(&child)
            .and_then(|kept| kept.process.as_mut())
        else {
            return Ok(());
        };
        let (FrontEnd::Detached(sockets_max), Some(endpoint)) =
            (&process.front, &mut process.endpoint)
        else {
            return Ok(());
        };
        let (front, place) = UnixStream::pair()?;
        endpoint.offer_front(place)?;
        process.front = FrontEnd::Accepted(front, *sockets_max);
        Ok(())
    }

    /// One launcher turn of the ingress Execution. A selected certs child takes a
    /// new stream. Other children whose only Front stream ended must stop.
    pub(super) fn turn_ingress(
        &mut self,
        poll: &Readiness,
        events: &[ReadyEvent],
        out: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let Some(ingress) = &mut self.fronts.ingress else {
            return Ok(());
        };
        let was_ready = ingress.ready();
        let mut notices = Vec::new();
        let lost = ingress.turn(poll, events, &mut notices)?;
        notices.retain(|notice| match notice {
            Notice::Linked(ticket, answer) => {
                self.place_linked(*ticket, answer, out);
                false
            }
            _ => true,
        });
        if lost {
            // A lost ingress answers none of its Link orders: each caller hears Unavailable.
            let tickets: Vec<u64> = self.fronts.links.keys().copied().collect();
            for ticket in tickets {
                self.place_linked(ticket, &[5], out);
            }
            self.fronts.accepting.clear();
            self.fronts.readers.clear();
            // A new ingress proves every row again and reports its own refusals.
            if !std::mem::take(&mut self.fronts.refused).is_empty() {
                out.push(ChildNotice::Event(Event::EdgeRowsRefused(Vec::new())));
            }
            let held: Vec<Child> = self
                .children
                .iter()
                .filter(|(_, kept)| {
                    kept.process
                        .as_ref()
                        .is_some_and(|process| matches!(process.front, FrontEnd::Sent(_)))
                })
                .map(|(child, _)| child.clone())
                .collect();
            for child in held {
                if !self.detach_certs(&child) {
                    self.signal(&child, libc::SIGTERM);
                }
            }
            return Ok(());
        }
        let ready = self.fronts.ingress.as_ref().is_some_and(Ingress::ready);
        for notice in notices {
            let (transfer, finished, capacity) = match notice {
                Notice::Attached(transfer) => {
                    if hirsel_rt_kernel::wake_phases::enabled()
                        && let Some(child) = self.fronts.holder(transfer)
                    {
                        child.wake_mark("ingress_attach_confirmed");
                    }
                    continue;
                }
                Notice::Linked(..) => continue,
                Notice::Sought(key) => {
                    wake_mark(&key, 0, "launcher_place_sought");
                    out.push(ChildNotice::Event(Event::PlaceSought(key)));
                    continue;
                }
                Notice::RowsRefused(rows) => {
                    for row in rows.iter().filter(|row| !self.fronts.refused.contains(row)) {
                        eprintln!(
                            "hirsel launcher: the ingress refused the certificate row for {} at version {}: {}; it keeps serving its last proven row",
                            row.name, row.version, row.reason
                        );
                    }
                    self.fronts.refused.clone_from(&rows);
                    out.push(ChildNotice::Event(Event::EdgeRowsRefused(rows)));
                    continue;
                }
                Notice::Withdrawn(transfer) => (transfer, false, None),
                Notice::Refused(transfer) | Notice::Ended(transfer) => (transfer, true, None),
                Notice::FrontCapacity(transfer, requested, available) => (
                    transfer,
                    true,
                    Some(super::super::session::Refusal::FrontCapacity {
                        requested,
                        available,
                    }),
                ),
            };
            if let Some(reader) = self.fronts.readers.remove(&transfer) {
                if let Some(reason) = capacity {
                    out.push(ChildNotice::Event(Event::Refused(reader.clone(), reason)));
                }
                self.signal(&reader, libc::SIGTERM);
                continue;
            }
            let Some(group) = self
                .fronts
                .accepting
                .iter()
                .find(|(_, held)| held.transfer == transfer)
                .map(|(group, _)| group.clone())
            else {
                continue;
            };
            let held = self.fronts.accepting.remove(&group).expect("found above");
            // A refused attachment closed both rights, and an ended group closed its
            // Place stream: the child has no Front left.
            if let Some(reason) = capacity {
                out.push(ChildNotice::Event(Event::Refused(
                    held.child.clone(),
                    reason,
                )));
            }
            if finished && !held.withdrawing && !self.detach_certs(&held.child) {
                self.signal(&held.child, libc::SIGTERM);
            }
            self.sync_front(&group);
        }
        if ready && !was_ready {
            let readers: Vec<_> = self
                .children
                .keys()
                .filter(|child| matches!(child.role, Role::Reader(_)))
                .cloned()
                .collect();
            for reader in readers {
                self.sync_child_front(&reader);
            }
            let groups: Vec<Group> = self
                .listeners
                .iter()
                .filter(|(_, l)| !l.retiring)
                .map(|(name, l)| Group {
                    name: name.to_string(),
                    incarnation: l.incarnation,
                })
                .collect();
            for group in groups {
                if let Err(error) = self.reattach_certs(&group) {
                    eprintln!("hirsel launcher: cannot deliver a replacement Front: {error}");
                }
                self.sync_front(&group);
            }
        }
        Ok(())
    }
}
