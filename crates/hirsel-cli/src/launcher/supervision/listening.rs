//! A bound group's listener state, keyed in `ChildSupervisor::listeners` by name and
//! matched by incarnation.

use super::super::readable;
use super::super::ready::{NONE, Watch};
use super::{ChildSupervisor, Event, Group};
use std::net::TcpListener;
use std::os::fd::AsRawFd;

pub(super) struct Listening {
    pub(super) incarnation: u64,
    /// None for a group with no listener (a class child): its only way in is its Place
    /// route, and its wake causes come from the Front.
    pub(super) socket: Option<Box<Socket>>,
    /// The host has been told this listener is readable, by `Arrived`, an inventory or an
    /// end's sample; the watch stays off until a serving child has run again.
    pub(super) reported: bool,
    pub(super) retiring: bool,
    selected_active: bool,
    selected: u64,
}

pub(super) struct Socket {
    pub(super) watch: Watch,
    pub(super) listener: TcpListener,
}

impl Socket {
    pub(super) fn disarm(&mut self) {
        let _ = self.watch.set(NONE);
    }
}

impl Listening {
    pub(super) fn new(incarnation: u64, socket: Option<Box<Socket>>) -> Self {
        Self {
            incarnation,
            socket,
            reported: false,
            retiring: false,
            selected_active: false,
            selected: 0,
        }
    }

    pub(super) fn selected(&self) -> Option<u64> {
        self.selected_active.then_some(self.selected)
    }

    pub(super) fn set_selected(&mut self, cut: u64) {
        self.selected_active = true;
        self.selected = cut;
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected_active = false;
    }

    /// A connection waits in the backlog.
    pub(super) fn readable(&self) -> bool {
        self.socket
            .as_ref()
            .is_some_and(|s| readable(s.listener.as_raw_fd()))
    }
}

impl ChildSupervisor {
    pub(super) fn bound(&self, group: Group) -> Event {
        let address = self
            .listener(&group)
            .and_then(|held| held.socket.as_ref())
            .map(|socket| socket.listener.local_addr())
            .transpose();
        match address {
            Ok(address) => Event::Bound(group, address.map_or_else(String::new, |a| a.to_string())),
            Err(error) => Event::BindFailed(group, error.to_string()),
        }
    }

    pub(in crate::launcher) fn listener_addr(&self, group: &Group) -> Option<std::net::SocketAddr> {
        self.listener(group)
            .and_then(|l| l.socket.as_ref()?.listener.local_addr().ok())
    }

    pub(super) fn listener(&self, group: &Group) -> Option<&Listening> {
        self.listeners
            .get(group.name.as_str())
            .filter(|l| l.incarnation == group.incarnation)
    }

    pub(super) fn listener_mut(&mut self, group: &Group) -> Option<&mut Listening> {
        self.listeners
            .get_mut(group.name.as_str())
            .filter(|l| l.incarnation == group.incarnation)
    }
}
