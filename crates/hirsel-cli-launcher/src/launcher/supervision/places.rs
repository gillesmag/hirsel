use super::super::Conn;
use super::super::session::{Child, Event};
use super::{ChildNotice, ChildSupervisor, WatchTarget};
use hirsel_core_ids::launch::exchange::{self, Exchange, HostDirection, Message, SourceWindow};
use std::{collections::BTreeMap, io, num::NonZeroU64, os::unix::net::UnixStream};

#[path = "places_input.rs"]
mod input;

const REQUEST_BYTES: usize = super::super::session::MAX_FRAME - (1 << 20);

const SEED: u8 = 4;

const DENIED: u8 = 4;

const UNAVAILABLE: u8 = 5;

const BUSY: u8 = 10;

const DEADLINE: u8 = 20;

const MALFORMED: u8 = 22;

const IN_DOUBT: u8 = 24;

struct Flight {
    id: NonZeroU64,
    end: u64,
    link: Option<LinkStep>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkStep {
    Scope([u8; 41], exchange::LinkPolicy),
    Directory(u64, exchange::LinkPolicy),
}

pub(super) struct Scoped {
    n: u64,
    end: u64,
    birth: [u8; 41],
}

pub(super) struct LocalLink {
    policy: exchange::LinkPolicy,
    id: NonZeroU64,
    registration: u64,
}

fn directory_reply(reply: &[u8]) -> Option<Result<u64, &[u8]>> {
    match reply {
        [0, 0] | [3 | 5 | 10 | 20] => Some(Err(reply)),
        [0, 1, registration @ ..] => Some(Ok(u64::from_le_bytes(registration.try_into().ok()?))),
        _ => None,
    }
}

pub(in crate::launcher) struct PlacesStream {
    conn: Conn,
    input: input::Input,
    grants: hirsel_launch::PlacesService,
    next: u64,
    asked: Option<u64>,
    flights: BTreeMap<u64, Flight>,
    last_id: u64,
    last_offer: u64,
}

impl PlacesStream {
    pub(in crate::launcher) fn new(conn: Conn, grants: hirsel_launch::PlacesService) -> Self {
        Self {
            conn,
            input: input::Input::default(),
            grants,
            next: 0,
            asked: None,
            flights: BTreeMap::new(),
            last_id: 0,
            last_offer: 0,
        }
    }

    pub(super) fn watch(&mut self) -> io::Result<()> {
        self.conn.watch()
    }

    pub(super) fn token(&self) -> u64 {
        self.conn.watch.token()
    }

    fn read(&mut self, child: &Child, notices: &mut Vec<ChildNotice>) {
        self.conn.flush();
        while self.conn.output.is_empty() && !self.conn.closed {
            match self.input.next(&mut self.conn) {
                Ok(Some((body, cutoff))) => self.take(child, body, cutoff, notices),
                Ok(None) => break,
                Err(_) => self.input.close(&mut self.conn),
            }
            self.conn.flush();
        }
        self.conn.paused = !self.conn.output.is_empty();
    }

    fn deadline(&self) -> Option<u64> {
        let calls = self.flights.values().map(|f| f.end).min();
        match (calls, self.input.deadline(&self.conn.input)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn take(
        &mut self,
        child: &Child,
        body: Vec<u8>,
        cutoff: Option<u64>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let n = self.next;
        let Some(next) = n.checked_add(1) else {
            return self.input.close(&mut self.conn);
        };
        self.next = next;
        match body.first() {
            Some(&(exchange::HUB | exchange::CHILD | exchange::LINK | exchange::CANCEL)) => {
                self.call(child, n, &body, cutoff, notices)
            }
            _ => self.ask(child, n, body, notices),
        }
    }

    fn call(
        &mut self,
        child: &Child,
        n: u64,
        body: &[u8],
        cutoff: Option<u64>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let Some(id) = body.get(1..9).and_then(|raw| {
            NonZeroU64::new(u64::from_le_bytes(raw.try_into().expect("eight bytes")))
        }) else {
            return self.input.close(&mut self.conn);
        };
        if body[0] == exchange::CANCEL {
            if id.get() > self.last_id || body.len() != 9 {
                return self.input.close(&mut self.conn);
            }
            if let Some((&asked, flight)) = self.flights.iter().find(|(_, f)| f.id == id) {
                if flight.link.is_some() {
                    self.flights.remove(&asked);
                    self.answer(id, &[DEADLINE]);
                }
                notices.push(ChildNotice::Event(Event::PlacesCancelled(
                    child.clone(),
                    asked,
                )));
            }
            return;
        }
        if id.get() <= self.last_id {
            return self.input.close(&mut self.conn);
        }
        self.last_id = id.get();
        if body[0] == exchange::LINK {
            return self.link(child, n, id, body, cutoff, notices);
        }
        let Some(Exchange {
            message:
                Message::Issue {
                    slot,
                    target,
                    argument,
                    ..
                },
            ..
        }) = Exchange::decode(body)
        else {
            return self.answer(id, &[MALFORMED]);
        };
        if self.flights.len() >= SourceWindow::DEFAULT.get() as usize {
            return self.answer(id, &[BUSY]);
        }
        let want = match target {
            exchange::Target::Hub => HostDirection::ToHub,
            exchange::Target::Child { .. } => HostDirection::FromHub,
        };
        let Some(name) = self
            .grants
            .called
            .iter()
            .find(|s| s.position == slot && s.source.direction() == want)
            .map(|s| s.name.clone())
        else {
            return self.answer(id, &[DENIED]);
        };
        if !matches!(child.role, super::super::session::Role::Serving(_)) {
            return self.answer(id, &[DENIED]);
        }
        let end = cutoff.expect("call frames carry the first-byte deadline");
        if hirsel_rt_kernel::tasks::clock::monotonic_ns() >= end {
            return self.answer(id, &[DEADLINE]);
        }
        let mut packet = Vec::with_capacity(exchange::CHILD_HEADER + argument.len());
        match target {
            exchange::Target::Hub => packet.push(exchange::HUB),
            exchange::Target::Child { .. } => packet.push(exchange::CHILD),
        }
        packet.extend(slot.to_le_bytes());
        packet.extend(end.to_le_bytes());
        if let exchange::Target::Child { wake, birth } = target {
            packet.push(u8::from(wake));
            packet.extend_from_slice(birth);
        }
        packet.extend((argument.len() as u64).to_le_bytes());
        packet.extend_from_slice(argument);
        self.flights.insert(
            n,
            Flight {
                id,
                end,
                link: None,
            },
        );
        notices.push(ChildNotice::Event(Event::PlacesAsked(
            child.clone(),
            n,
            name,
            packet,
        )));
    }

    fn link(
        &mut self,
        child: &Child,
        n: u64,
        id: NonZeroU64,
        body: &[u8],
        cutoff: Option<u64>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let Some(Exchange {
            message:
                Message::Link {
                    birth,
                    base,
                    tail,
                    policy,
                    ..
                },
            ..
        }) = Exchange::decode(body)
        else {
            return self.answer(id, &[UNAVAILABLE]);
        };
        if self.flights.len() >= SourceWindow::DEFAULT.get() as usize {
            return self.answer(id, &[BUSY]);
        }
        let param = u64::from_le_bytes(tail[..8].try_into().expect("a checked tail"));
        let name = self
            .grants
            .params
            .iter()
            .find(|(at, _)| *at == param)
            .map(|(_, name)| name.clone())
            .or_else(|| {
                self.grants
                    .called
                    .iter()
                    .find(|s| s.position == param && s.source.direction() == HostDirection::ToHub)
                    .map(|s| s.name.clone())
            });
        let Some(name) = name else {
            return self.answer(id, &[DENIED]);
        };
        if !matches!(child.role, super::super::session::Role::Serving(_)) {
            return self.answer(id, &[DENIED]);
        }
        let end = cutoff.expect("link frames carry the first-byte deadline");
        if hirsel_rt_kernel::tasks::clock::monotonic_ns() >= end {
            return self.answer(id, &[DEADLINE]);
        }
        let mut packet = Vec::with_capacity(exchange::LINK_HEADER + base.len() + tail.len());
        packet.push(exchange::LINK);
        packet.extend(end.to_le_bytes());
        packet.extend_from_slice(birth);
        packet.extend((base.len() as u64).to_le_bytes());
        packet.extend_from_slice(base);
        packet.extend_from_slice(tail);
        self.flights.insert(
            n,
            Flight {
                id,
                end,
                link: Some(LinkStep::Scope(*birth, policy)),
            },
        );
        notices.push(ChildNotice::Event(Event::PlacesAsked(
            child.clone(),
            n,
            name,
            packet,
        )));
    }

    fn source(&self, child: &Child) -> Option<[u8; 41]> {
        let class_child = self
            .grants
            .called
            .iter()
            .any(|s| s.source.direction() == HostDirection::ToHub);
        let birth: [u8; 41] = child.group.name.as_bytes().try_into().ok()?;
        (class_child && exchange::valid_birth(&birth)).then_some(birth)
    }

    fn offer(
        &mut self,
        registration: u64,
        carrier: exchange::Carrier,
        source: exchange::LinkSource<'_>,
    ) -> Option<Vec<u8>> {
        let id = NonZeroU64::new(self.last_offer.checked_add(1)?)?;
        self.last_offer = id.get();
        Exchange {
            id,
            message: Message::Offer {
                kind: exchange::LinkKind::Wire,
                carrier,
                registration,
                source,
            },
        }
        .encode()
    }

    pub(super) fn offer_link(
        &mut self,
        registration: u64,
        same: bool,
        policy: exchange::LinkPolicy,
        source: exchange::LinkSource<'_>,
    ) -> Minted {
        if policy == exchange::LinkPolicy::Public
            || (!same && policy == exchange::LinkPolicy::SamePack)
        {
            return Minted::Public;
        }
        if self.conn.closed {
            return Minted::Refused(UNAVAILABLE);
        }
        let minted = if same {
            let mut token = [0u8; 16];
            // SAFETY: the draw fills only the 16 bytes it is lent.
            let n =
                unsafe { hirsel_rt_kernel::host::sys::random(token.as_mut_ptr(), token.len(), 0) };
            if n != token.len() as isize {
                return Minted::Refused(UNAVAILABLE);
            }
            let Some(frame) = self.offer(registration, exchange::Carrier::Tier0(token), source)
            else {
                return Minted::Refused(UNAVAILABLE);
            };
            self.conn.output.extend_from_slice(&frame);
            Minted::Tier0(token)
        } else {
            let Ok((theirs, ours)) = UnixStream::pair() else {
                return Minted::Refused(UNAVAILABLE);
            };
            let Some(frame) = self.offer(registration, exchange::Carrier::Tier1, source) else {
                return Minted::Refused(UNAVAILABLE);
            };
            self.conn.queue_with_right(&frame, theirs.into());
            Minted::Tier1(ours.into())
        };
        self.conn.flush();
        self.conn.paused = !self.conn.output.is_empty();
        let _ = self.conn.watch();
        minted
    }

    pub(super) fn answer_link(&mut self, local: &LocalLink, minted: Minted) {
        let mut reply = vec![0];
        let right = match minted {
            Minted::Public => return self.answer(local.id, &[0, 0]),
            Minted::Refused(status) => return self.answer(local.id, &[status]),
            Minted::Tier0(token) => {
                reply.push(1);
                reply.extend(local.registration.to_le_bytes());
                reply.extend(token);
                None
            }
            Minted::Tier1(fd) => {
                reply.push(2);
                reply.extend(local.registration.to_le_bytes());
                Some(fd)
            }
        };
        let frame = Exchange {
            id: local.id,
            message: Message::Answer(&reply),
        }
        .encode()
        .expect("a canonical link answer");
        match right {
            Some(fd) => self.conn.queue_with_right(&frame, fd),
            None => self.conn.output.extend_from_slice(&frame),
        }
    }

    fn ask(&mut self, child: &Child, n: u64, body: Vec<u8>, notices: &mut Vec<ChildNotice>) {
        if self.asked.is_some() {
            return self.input.close(&mut self.conn);
        }
        let param = match request_param(&body) {
            None => return self.reply(&[UNAVAILABLE]),
            Some(Some(position)) => match self.grants.params.iter().find(|(at, _)| *at == position)
            {
                Some((_, name)) => name.clone(),
                None => return self.reply(&[DENIED]),
            },
            Some(None) if body[0] == SEED && self.grants.seed => String::new(),
            Some(None) => return self.reply(&[DENIED]),
        };
        self.asked = Some(n);
        notices.push(ChildNotice::Event(Event::PlacesAsked(
            child.clone(),
            n,
            param,
            body,
        )));
    }

    fn answered(
        &mut self,
        child: &Child,
        n: u64,
        reply: &[u8],
        notices: &mut Vec<ChildNotice>,
    ) -> Option<Scoped> {
        if self.asked == Some(n) {
            self.asked = None;
            self.reply(reply);
        } else if let Some(Flight { id, end, link }) = self.flights.remove(&n) {
            if let Some(step) = link {
                let LinkStep::Scope(birth, policy) = step else {
                    self.flights.insert(n, Flight { id, end, link });
                    return None;
                };
                match reply {
                    _ if late(end) => self.answer(id, &[DEADLINE]),
                    [0] if policy == exchange::LinkPolicy::Public => self.answer(id, &[0, 0]),
                    [0] => {
                        self.flights.insert(n, Flight { id, end, link });
                        return Some(Scoped { n, end, birth });
                    }
                    [3 | 4 | 5 | 10 | 20] => self.answer(id, reply),
                    _ => self.answer(id, &[UNAVAILABLE]),
                }
            } else if late(end) || !super::super::session::valid_hub_reply(reply) {
                self.answer(id, &[IN_DOUBT]);
            } else {
                self.answer(id, reply);
            }
        } else {
            return None;
        }
        self.read(child, notices);
        None
    }

    fn direct(
        &mut self,
        child: &Child,
        n: u64,
        ticket: Option<u64>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let Some(flight) = self.flights.get_mut(&n) else {
            return;
        };
        let Some(LinkStep::Scope(_, policy)) = flight.link else {
            return;
        };
        match ticket {
            Some(ticket) => flight.link = Some(LinkStep::Directory(ticket, policy)),
            None => {
                let id = flight.id;
                self.flights.remove(&n);
                self.answer(id, &[UNAVAILABLE]);
                self.read(child, notices);
            }
        }
    }

    fn linked(
        &mut self,
        child: &Child,
        n: u64,
        ticket: u64,
        reply: &[u8],
        notices: &mut Vec<ChildNotice>,
    ) -> Option<LocalLink> {
        let LinkStep::Directory(expected, policy) = self.flights.get(&n)?.link? else {
            return None;
        };
        if expected != ticket {
            return None;
        }
        let Flight { id, end, .. } = self.flights.remove(&n)?;
        match directory_reply(reply) {
            _ if late(end) => self.answer(id, &[DEADLINE]),
            None => self.answer(id, &[UNAVAILABLE]),
            Some(Err(answer)) => self.answer(id, answer),
            Some(Ok(registration)) => {
                return Some(LocalLink {
                    id,
                    registration,
                    policy,
                });
            }
        }
        self.read(child, notices);
        None
    }

    fn expire(&mut self, now: u64) {
        let late: Vec<u64> = self
            .flights
            .iter()
            .filter(|(_, f)| f.end <= now)
            .map(|(n, _)| *n)
            .collect();
        for n in late {
            if let Some(f) = self.flights.remove(&n) {
                let status = if f.link.is_some() { DEADLINE } else { IN_DOUBT };
                self.answer(f.id, &[status]);
            }
        }
        if self
            .input
            .deadline(&self.conn.input)
            .is_some_and(|end| end <= now)
        {
            self.input.close(&mut self.conn);
        }
        self.conn.flush();
        self.conn.paused = !self.conn.output.is_empty();
    }

    fn abandon(&mut self) {
        if self.asked.take().is_some() {
            self.reply(&[UNAVAILABLE]);
        }
        for (n, f) in std::mem::take(&mut self.flights) {
            match f.link {
                Some(LinkStep::Directory(..)) => {
                    self.flights.insert(n, f);
                }
                Some(LinkStep::Scope(..)) => self.answer(f.id, &[UNAVAILABLE]),
                None => self.answer(f.id, &[IN_DOUBT]),
            }
        }
        self.conn.flush();
        self.conn.paused = !self.conn.output.is_empty();
    }

    fn answer(&mut self, id: NonZeroU64, reply: &[u8]) {
        let frame = Exchange {
            id,
            message: Message::Answer(reply),
        }
        .encode()
        .expect("answers are checked replies");
        self.conn.output.extend_from_slice(&frame);
    }

    fn reply(&mut self, body: &[u8]) {
        self.conn
            .output
            .extend_from_slice(&(body.len() as u64).to_le_bytes());
        self.conn.output.extend_from_slice(body);
    }
}

fn late(end: u64) -> bool {
    hirsel_rt_kernel::tasks::clock::monotonic_ns() >= end
}

pub(super) enum Minted {
    Public,
    Tier0([u8; 16]),
    Tier1(std::os::fd::OwnedFd),
    Refused(u8),
}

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
        2 | 5 | 14 => field(&mut at)?,
        129 => {
            field(&mut at)?;
            word(&mut at)?;
        }
        6 | 128 => {
            field(&mut at)?;
            field(&mut at)?;
        }
        130 => {
            field(&mut at)?;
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
                stream.expire(now);
                stream.conn.watch()?;
                if let Some(next) = stream.deadline() {
                    self.places_deadlines.insert((next, child));
                }
            }
        }
        Ok(())
    }

    pub(in super::super) fn places_answered(
        &mut self,
        child: &Child,
        n: u64,
        reply: &[u8],
        notices: &mut Vec<ChildNotice>,
    ) {
        let Some(stream) = self.places_of(child) else {
            return;
        };
        let previous = stream.deadline();
        let scoped = stream.answered(child, n, reply, notices);
        let _ = stream.conn.watch();
        let next = stream.deadline();
        self.update_places_deadline(child, previous, next);
        if let Some(Scoped { n, end, birth }) = scoped {
            let ticket = self.fronts.link(child, n, end, &birth);
            if let Some(stream) = self.places_of(child) {
                stream.direct(child, n, ticket, notices);
                let _ = stream.conn.watch();
            }
        }
    }

    pub(super) fn place_linked(
        &mut self,
        ticket: u64,
        reply: &[u8],
        notices: &mut Vec<ChildNotice>,
    ) {
        let Some((child, n)) = self.fronts.unlink(ticket) else {
            return;
        };
        let Some(stream) = self.places_of(&child) else {
            return;
        };
        let previous = stream.deadline();
        let local = stream.linked(&child, n, ticket, reply, notices);
        let _ = stream.conn.watch();
        let next = stream.deadline();
        self.update_places_deadline(&child, previous, next);
        if let Some(local) = local {
            let minted = self.mint_link(&child, &local);
            if let Some(stream) = self.places_of(&child) {
                stream.answer_link(&local, minted);
                stream.read(&child, notices);
                let _ = stream.conn.watch();
            }
        }
    }

    fn mint_link(&mut self, caller: &Child, local: &LocalLink) -> Minted {
        let registration = local.registration;
        let Some(holder) = self.fronts.holder(registration).cloned() else {
            return Minted::Refused(UNAVAILABLE);
        };
        let Some((birth, hub)) = self
            .places_of(caller)
            .map(|s| (s.source(caller), !s.grants.params.is_empty()))
        else {
            return Minted::Refused(UNAVAILABLE);
        };
        let source = match &birth {
            Some(birth) => exchange::LinkSource::Child(birth),
            None if hub => exchange::LinkSource::Hub,
            None => exchange::LinkSource::Host,
        };
        let same = self
            .named_packs
            .values()
            .any(|pack| pack.holds(caller) && pack.holds(&holder));
        let minted = match self.places_of(&holder) {
            Some(stream) => stream.offer_link(registration, same, local.policy, source),
            None if !same && local.policy == exchange::LinkPolicy::SamePack => Minted::Public,
            None => Minted::Refused(UNAVAILABLE),
        };
        match &minted {
            Minted::Tier0(_) => {
                eprintln!("hirsel host: link to registration {registration}: Tier 0")
            }
            Minted::Tier1(_) => {
                eprintln!("hirsel host: link to registration {registration}: Tier 1")
            }
            Minted::Public | Minted::Refused(_) => {}
        }
        minted
    }

    pub(in crate::launcher) fn abandon_places(&mut self) {
        self.places_deadlines.clear();
        let mut kept = Vec::new();
        let mut abandon = |child: &Child, stream: &mut PlacesStream| {
            stream.abandon();
            let _ = stream.conn.watch();
            if let Some(end) = stream.deadline() {
                kept.push((end, child.clone()));
            }
        };
        for pack in self.named_packs.values_mut() {
            for (child, prepared) in pack.starting.iter_mut() {
                if let Some(stream) = prepared.places.as_mut() {
                    abandon(child, stream);
                }
            }
        }
        for (child, held) in self.children.iter_mut() {
            if let Some(stream) = held.process.as_mut().and_then(|p| p.places.as_mut()) {
                abandon(child, stream);
            }
        }
        self.places_deadlines.extend(kept);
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
