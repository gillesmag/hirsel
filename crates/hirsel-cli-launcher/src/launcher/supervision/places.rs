//! The `places` relay (RUNNER-SPEC §14.5 "The places relay"): a serving child's own
//! `places` stream, whose requests go to the host as `PlacesAsked` and whose replies come
//! back as `PlacesAnswered`, one request at a time. A Hub's requests name its `Places`
//! parameters; a class child's one request is for its own seed.
use super::super::Conn;
use super::super::session::{Child, Event};
use super::{ChildNotice, ChildSupervisor, WatchTarget};
use std::io;

#[path = "places_input.rs"]
mod input;

/// The longest request frame relayed: a `PlacesAsked` carrying it still fits one control
/// frame.
const REQUEST_BYTES: usize = super::super::session::MAX_FRAME - (1 << 20);

const SEED: u8 = 4;

const DENIED: u8 = 4;

const UNAVAILABLE: u8 = 5;

pub(in crate::launcher) struct PlacesStream {
    conn: Conn,
    input: input::Input,
    /// Each `Places` parameter's position and name, from the image's launch plan.
    grants: hirsel_launch::PlacesService,
    /// The number of the stream's next request.
    next: u64,
    /// The request the host has not answered yet.
    asked: Option<u64>,
    call_cutoff: Option<u64>,
    writing_call: bool,
}

impl PlacesStream {
    pub(in crate::launcher) fn new(conn: Conn, grants: hirsel_launch::PlacesService) -> Self {
        Self {
            conn,
            input: input::Input::default(),
            grants,
            next: 0,
            asked: None,
            call_cutoff: None,
            writing_call: false,
        }
    }

    pub(super) fn watch(&mut self) -> io::Result<()> {
        self.conn.watch()
    }

    pub(super) fn token(&self) -> u64 {
        self.conn.watch.token()
    }

    /// Read the child's requests while none is with the host. A request that names no
    /// parameter of the image, or names none and is not a seed request, is answered here.
    fn read(&mut self, child: &Child, notices: &mut Vec<ChildNotice>) {
        self.conn.flush();
        if self.conn.output.is_empty() {
            self.writing_call = false;
        }
        if self.asked.is_none() && self.conn.output.is_empty() && !self.conn.closed {
            match self.input.next(&mut self.conn) {
                Ok(Some((body, cutoff))) => self.ask(child, body, cutoff, notices),
                Ok(None) => (),
                Err(_) => self.input.close(&mut self.conn),
            }
            self.conn.flush();
        }
        self.conn.paused = self.asked.is_some() || !self.conn.output.is_empty();
    }

    fn deadline(&self) -> Option<u64> {
        self.call_cutoff
            .or_else(|| self.input.deadline(&self.conn.input))
    }

    fn ask(
        &mut self,
        child: &Child,
        mut body: Vec<u8>,
        cutoff: Option<u64>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let n = self.next;
        let Some(next) = n.checked_add(1) else {
            return self.input.close(&mut self.conn);
        };
        self.next = next;
        let param = if body.first() == Some(&input::CALL) {
            let Some(slot) = body.get(1..9) else {
                return self.reply(&[22]);
            };
            let position = u64::from_le_bytes(slot.try_into().expect("eight bytes"));
            let Some((_, name)) = self.grants.called.iter().find(|(at, _)| *at == position) else {
                return self.reply(&[DENIED]);
            };
            if !matches!(child.role, super::super::session::Role::Serving(_)) {
                return self.reply(&[DENIED]);
            }
            let Some(raw) = body.get(13..21) else {
                return self.reply(&[22]);
            };
            if u64::from_le_bytes(raw.try_into().expect("eight bytes")) != (body.len() - 21) as u64
            {
                return self.reply(&[22]);
            }
            let end = cutoff.expect("call frames carry the first-byte deadline");
            if hirsel_rt_kernel::tasks::clock::monotonic_ns() >= end {
                return self.reply(&[20]);
            }
            let name = name.clone();
            body.splice(9..13, end.to_le_bytes());
            self.call_cutoff = Some(end);
            name
        } else {
            match request_param(&body) {
                None => return self.reply(&[UNAVAILABLE]),
                Some(Some(position)) => {
                    match self.grants.params.iter().find(|(at, _)| *at == position) {
                        Some((_, name)) => name.clone(),
                        None => return self.reply(&[DENIED]),
                    }
                }
                Some(None) if body[0] == SEED && self.grants.seed => String::new(),
                Some(None) => return self.reply(&[DENIED]),
            }
        };
        self.asked = Some(n);
        notices.push(ChildNotice::Event(Event::PlacesAsked(
            child.clone(),
            n,
            param,
            body,
        )));
    }

    /// The host's reply to request `n`. A reply to any other request is stale and dropped.
    fn answered(&mut self, child: &Child, n: u64, reply: &[u8], notices: &mut Vec<ChildNotice>) {
        if self.asked != Some(n) {
            return;
        }
        self.asked = None;
        if let Some(end) = self.call_cutoff.take() {
            self.writing_call = true;
            if hirsel_rt_kernel::tasks::clock::monotonic_ns() >= end
                || !super::super::session::valid_hub_reply(reply)
            {
                self.reply(&[24]);
            } else {
                self.reply(reply);
            }
        } else {
            self.reply(reply);
        }
        self.read(child, notices);
    }

    /// A new session: the host will not answer the request it had, so the child hears
    /// `Unavailable` and may call again.
    fn abandon(&mut self) {
        if self.input.deadline(&self.conn.input).is_some()
            || self.writing_call && !self.conn.output.is_empty()
        {
            self.input.close(&mut self.conn);
        }
        if self.asked.take().is_some() {
            let tag = if self.call_cutoff.take().is_some() {
                24
            } else {
                UNAVAILABLE
            };
            self.reply(&[tag]);
            self.conn.flush();
            self.conn.paused = false;
        }
    }

    fn reply(&mut self, body: &[u8]) {
        self.conn
            .output
            .extend_from_slice(&(body.len() as u64).to_le_bytes());
        self.conn.output.extend_from_slice(body);
    }
}

/// The position of the `Places` parameter a request names: `Some(None)` for a request that
/// names none (a seed request, or a kind this launcher does not know), and None for a frame
/// that is not a request.
fn request_param(body: &[u8]) -> Option<Option<u64>> {
    let mut at = 1;
    let word = |at: &mut usize| -> Option<u64> {
        let bytes = body.get(*at..at.checked_add(8)?)?;
        *at += 8;
        Some(u64::from_le_bytes(bytes.try_into().unwrap()))
    };
    let field = |at: &mut usize| -> Option<()> {
        let n = usize::try_from(word(at)?).ok()?;
        body.get(*at..at.checked_add(n)?)?;
        *at += n;
        Some(())
    };
    match *body.first()? {
        1 => {
            field(&mut at)?;
            field(&mut at)?;
        }
        2 | 5 => field(&mut at)?,
        // A private BeginFork carries the Hub handoff and the withdrawal serial
        // sampled before the Hub read its pending birth.
        129 => {
            field(&mut at)?;
            word(&mut at)?;
        }
        // Upgrade carries a key and fates. The Hub's private fork grant check carries
        // its class tag and drop fence. Application fork frames (8) end at the Hub.
        6 | 128 => {
            field(&mut at)?;
            field(&mut at)?;
        }
        3 => {
            match body.get(at)? {
                0 => at += 1,
                1 => {
                    at += 1;
                    field(&mut at)?;
                }
                _ => return None,
            }
            word(&mut at)?;
        }
        7 => {
            field(&mut at)?;
            match body.get(at)? {
                0 => at += 1,
                1 => {
                    at += 1;
                    field(&mut at)?;
                }
                _ => return None,
            }
        }
        _ => return Some(None),
    }
    word(&mut at).map(Some)
}

impl ChildSupervisor {
    pub(super) fn service_places(
        &mut self,
        child: &Child,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        if let Some(stream) = self.places_of(child) {
            let previous = stream.deadline();
            stream.read(child, notices);
            stream.conn.watch()?;
            let next = stream.deadline();
            self.update_places_deadline(child, previous, next);
        }
        Ok(())
    }

    fn update_places_deadline(&mut self, child: &Child, previous: Option<u64>, next: Option<u64>) {
        if previous == next {
            return;
        }
        if let Some(end) = previous {
            self.places_deadlines.remove(&(end, child.clone()));
        }
        if let Some(end) = next {
            self.places_deadlines.insert((end, child.clone()));
        }
    }

    pub(in crate::launcher) fn places_timeout(&self) -> Option<std::time::Duration> {
        let (end, _) = self.places_deadlines.first()?;
        let now = hirsel_rt_kernel::tasks::clock::monotonic_ns();
        Some(std::time::Duration::from_nanos(end.saturating_sub(now)))
    }

    pub(super) fn expire_places_input(&mut self) -> io::Result<()> {
        if self.places_deadlines.is_empty() {
            return Ok(());
        }
        let now = hirsel_rt_kernel::tasks::clock::monotonic_ns();
        while self
            .places_deadlines
            .first()
            .is_some_and(|(end, _)| *end <= now)
        {
            let (end, child) = self.places_deadlines.pop_first().expect("checked above");
            if let Some(stream) = self.places_of(&child)
                && stream.deadline() == Some(end)
            {
                if stream.call_cutoff.take().is_some() {
                    stream.asked = None;
                    stream.reply(&[24]);
                    stream.conn.flush();
                    stream.conn.paused = !stream.conn.output.is_empty();
                } else {
                    stream.input.close(&mut stream.conn);
                }
                stream.conn.watch()?;
            }
        }
        Ok(())
    }

    /// The host's `PlacesAnswered` for a live child's request `n`.
    pub(in super::super) fn places_answered(
        &mut self,
        child: &Child,
        n: u64,
        reply: &[u8],
        notices: &mut Vec<ChildNotice>,
    ) {
        if let Some(stream) = self.places_of(child) {
            let previous = stream.deadline();
            stream.answered(child, n, reply, notices);
            let _ = stream.conn.watch();
            let next = stream.deadline();
            self.update_places_deadline(child, previous, next);
        }
    }

    /// Hello: every request a host had is answered `Unavailable`.
    pub(in crate::launcher) fn abandon_places(&mut self) {
        self.places_deadlines.clear();
        for pack in self.named_packs.values_mut() {
            for prepared in pack.starting.values_mut() {
                if let Some(stream) = prepared.places.as_mut() {
                    stream.abandon();
                    let _ = stream.conn.watch();
                }
            }
        }
        for kept in self.children.values_mut() {
            if let Some(stream) = kept.process.as_mut().and_then(|p| p.places.as_mut()) {
                stream.abandon();
                let _ = stream.conn.watch();
            }
        }
    }

    pub(super) fn watch_places(
        &mut self,
        child: &Child,
        stream: &mut PlacesStream,
    ) -> io::Result<()> {
        stream.conn.watch()?;
        self.tokens
            .insert(stream.token(), WatchTarget::Places(child.clone()));
        Ok(())
    }

    pub(super) fn drop_places(&mut self, child: &Child) {
        if let Some(stream) = self
            .children
            .get_mut(child)
            .and_then(|kept| kept.process.as_mut())
            .and_then(|p| p.places.take())
        {
            self.unwatch_places(child, &stream);
        }
    }

    pub(super) fn unwatch_places(&mut self, child: &Child, stream: &PlacesStream) {
        self.tokens.remove(&stream.token());
        self.update_places_deadline(child, stream.deadline(), None);
    }

    fn places_of(&mut self, child: &Child) -> Option<&mut PlacesStream> {
        if let Some(stream) = super::packed::starting_in(&mut self.named_packs, child)
            .and_then(|prepared| prepared.places.as_mut())
        {
            return Some(stream);
        }
        self.children
            .get_mut(child)
            .and_then(|kept| kept.process.as_mut())
            .and_then(|p| p.places.as_mut())
    }
}

#[cfg(test)]
#[path = "places_laws.rs"]
mod tests;
