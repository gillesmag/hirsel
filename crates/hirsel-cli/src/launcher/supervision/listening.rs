//! A bound group's listener state, keyed in `ChildSupervisor::listeners` by name and
//! matched by incarnation.

use super::super::readable;
use super::super::ready::{NONE, Watch};
use super::super::ready::{READ, Readiness};
use super::{ChildSupervisor, Event, Group, WatchTarget};
use std::io;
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
        }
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

impl ChildSupervisor {
    pub(in crate::launcher) fn bind(
        &mut self,
        poll: &Readiness,
        group: Group,
        address: &str,
    ) -> Event {
        // An empty address binds no listener: the group is reached by its Place route.
        self.bind_with(poll, group, || {
            (!address.is_empty())
                .then(|| TcpListener::bind(address))
                .transpose()
        })
    }

    /// Bind `group` to a listener its caller already holds (dev's member listener).
    pub(in crate::launcher) fn bind_listener(
        &mut self,
        poll: &Readiness,
        group: Group,
        listener: TcpListener,
    ) -> Event {
        self.bind_with(poll, group, || Ok(Some(listener)))
    }

    fn bind_with(
        &mut self,
        poll: &Readiness,
        group: Group,
        listener: impl FnOnce() -> io::Result<Option<TcpListener>>,
    ) -> Event {
        if let Some(held) = self.listeners.get(group.name.as_str()) {
            return if held.incarnation != group.incarnation {
                let held = held.incarnation;
                Event::BindFailed(group, format!("the name is bound at incarnation {held}"))
            } else {
                self.bound(group)
            };
        }
        if self.group_live_count(&group) > 0 {
            return Event::BindFailed(group, "the group has live children".into());
        }
        let listener = match listener() {
            Ok(listener) => listener,
            Err(error) => return Event::BindFailed(group, error.to_string()),
        };
        let socket = if let Some(listener) = listener {
            let watch = match poll.watch(listener.as_raw_fd(), READ) {
                Ok(watch) => watch,
                Err(error) => return Event::BindFailed(group, error.to_string()),
            };
            self.tokens
                .insert(watch.token(), WatchTarget::Listener(group.clone()));
            Some(Box::new(Socket { watch, listener }))
        } else {
            None
        };
        self.listeners.insert(
            group.name.clone().into_boxed_str(),
            Listening::new(group.incarnation, socket),
        );
        self.bound(group)
    }

    /// The pack host's process id, while one runs.
    pub(in crate::launcher) fn pack_host_pid(&self) -> Option<libc::pid_t> {
        self.pack.as_ref().and_then(super::packed::PackHost::pid)
    }
}
