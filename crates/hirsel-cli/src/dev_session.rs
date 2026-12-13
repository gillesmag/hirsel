use crate::call::{decode, encode};
use hirsel_core_ids::hex;
use hirsel_sdk::{Describe, Schema, entry_path};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{SocketAddr, TcpStream},
    sync::{Arc, Mutex, Weak, mpsc::TryRecvError},
};

use super::{
    Error,
    channel::DevChannel,
    stopped,
    transport::{Bell, DevChannelRoute, Incoming, Rejoin, Request, Socket, Upgrade},
};

#[path = "dev_session_calls.rs"]
mod session_calls;

pub(super) enum Release {
    Place(Arc<Describe>),
    Plain,
}

impl Release {
    pub(super) fn describe(&self) -> Option<&Describe> {
        match self {
            Self::Place(describe) => Some(describe.as_ref()),
            Self::Plain => None,
        }
    }
}

pub(super) fn schema_changed(old: &Describe, new: &Describe) -> bool {
    old.exported.iter().any(|prev| {
        !new.exported.iter().any(|next| {
            next.identity == prev.identity
                && next.args_fp() == prev.args_fp()
                && next.result_fp() == prev.result_fp()
                && next.recovery().map(hirsel_sdk::Recovery::wire_name)
                    == prev.recovery().map(hirsel_sdk::Recovery::wire_name)
        })
    })
}

pub(super) type Current = Arc<Mutex<Releases>>;

#[derive(Default)]
pub(super) struct Releases {
    active: Option<Arc<Release>>,
    switching: bool,
    sessions: Vec<Weak<Bell>>,
    key: Option<String>,
    calls: Option<super::calls::SharedCallRing>,
}

impl Releases {
    pub(super) fn set_calls(&mut self, calls: super::calls::SharedCallRing) {
        self.calls = Some(calls);
    }

    pub(super) fn calls(&self) -> Option<super::calls::SharedCallRing> {
        self.calls.clone()
    }
    pub(super) fn for_member(name: &str) -> Current {
        Arc::new(Mutex::new(Self {
            key: crate::launcher::place_key(name).map(str::to_owned),
            ..Self::default()
        }))
    }

    pub(super) fn watch(&mut self, bell: &Arc<Bell>) {
        self.sessions.retain(|session| session.strong_count() > 0);
        self.sessions.push(Arc::downgrade(bell));
    }

    pub(super) fn snapshot(&self) -> (Option<Arc<Release>>, bool) {
        (self.active.clone(), self.switching)
    }

    pub(super) fn publish(&mut self, release: Option<Release>) {
        self.active = release.map(Arc::new);
        self.switching = false;
        self.wake_sessions();
    }

    pub(super) fn switching(&mut self, under_way: bool) {
        self.switching = under_way;
        if !under_way {
            self.wake_sessions();
        }
    }

    pub(super) fn wake_sessions(&mut self) {
        self.sessions.retain(|session| {
            let Some(bell) = session.upgrade() else {
                return false;
            };
            bell.ring();
            true
        });
    }
}

pub(super) struct Route {
    pub(super) prefix: String,
    pub(super) backend: SocketAddr,
    pub(super) current: Current,
    pub(super) channel: Option<DevChannel>,
    pub(super) automatic: bool,
}

fn route<'a>(routes: &'a [Route], target: &[u8]) -> Option<&'a Route> {
    let end = target
        .iter()
        .position(|&byte| byte == b'?' || byte == b'#')
        .unwrap_or(target.len());
    let path = &target[..end];
    routes
        .iter()
        .filter(|route| {
            let prefix = route.prefix.as_bytes();
            path.starts_with(prefix)
                && (prefix == b"/" || path.len() == prefix.len() || path[prefix.len()] == b'/')
                && (!route.automatic || !plain(&route.current))
        })
        .max_by_key(|route| route.prefix.len())
}

fn plain(current: &Current) -> bool {
    matches!(
        current.lock().unwrap().active.as_deref(),
        Some(Release::Plain)
    )
}

#[derive(Default)]
struct Session {
    hello: Option<Value>,
    subs: BTreeMap<u32, Value>,
    room_states: BTreeMap<u32, Vec<u8>>,
    owed_room_states: BTreeSet<u32>,
    /// Send IDs, credit and queue handles belong to one physical connection.
    used_window: bool,
    rejoined: bool,
    welcomes: usize,
    ping: Option<Vec<u8>>,
    latest: Option<Vec<u8>>,
    tracker: session_calls::CallTracker,
}

impl Session {
    fn new(calls: Option<super::calls::SharedCallRing>) -> Self {
        Self {
            tracker: session_calls::CallTracker::new(calls),
            ..Self::default()
        }
    }
}

fn recovery_matches(entry: Option<hirsel_sdk::Recovery>, want: &Value) -> bool {
    match (entry, want["tag"].as_str()) {
        (None, Some("None")) => true,
        (Some(recovery), Some("Some")) => {
            let expected = match recovery {
                hirsel_sdk::Recovery::Recovered => "Recovered",
                hirsel_sdk::Recovery::Unrecovered => "Unrecovered",
                hirsel_sdk::Recovery::Participating => "Participating",
            };
            want["value"]["tag"].as_str() == Some(expected)
        }
        _ => false,
    }
}

fn number(value: &Value) -> Result<u32, Error> {
    Ok(u32::try_from(
        value.as_u64().ok_or("missing frame number")?,
    )?)
}

fn authentication_close(payload: &[u8]) -> bool {
    let Some(&[high, low]) = payload.get(..2) else {
        return false;
    };
    matches!(u16::from_be_bytes([high, low]), 1008 | 4401 | 4402 | 4405)
}

impl Session {
    fn from_client(
        &mut self,
        codec: &Schema,
        raw: &[u8],
        upstream: Option<&Socket>,
        describe: Option<&Describe>,
    ) -> Result<bool, Error> {
        let frame = decode(codec, raw)?;
        let values = &frame["values"];
        match frame["tag"].as_str() {
            Some("Hello") if self.hello.is_none() => {
                self.tracker.on_hello(&frame, describe);
                self.hello = Some(frame);
            }
            _ if self.hello.is_none() => {
                return Err("a development client sent a frame before Hello".into());
            }
            Some("Subscribe") => {
                let sub = number(&values[0])?;
                self.tracker.on_subscribe(sub, &frame);
                self.subs.insert(sub, frame);
            }
            Some("Unsubscribe") => {
                let sub = number(&frame["value"])?;
                self.subs.remove(&sub);
                self.room_states.remove(&sub);
                self.owed_room_states.remove(&sub);
            }
            Some("Set") => {
                let sub = number(&values[0])?;
                if values[1]["tag"] == "Some" {
                    self.room_states.insert(sub, raw.to_vec());
                } else {
                    self.room_states.remove(&sub);
                    self.owed_room_states.remove(&sub);
                }
            }
            Some("Call" | "CallPiece" | "Window" | "QueueResume") => {
                if upstream.is_none() || self.rejoined {
                    return Ok(false);
                }
                self.used_window = true;
                self.tracker.on_client_call_frame(&frame);
            }
            Some("Ping") => self.ping = Some(raw.to_vec()),
            Some("Latest") => self.latest = Some(raw.to_vec()),
            _ => {}
        }
        if let Some(upstream) = upstream {
            upstream.send(raw)?;
        }
        Ok(true)
    }

    fn from_server(
        &mut self,
        codec: &Schema,
        raw: &[u8],
        upstream: &Socket,
        client: &Socket,
    ) -> Result<(), Error> {
        let frame = decode(codec, raw)?;
        self.observe_server(&frame)?;
        client.send(raw)?;
        if frame["tag"] == "Live" {
            for part in frame["value"].as_array().into_iter().flatten() {
                if part["tag"] == "Complete"
                    && part["values"][1]["tag"] == "Some"
                    && let Ok(sub) = number(&part["values"][0])
                    && self.owed_room_states.remove(&sub)
                    && let Some(set_raw) = self.room_states.get(&sub)
                {
                    upstream.send(set_raw)?;
                }
            }
        }
        Ok(())
    }

    fn observe_server(&mut self, frame: &Value) -> Result<(), Error> {
        let values = &frame["values"];
        match frame["tag"].as_str() {
            Some("Batch" | "Reset") => {
                self.tracker.on_batch_or_reset(frame);
                if frame["tag"] == "Reset" {
                    self.subs.clear();
                    self.room_states.clear();
                    self.owed_room_states.clear();
                }
            }
            Some("Ended") => {
                let sub = number(&values[0])?;
                self.tracker.on_ended(sub, &values[1]);
                if self.subs.remove(&sub).is_some()
                    && values[1]["tag"] == "Failed"
                    && values[1]["value"]["tag"] == "Raised"
                    && values[1]["value"]["value"] == 5
                {
                    eprintln!(
                        "hirsel dev: warning: subscription {sub} ended with Raised(5). If this is a query, declare a slot with runner.slot for each runner.cover name and bind it to the covered collection."
                    );
                }
                self.room_states.remove(&sub);
                self.owed_room_states.remove(&sub);
            }
            Some("Welcome") => {
                self.tracker.on_welcome(frame);
                self.welcomes += 1;
            }
            Some("Placed") => {
                self.welcomes += 1;
            }
            Some("Revoked") => self.tracker.on_revoked(&frame["value"]),
            Some("Pong") => self.ping = None,
            Some("LatestPosition") => self.latest = None,
            _ => {}
        }
        Ok(())
    }

    fn rejoin(
        &mut self,
        codec: &Schema,
        upstream: &Socket,
        client: &Socket,
        describe: &Describe,
        rejoin: &Rejoin<'_>,
    ) -> Result<(), Error> {
        let Some(mut hello) = self.hello.clone() else {
            return Ok(());
        };
        let wants = hello["values"][0]
            .as_array_mut()
            .ok_or("missing Hello wants")?;
        for want in wants.iter_mut() {
            let old = want["identity"]
                .as_str()
                .and_then(hex::decode)
                .ok_or("missing entry identity")?;
            let args_fp = want["args_fp"]
                .as_u64()
                .ok_or("missing argument fingerprint")?;
            let result_fp = want["result_fp"]
                .as_u64()
                .ok_or("missing result fingerprint")?;
            if describe.exported.iter().any(|entry| {
                entry.identity == old
                    && entry.args_fp() == args_fp
                    && entry.result_fp() == result_fp
                    && recovery_matches(entry.recovery(), &want["recovery"])
            }) {
                continue;
            }
            let Ok(path) = entry_path(&old) else { continue };
            let mut candidates = describe.exported.iter().filter(|entry| {
                matches!(
                    entry.kind(),
                    hirsel_sdk::EntryKind::Query
                        | hirsel_sdk::EntryKind::Room
                        | hirsel_sdk::EntryKind::Transact
                        | hirsel_sdk::EntryKind::Compute
                ) && entry.args_fp() == args_fp
                    && entry.result_fp() == result_fp
                    && recovery_matches(entry.recovery(), &want["recovery"])
                    && entry_path(&entry.identity).ok() == Some(path)
            });
            if let Some(entry) = candidates.next()
                && candidates.next().is_none()
            {
                want["identity"] = json!(hex::encode(&entry.identity));
            }
        }
        self.rejoined = self.welcomes > 0;
        let replies = 1 + wants.len();
        self.tracker.on_hello(&hello, Some(describe));
        upstream.send_rejoin(&encode(codec, &hello)?, rejoin)?;
        let mut gone_slots = BTreeSet::new();
        for i in 0..replies {
            let Incoming::Binary(raw) = rejoin.receive(upstream)? else {
                return Err("Place closed while restoring a development session".into());
            };
            let frame = decode(codec, &raw)?;
            let expected = if i == 0 { "Welcome" } else { "Placed" };
            if frame["tag"] != expected {
                return Err(
                    format!("expected {expected} when restoring a development session").into(),
                );
            }
            if i > 0 && frame["value"]["tag"] == "Gone" {
                gone_slots.insert((i - 1) as u32);
            }
            if i >= self.welcomes {
                self.observe_server(&frame)?;
                client.send_rejoin(&raw, rejoin)?;
            }
        }
        let mut ended = Vec::new();
        for (&sub, frame) in &self.subs {
            if gone_slots.contains(&number(&frame["values"][1])?) {
                ended.push(sub);
            }
        }
        for sub in ended {
            self.subs.remove(&sub);
            self.room_states.remove(&sub);
            self.owed_room_states.remove(&sub);
            let frame = json!({
                "tag": "Ended",
                "values": [sub, {"tag": "Failed", "value": {"tag": "Gone"}}],
            });
            client.send_rejoin(&encode(codec, &frame)?, rejoin)?;
        }
        for (&sub, frame) in &self.subs {
            let mut fresh = frame.clone();
            // The server must send a complete group even if the old group was resumable.
            // Room peer IDs belong to the Place's admission. The new roster and
            // seat go to the client unchanged, even though its subscription ID stays.
            fresh["values"][3] = json!({"tag":"None"});
            upstream.send_rejoin(&encode(codec, &fresh)?, rejoin)?;
            if self.room_states.contains_key(&sub) {
                self.owed_room_states.insert(sub);
            }
        }
        for raw in self.ping.iter().chain(&self.latest) {
            upstream.send_rejoin(raw, rejoin)?;
        }
        Ok(())
    }
}

pub(super) fn serve(
    stream: TcpStream,
    backend: SocketAddr,
    current: Current,
    channel: Option<DevChannel>,
    codec: Arc<Schema>,
) -> Result<(), Error> {
    if plain(&current) {
        return Ok(super::transport::relay_plain(stream, backend)?);
    }
    let Some(incoming) = Request::read(stream)? else {
        return Ok(());
    };
    serve_request(incoming, backend, current, channel, codec)
}

pub(super) fn serve_edge(
    stream: TcpStream,
    routes: &[Route],
    codec: Arc<Schema>,
) -> Result<(), Error> {
    let Some(incoming) = Request::read(stream)? else {
        return Ok(());
    };
    let Some(route) = incoming.target().and_then(|target| route(routes, target)) else {
        return incoming.not_found();
    };
    if plain(&route.current) {
        return incoming.pass_through(route.backend);
    }
    serve_request(
        incoming,
        route.backend,
        Arc::clone(&route.current),
        route.channel.clone(),
        codec,
    )
}

fn serve_request(
    incoming: Request,
    backend: SocketAddr,
    current: Current,
    channel: Option<DevChannel>,
    codec: Arc<Schema>,
) -> Result<(), Error> {
    if let Some(dev_channel) = &channel
        && let Some(route) = incoming.dev_channel_request()
    {
        return match route {
            DevChannelRoute::Script { head_only } => incoming.serve_dev_script(head_only),
            DevChannelRoute::Events => incoming.serve_dev_events(dev_channel),
        };
    }
    let (mut joined, manifest) = {
        let releases = current.lock().unwrap();
        (
            releases.active.clone(),
            incoming.manifest_request(releases.key.as_deref()),
        )
    };
    if let Some(head_only) = manifest {
        return incoming.serve_manifest(head_only, joined.as_deref().and_then(Release::describe));
    }
    let Some(Upgrade {
        client,
        upstream,
        request,
        bell,
        wait,
    }) = incoming.forward(backend, &current, channel.is_some())?
    else {
        return Ok(());
    };
    let calls = {
        let mut releases = current.lock().unwrap();
        releases.watch(&bell);
        releases.calls()
    };
    let mut session = Session::new(calls);
    let mut upstream = Some(upstream);
    loop {
        let (release, switching) = {
            // The proxy holds this lock when it wakes sessions after setting STOP.
            let current = current.lock().unwrap();
            if stopped() {
                return Ok(());
            }
            (current.active.clone(), current.switching)
        };
        // A resident switch rebinds a session it can serve as at Hello, so a live upstream
        // stays through a release change. One the Place closed (1012 at a switch, or a
        // stopped process) rejoins once a release other than the one it joined serves.
        // A restarted image has the same digest and a new serving process.
        if upstream.is_none()
            && !switching
            && joined.as_ref().map(Arc::as_ptr) != release.as_ref().map(Arc::as_ptr)
            && let Some(Release::Place(describe)) = release.as_deref()
        {
            let is_stopped = || {
                // Check under the same lock used to ring the stop bell.
                let _releases = current.lock().unwrap();
                stopped()
            };
            let rejoin = Rejoin::new(&wait, &is_stopped);
            let mut restore = || {
                let installed = Socket::open(backend, &request, Arc::clone(&bell), &rejoin)?;
                session.rejoin(&codec, &installed, &client, describe, &rejoin)?;
                Ok::<_, Error>(installed)
            };
            match restore() {
                Ok(installed) => upstream = Some(installed),
                Err(_) if stopped() => return Ok(()),
                Err(error) => return Err(error),
            }
            joined = release;
        }
        let mut idle = true;
        if let Some(connected) = &upstream {
            let message = connected.incoming.try_recv();
            idle &= matches!(message, Err(TryRecvError::Empty));
            match message {
                Ok(Incoming::Binary(raw)) => {
                    session.from_server(&codec, &raw, connected, &client)?;
                }
                Ok(Incoming::Close(payload)) if authentication_close(&payload) => {
                    return client.close(&payload);
                }
                Ok(Incoming::Close(_)) | Err(TryRecvError::Disconnected) => {
                    if session.used_window {
                        return client.close(&1012u16.to_be_bytes());
                    }
                    drop(upstream.take());
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        match client.incoming.try_recv() {
            Ok(Incoming::Binary(raw)) => {
                idle = false;
                if !session.from_client(
                    &codec,
                    &raw,
                    upstream.as_ref(),
                    joined.as_deref().and_then(Release::describe),
                )? {
                    return client.close(&1012u16.to_be_bytes());
                }
            }
            Ok(Incoming::Close(_)) | Err(TryRecvError::Disconnected) => return Ok(()),
            Err(TryRecvError::Empty) => {}
        }
        if idle {
            wait.recv()?;
        }
    }
}
