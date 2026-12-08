//! Operator/control session framing, peer admission, request decoding, and event flush.
//!
//! All control-socket framing and wire decoding live here so the launcher's session
//! boundary stays in one place.
use super::bootstrap;
use super::ready::{NONE, READ, Readiness, ReadyEvent, WRITE, Watch};
#[cfg(test)]
use super::session::Child;
use super::session::{self, Event, HostReply, Request, Status, Wire};
use hirsel_core_net::resolver::{FRONT_REATTACH, send_stream};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
#[cfg(test)]
use std::os::fd::RawFd;
use std::os::unix::net::{UnixListener, UnixStream};

struct FrontOffer {
    /// Bytes still to write before the descriptor's service byte.
    before: usize,
    stream: UnixStream,
}

/// A nonblocking framed stream: the control session, or a serving child's endpoint.
pub(super) struct Conn {
    pub(super) watch: Watch,
    pub(super) stream: UnixStream,
    pub(super) input: Vec<u8>,
    pub(super) output: Vec<u8>,
    front_offer: Option<FrontOffer>,
    /// Bytes through the end of one frame whose delivery the sender must observe.
    through_frame: Option<usize>,
    pub(super) closed: bool,
    /// Reading is held back while an admission's input waits for its worker.
    pub(super) paused: bool,
}

impl Conn {
    pub(super) fn new(poll: &Readiness, stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            watch: poll.watch(stream.as_raw_fd(), super::ready::NONE)?,
            stream,
            input: Vec::new(),
            output: Vec::new(),
            front_offer: None,
            through_frame: None,
            closed: false,
            paused: false,
        })
    }

    pub(super) fn watch(&mut self) -> io::Result<()> {
        let read = if self.paused { NONE } else { READ };
        let interest = if self.closed {
            NONE
        } else if self.output.is_empty() && self.front_offer.is_none() {
            read
        } else {
            read | WRITE
        };
        self.watch.set(interest)
    }

    /// Read what is ready. A peer that closed or failed ends the stream.
    pub(super) fn fill(&mut self) {
        let mut buffer = [0; 1 << 16];
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) => return self.closed = true,
                Ok(n) => self.input.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return self.closed = true,
            }
        }
    }

    pub(super) fn frame(&mut self) -> Option<Vec<u8>> {
        let size = u32::from_le_bytes(self.input.get(..4)?.try_into().unwrap()) as usize;
        if size > session::MAX_FRAME {
            self.closed = true;
            return None;
        }
        let body = self.input.get(4..4 + size)?.to_vec();
        self.input.drain(..4 + size);
        Some(body)
    }

    pub(super) fn queue(&mut self, value: &impl Wire) {
        self.closed |= session::write_frame(&mut self.output, value).is_err();
    }

    pub(super) fn queue_tracked(&mut self, value: &impl Wire) {
        if self.through_frame.is_none() {
            self.queue(value);
            self.through_frame = Some(self.output.len());
        }
    }

    pub(super) fn take_delivery(&mut self) -> bool {
        if !self.closed && self.through_frame == Some(0) {
            self.through_frame = None;
            return true;
        }
        false
    }

    pub(super) fn offering_front(&self) -> bool {
        self.front_offer.is_some()
    }

    /// The empty frame reserves one ancillary byte before the next ordinary frame.
    pub(super) fn offer_front(&mut self, stream: UnixStream) -> io::Result<()> {
        if self.closed || self.offering_front() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        self.output.extend_from_slice(&0u32.to_le_bytes());
        self.front_offer = Some(FrontOffer {
            before: self.output.len(),
            stream,
        });
        self.flush();
        self.watch()?;
        if self.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(())
    }

    /// Write what the peer takes now; a stalled peer never blocks the loop.
    pub(super) fn flush(&mut self) {
        while !self.closed {
            let count = self
                .front_offer
                .as_ref()
                .map_or(self.output.len(), |offer| offer.before);
            if count == 0 {
                let Some(offer) = &self.front_offer else {
                    return;
                };
                match send_stream(&self.stream, FRONT_REATTACH, &offer.stream) {
                    Ok(()) => self.front_offer = None,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                    Err(_) => self.closed = true,
                }
                continue;
            }
            match self.stream.write(&self.output[..count]) {
                Ok(0) => self.closed = true,
                Ok(n) => {
                    drop(self.output.drain(..n));
                    if let Some(remaining) = &mut self.through_frame {
                        *remaining = remaining.saturating_sub(n);
                    }
                    if let Some(offer) = &mut self.front_offer {
                        offer.before -= n;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => self.closed = true,
            }
        }
    }
}

/// The wake vote belongs to this child and is terminal on its control stream.
#[derive(Default)]
pub(super) enum ChildReport {
    #[default]
    Awaiting,
    Received(Option<u64>),
    ProtocolError,
}

impl ChildReport {
    pub(super) fn read(
        &mut self,
        conn: &mut Conn,
        name: &str,
        mut consume: impl FnMut(HostReply) -> Option<HostReply>,
    ) -> Vec<HostReply> {
        let mut replies = Vec::new();
        if matches!(self, Self::ProtocolError) {
            return replies;
        }
        conn.fill();
        while let Some(frame) = conn.frame() {
            match (HostReply::decode(&frame), &*self) {
                (Ok(HostReply::WakeReport(due)), Self::Awaiting) => *self = Self::Received(due),
                (Ok(reply), Self::Awaiting) => replies.extend(consume(reply)),
                _ => {
                    *self = Self::ProtocolError;
                    break;
                }
            }
        }
        if conn.closed && !conn.input.is_empty() {
            *self = Self::ProtocolError;
        }
        if matches!(self, Self::ProtocolError) {
            eprintln!("hirsel host: group {name}: Protocol: invalid lifecycle stream");
            conn.closed = true;
            conn.input.clear();
            let _ = conn.stream.shutdown(std::net::Shutdown::Both);
        }
        replies
    }

    pub(super) fn ended(self, status: Status) -> Option<Option<u64>> {
        match (status, self) {
            (Status::Code(0), Self::Received(due)) => Some(due),
            _ => None,
        }
    }
}

/// Which local process may hold the control session.
#[derive(Clone, Copy)]
pub(super) enum PeerPolicy {
    /// Any local peer able to connect to the control socket.
    Any,
    /// Only the bootstrap host process with this PID (or none while no host is live).
    Only(Option<libc::pid_t>),
}

/// The launcher's single active operator/host control session and outbound event queue.
#[derive(Default)]
pub(super) struct ControlSession {
    control_watch: Option<Watch>,
    control: Option<UnixListener>,
    session: Option<Conn>,
    out: Vec<Event>,
    ordered: Option<Request>,
    inventoried: Option<u64>,
}

impl ControlSession {
    /// Serve the control session on `listener`; the socket's permission is the host's.
    pub(super) fn listen(&mut self, poll: &Readiness, listener: UnixListener) -> io::Result<()> {
        listener.set_nonblocking(true)?;
        let watch = poll.watch(listener.as_raw_fd(), READ)?;
        self.control_watch = Some(watch);
        self.control = Some(listener);
        Ok(())
    }

    /// Update the active session socket's readiness interest for the upcoming poll wait.
    pub(super) fn prepare_watch(&mut self, paused: bool) -> io::Result<()> {
        if let Some(conn) = &mut self.session {
            conn.paused = paused;
            conn.watch()?;
        }
        Ok(())
    }

    /// Accept any ready control connections under `policy`. Returns `true` when a new
    /// connection replaced the session (clearing unsent outbound events).
    pub(super) fn accept_if_ready(
        &mut self,
        poll: &Readiness,
        events: &[ReadyEvent],
        policy: PeerPolicy,
    ) -> bool {
        if !self
            .control_watch
            .as_ref()
            .is_some_and(|watch| watch.fired(events))
        {
            return false;
        }
        let mut accepted = None;
        if let Some(control) = &self.control {
            while let Ok((stream, _)) = control.accept() {
                // With a bootstrap host, a connection from any other process is closed
                // before it can replace the session (launch.md "The operator socket").
                let allowed = match policy {
                    PeerPolicy::Any => true,
                    PeerPolicy::Only(expected) => {
                        expected.is_some() && bootstrap::peer_pid(&stream) == expected
                    }
                };
                if !allowed {
                    continue;
                }
                accepted = Conn::new(poll, stream).ok().or(accepted);
            }
        }
        if let Some(conn) = accepted {
            self.session = Some(conn);
            self.out.clear();
            self.ordered = None;
            self.inventoried = None;
            true
        } else {
            false
        }
    }

    pub(super) fn request_ready(&self, events: &[ReadyEvent]) -> bool {
        self.session
            .as_ref()
            .is_some_and(|conn| conn.watch.fired(events))
    }

    /// Read available bytes from the control session unless admission backpressure pauses it.
    pub(super) fn fill(&mut self, paused: bool) {
        if let Some(conn) = &mut self.session
            && !paused
        {
            conn.fill();
        }
    }

    /// Decode the next complete request frame from the control session. Frames that
    /// arrived before the peer closed are still served; a malformed frame marks the
    /// session closed and `flush` drops it.
    pub(super) fn next_request(&mut self) -> Option<Request> {
        if let Some(request) = self.ordered.take() {
            return Some(request);
        }
        let conn = self.session.as_mut()?;
        loop {
            let frame = conn.frame()?;
            match Request::decode(&frame) {
                Ok(request) => return Some(request),
                Err(_) => conn.closed = true,
            }
        }
    }

    /// The one request directly after a running Collect may use its listener
    /// path before the sweep ends. The first other request stays at the head.
    pub(super) fn collection_bind(
        &mut self,
        next: &mut bool,
        supervisor: &mut super::ChildSupervisor,
        poll: &Readiness,
    ) {
        if !*next || self.session.is_none() {
            return;
        }
        let request = self.next_request().or_else(|| {
            self.fill(false);
            self.next_request()
        });
        if self.peer_closed() {
            *next = false;
            return;
        }
        match request {
            Some(Request::Bind(group, address)) => {
                *next = false;
                self.emit(supervisor.bind(poll, group, &address));
                // The caller must be able to read Bound before any more deletions.
                // The outer session turn owns close and collection teardown.
                self.flush_output();
            }
            Some(request) => {
                *next = false;
                self.ordered = Some(request);
            }
            None => {}
        }
    }

    pub(super) fn peer_closed(&self) -> bool {
        self.session.as_ref().is_some_and(|conn| conn.closed)
    }

    pub(super) fn emit(&mut self, event: Event) {
        self.out.push(event);
    }

    pub(super) fn extend(&mut self, events: impl IntoIterator<Item = Event>) {
        self.out.extend(events);
    }

    pub(super) fn clear_out(&mut self) {
        self.out.clear();
        self.inventoried = None;
    }

    pub(super) fn inventory_queued(&mut self) {
        self.inventoried = self.session.as_ref().map(|conn| conn.watch.token());
    }

    pub(super) fn inventoried(&self) -> Option<u64> {
        self.inventoried
    }

    /// Queue and flush outbound events to the active session. Returns `true` if the
    /// session closed and was dropped.
    pub(super) fn flush(&mut self) -> bool {
        self.flush_output();
        if self.peer_closed() {
            self.session = None;
            self.ordered = None;
            self.inventoried = None;
            true
        } else {
            false
        }
    }

    fn flush_output(&mut self) {
        if let Some(conn) = &mut self.session {
            for event in self.out.drain(..) {
                conn.queue(&event);
            }
            conn.flush();
        }
    }

    #[cfg(test)]
    pub(super) fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.out)
    }

    #[cfg(test)]
    pub(super) fn take_start_reply(&mut self, child: &Child) -> Option<Event> {
        let pos = self.out.iter().position(
            |ev| matches!(ev, Event::Launched(c, _) | Event::Refused(c, _) | Event::Ended(c, super::session::End {status: Status::Unconfirmed, ..}) if c == child),
        )?;
        Some(self.out.remove(pos))
    }

    #[cfg(test)]
    pub(super) fn has_session(&self) -> bool {
        self.session.is_some()
    }

    #[cfg(test)]
    pub(super) fn control_fd(&self) -> Option<RawFd> {
        self.control.as_ref().map(AsRawFd::as_raw_fd)
    }
}

impl<I: super::Images> super::Launcher<I> {
    pub(super) fn read_requests(&mut self) {
        let backlogged = self.backlogged();
        self.session.fill(backlogged);
        // One request at a time: admission input past the window holds the rest back.
        while !self.backlogged() {
            let Some(request) = self.session.next_request() else {
                break;
            };
            self.handle(request);
            self.pump();
        }
    }

    pub(super) fn serve_session(&mut self) {
        self.read_requests();
        if self.session.flush() {
            self.detach_hubs(false);
            if let Some(remote) = &mut self.remote_operator {
                remote.session(None);
            }
            // A sweep already entered on this turn has finished. The children
            // keep running and the successor learns their state from Hello.
            self.collection(super::supervision::Collection::End);
        }
    }
}

impl<I: super::Images> super::Launcher<I> {
    pub(super) fn send_inventory(&mut self) -> bool {
        let Some((children, cold, replayed)) = self.supervisor.inventory_for_hello() else {
            return false;
        };
        let Some(cutovers) = self.held_cuts() else {
            return false;
        };
        self.emit(Event::Inventory(children, cold, cutovers));
        self.session.inventory_queued();
        if self
            .telemetry
            .as_ref()
            .is_some_and(super::telemetry::Unit::refused_settings)
        {
            self.emit(Event::TelemetryRefusedSettings);
        }
        let refused = self.supervisor.edge_refused();
        if !refused.is_empty() {
            self.emit(Event::EdgeRowsRefused(refused.to_vec()));
        }
        for (child, reply) in replayed {
            self.session.emit(Event::Placed(child, reply));
        }
        true
    }
}
