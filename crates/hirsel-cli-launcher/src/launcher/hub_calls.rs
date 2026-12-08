//! Tickets outlive their Catalog attachment while a Hub execution can still finish work.
//! Both packed and process endpoints report an answer or a confirmed execution exit.
use super::session::{Child, Event, HostCommand, HostReply, HubCall, HubTicket, Role};
use super::{Images, Launcher};
use std::collections::{BTreeMap, btree_map::Entry};

const HUB_CALLS: usize = 32;
const HOST_CALLS: usize = 1024;
// Include the outbound control and lifecycle frames, their codec copies and maximal replies.
const HOST_BYTES: usize = 256 << 20;
const MAX_REPLY: usize = 65537;

struct Flight {
    target: Child,
    bytes: usize,
    cancelled: bool,
}

enum Admission {
    Forward,
    Ignore,
    Refuse(u8),
}

#[derive(Default)]
pub(super) struct HubCalls {
    flights: BTreeMap<HubTicket, Flight>,
    bytes: usize,
    last: Option<HubTicket>,
    previous_session: Option<[u8; 16]>,
    detached: bool,
    inventory_due: bool,
}

impl HubCalls {
    fn release(&mut self, ticket: HubTicket, target: &Child) -> bool {
        let Entry::Occupied(entry) = self.flights.entry(ticket) else {
            return false;
        };
        if &entry.get().target != target {
            return false;
        }
        self.bytes -= entry.remove().bytes;
        true
    }

    fn reserve(&mut self, target: &Child, call: &HubCall) -> Admission {
        if self.detached
            || self.previous_session == Some(call.ticket.session)
            || self.last.is_some_and(|last| {
                call.ticket.session != last.session || call.ticket.sequence <= last.sequence
            })
        {
            // A duplicate is not a terminal answer to the original ticket.
            return Admission::Ignore;
        }
        self.last = Some(call.ticket);
        if !matches!(target.role, Role::Serving(_)) {
            return Admission::Refuse(4);
        }
        if call.arg.len() > 65536 {
            return Admission::Refuse(21);
        }
        match hirsel_rt_kernel::host::clock::monotonic_ns() {
            Some(now) if now >= call.end_ns => return Admission::Refuse(20),
            None => return Admission::Refuse(5),
            _ => (),
        }
        let length = 128
            + call.arg.len()
            + call.source_fence.len()
            + call.source_class.len()
            + call.caller.len()
            + target.group.name.len();
        let bytes = 3 * length + 3 * (MAX_REPLY + target.group.name.len() + 64);
        if self.flights.len() >= HOST_CALLS
            || bytes > HOST_BYTES - self.bytes
            || self
                .flights
                .values()
                .filter(|f| f.target.group == target.group)
                .count()
                >= HUB_CALLS
        {
            return Admission::Refuse(10);
        }
        self.flights.insert(
            call.ticket,
            Flight {
                target: target.clone(),
                bytes,
                cancelled: false,
            },
        );
        self.bytes += bytes;
        Admission::Forward
    }
}

impl<I: Images> Launcher<I> {
    pub(super) fn forward_hub(&mut self, child: Child, command: &HostCommand, call: &HubCall) {
        let refusal = match self.hub_calls.reserve(&child, call) {
            Admission::Ignore => return,
            Admission::Refuse(tag) => tag,
            Admission::Forward if self.supervisor.send_command(&child, command) => return,
            Admission::Forward => {
                self.hub_calls.release(call.ticket, &child);
                5
            }
        };
        self.emit(Event::Placed(
            child,
            HostReply::HubAnswer(call.ticket, vec![refusal]),
        ));
    }

    pub(super) fn cancel_hub(&mut self, child: &Child, ticket: HubTicket) {
        if let Some(flight) = self.hub_calls.flights.get_mut(&ticket)
            && &flight.target == child
            && !flight.cancelled
        {
            flight.cancelled = true;
            self.supervisor
                .send_command(child, &HostCommand::HubCancel(ticket));
        }
    }

    pub(super) fn hub_answer(&mut self, child: Child, ticket: HubTicket, reply: Vec<u8>) {
        if self.hub_calls.release(ticket, &child) && !self.hub_calls.detached {
            self.emit(Event::Placed(child, HostReply::HubAnswer(ticket, reply)));
        }
        self.finish_hub_drain();
    }

    pub(super) fn hub_exited(&mut self, child: &Child) {
        let tickets: Vec<_> = self
            .hub_calls
            .flights
            .iter()
            .filter_map(|(t, f)| (&f.target == child).then_some(*t))
            .collect();
        for ticket in tickets {
            self.hub_answer(child.clone(), ticket, vec![24]);
        }
    }

    pub(super) fn detach_hubs(&mut self, hello: bool) {
        self.hub_calls.inventory_due = hello;
        self.supervisor.abandon_places();
        if !self.hub_calls.detached {
            self.hub_calls.detached = true;
            for (ticket, flight) in &mut self.hub_calls.flights {
                if flight.cancelled {
                    continue;
                }
                flight.cancelled = true;
                self.supervisor
                    .send_command(&flight.target, &HostCommand::HubCancel(*ticket));
            }
        }
        self.finish_hub_drain();
    }

    fn finish_hub_drain(&mut self) {
        if self.hub_calls.inventory_due
            && self.hub_calls.flights.is_empty()
            && self.send_inventory()
        {
            self.hub_calls.inventory_due = false;
            self.hub_calls.detached = false;
            if let Some(last) = self.hub_calls.last.take() {
                self.hub_calls.previous_session = Some(last.session);
            }
        }
    }
}
