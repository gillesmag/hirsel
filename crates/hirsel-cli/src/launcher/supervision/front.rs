//! Front attachment (docs/spec/launch.md "Ingress rights"): the selected serving child
//! of each group, once its Store is accepted, has the Front end of its stream sent to
//! the ingress Execution with a duplicate of the group's listener. A cutover withdraws
//! the old generation and attaches the new one only after the ingress has answered.
use super::super::ingress::{Ingress, Notice};
use super::super::ready::{Readiness, ReadyEvent};
use super::super::session::{Child, Event, Group, Role};
use super::{ChildNotice, ChildSupervisor};
use rustc_hash::FxHashMap;
use std::io;
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// The key under which a group's Place is reachable below `/place/<key>/`: its name,
/// when the name is 1 to 128 bytes of ASCII letters, digits, `-`, `.`, `_` and `~`. A group
/// with any other name serves only its own listener.
fn place_key(name: &str) -> Option<&str> {
    let routable = (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'));
    routable.then_some(name)
}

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
}

impl ChildSupervisor {
    pub(in crate::launcher) fn suspend_serving(&mut self, child: &Child) {
        if let Role::Serving(generation) = child.role {
            if let Some(listener) = self.listener_mut(&child.group)
                && listener.selected() == Some(generation)
            {
                listener.clear_selection();
                self.withdraw_front(&child.group);
            }
            self.signal(child, libc::SIGTERM);
        }
    }

    pub(in crate::launcher) fn select_serving(&mut self, child: &Child, cut: u64) {
        if child.role == Role::Serving(cut)
            && let Some(listener) = self.listener_mut(&child.group)
            && !listener.retiring
            && listener.selected().is_none_or(|held| held <= cut)
        {
            listener.set_selected(cut);
            self.sync_front(&child.group);
        }
    }

    pub(in crate::launcher) fn supervise_ingress(&mut self, ingress: Ingress) {
        self.fronts.ingress = Some(ingress);
    }

    pub(in crate::launcher) fn ingress_timeout(&self) -> Option<Duration> {
        self.fronts.ingress.as_ref().and_then(Ingress::timeout)
    }

    fn attachable(&self, child: &Child) -> bool {
        self.children.get(child).is_some_and(|kept| {
            kept.state.store_accepted
                && kept.process.as_ref().is_some_and(|process| {
                    matches!(process.front, FrontEnd::Accepted(..))
                        && process
                            .endpoint
                            .as_ref()
                            .is_none_or(|conn| !conn.offering_front())
                })
        })
    }

    /// Move the group's Front toward its selected child.
    pub(super) fn sync_front(&mut self, group: &Group) {
        let Some(listener) = self
            .listeners
            .get(group.name.as_str())
            .filter(|l| l.incarnation == group.incarnation && !l.retiring)
        else {
            return;
        };
        let Some(cut) = listener.selected() else {
            return;
        };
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
        match ingress.attach(
            listener.socket.as_ref().map(|s| &s.listener),
            stream,
            cut,
            *sockets_max,
            if group.name == "certs@1" {
                Some(group.name.as_str())
            } else {
                place_key(&group.name)
            },
        ) {
            Ok(transfer) => {
                if hirsel_rt_kernel::wake_phases::enabled() {
                    hirsel_rt_kernel::wake_phases::emit_direct(
                        "launcher",
                        &group.name,
                        cut,
                        None,
                        "launcher_front_attached",
                        hirsel_rt_kernel::wake_phases::now_ns(),
                    );
                }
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

    /// A serving child ended: its Front group ends with its stream.
    pub(super) fn front_ended(&mut self, child: &Child) {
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
        if !self
            .listener_mut(&child.group)
            .is_some_and(|listener| !listener.retiring && listener.selected() == Some(cut))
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
        let Some(cut) = self
            .listener_mut(group)
            .and_then(|listener| listener.selected())
        else {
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
        if ingress.turn(poll, events, &mut notices)? {
            self.fronts.accepting.clear();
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
        let ready = ingress.ready();
        for notice in notices {
            let (transfer, finished, capacity) = match notice {
                Notice::Attached(_) => continue,
                Notice::Sought(key) => {
                    out.push(ChildNotice::Event(Event::PlaceSought(key)));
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
            let groups: Vec<Group> = self
                .listeners
                .iter()
                .filter(|(_, l)| !l.retiring && l.selected().is_some())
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
