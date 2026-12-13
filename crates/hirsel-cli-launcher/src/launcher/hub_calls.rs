use super::session::{Child, Event, HostCommand, HostReply, HubTicket, Role};
use super::{Images, Launcher};
use std::collections::{BTreeMap, btree_map::Entry};

const HUB_CALLS: usize = 32;
const HOST_CALLS: usize = 1024;
const HOST_BYTES: usize = 256 << 20;
const MAX_REPLY: usize = 65537;

struct Flight {
    target: Child,
    bytes: usize,
    cancelled: bool,
}

pub(super) struct Ask {
    ticket: HubTicket,
    arg: usize,
    end_ns: u64,
    frame: usize,
}

impl Ask {
    pub(super) fn of(command: &HostCommand) -> Option<Self> {
        match command {
            HostCommand::HubCall(call) => Some(Self {
                ticket: call.ticket,
                arg: call.arg.len(),
                end_ns: call.end_ns,
                frame: 128 + call.source_fence.len() + call.source_class.len() + call.caller.len(),
            }),
            HostCommand::HubLink(link) => Some(Self {
                ticket: link.ticket,
                arg: link.packet.len(),
                end_ns: link.end_ns,
                frame: 128
                    + link
                        .source
                        .as_ref()
                        .map_or(0, |s| s.caller.len() + s.class_name.len() + s.fence.len()),
            }),
            HostCommand::ChildCall(call) => Some(Self {
                ticket: call.ticket,
                arg: call.arg.len(),
                end_ns: call.end_ns,
                frame: 320
                    + call.stamp.source.group.0.len()
                    + call.stamp.class.class_name.len()
                    + call.stamp.class.fence.len()
                    + call.stamp.birth.len()
                    + call.target.group.0.len(),
            }),
            _ => None,
        }
    }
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

    fn reserve(&mut self, target: &Child, call: &Ask) -> Admission {
        if self.detached
            || self.previous_session == Some(call.ticket.session)
            || self.last.is_some_and(|last| {
                call.ticket.session != last.session || call.ticket.sequence <= last.sequence
            })
        {
            return Admission::Ignore;
        }
        self.last = Some(call.ticket);
        if !matches!(target.role, Role::Serving(_)) {
            return Admission::Refuse(4);
        }
        if call.arg > 65536 {
            return Admission::Refuse(21);
        }
        match hirsel_rt_kernel::host::clock::monotonic_ns() {
            Some(now) if now >= call.end_ns => return Admission::Refuse(20),
            None => return Admission::Refuse(5),
            _ => (),
        }
        let length = call.frame + call.arg + target.group.name.len();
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
    pub(super) fn read_hub_bindings(&mut self, child: Child) {
        let table = self
            .supervisor
            .hub_bindings
            .get(&child)
            .map(|table| table.bytes.clone())
            .unwrap_or_default();
        self.emit(Event::InstalledHubBindings(child, table));
    }

    pub(super) fn forward_hub(&mut self, child: Child, command: &HostCommand, call: Ask) {
        let refusal = match self.hub_calls.reserve(&child, &call) {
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
            HostReply::CallAnswer(call.ticket, vec![refusal]),
        ));
    }

    pub(super) fn cancel_hub(&mut self, child: &Child, ticket: HubTicket) {
        if let Some(flight) = self.hub_calls.flights.get_mut(&ticket)
            && &flight.target == child
            && !flight.cancelled
        {
            flight.cancelled = true;
            self.supervisor
                .send_command(child, &HostCommand::CallCancel(ticket));
        }
    }

    pub(super) fn hub_answer(&mut self, child: Child, ticket: HubTicket, reply: Vec<u8>) {
        if self.hub_calls.release(ticket, &child) && !self.hub_calls.detached {
            self.emit(Event::Placed(child, HostReply::CallAnswer(ticket, reply)));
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
                    .send_command(&flight.target, &HostCommand::CallCancel(*ticket));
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
