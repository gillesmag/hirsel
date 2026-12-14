//! APP-6 local tool readiness channel.
//!
//! The session starts each tool with four Env names:
//! `HIRSEL_DEV_READY` (loopback `host:port` of the session's private channel),
//! `HIRSEL_DEV_SESSION` (32 lowercase hex), `HIRSEL_DEV_GENERATION` (decimal u64) and
//! `HIRSEL_DEV_INPUT` (the declared input: `input:<consumer>/<slot>` or
//! `route:<host><path>`). The tool connects and writes one UTF-8 line of at most 4096 bytes:
//!
//! `{"channel":"hirsel.dev.ready.v1","session":"<hex>","generation":<n>,"input":"<input>","endpoint":"<scheme>://<loopback>:<port>"}\n`
//!
//! with exactly those five keys, `scheme` `http` or `tcp`. The session answers `ok\n` or
//! `refused <reason>\n` and closes. Only the current generation of a declared input in this
//! session is accepted; a restart removes the dead generation until its replacement is ready.
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};

pub const CHANNEL: &str = "hirsel.dev.ready.v1";
pub use hirsel_core_net::{
    DEV_GENERATION as ENV_GENERATION, DEV_INPUT as ENV_INPUT, DEV_READY as ENV_CHANNEL,
    DEV_SESSION as ENV_SESSION,
};
const MAX_FRAME: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Announcement {
    pub channel: String,
    pub session: String,
    pub generation: u64,
    pub input: String,
    pub endpoint: String,
}

pub fn parse(line: &[u8]) -> Result<Announcement, String> {
    let line = line.strip_suffix(b"\n").ok_or("unterminated frame")?;
    if line.len() > MAX_FRAME {
        return Err("frame too long".into());
    }
    let a: Announcement =
        serde_json::from_slice(line).map_err(|e| format!("malformed frame: {e}"))?;
    if a.channel != CHANNEL {
        return Err(format!("unknown channel {}", a.channel));
    }
    let (scheme, address) = a
        .endpoint
        .split_once("://")
        .ok_or("endpoint has no scheme")?;
    let address: SocketAddr = address.parse().map_err(|_| "endpoint is not ip:port")?;
    if !matches!(scheme, "http" | "tcp") || !address.ip().is_loopback() || address.port() == 0 {
        return Err("endpoint must be a loopback http:// or tcp:// listener".into());
    }
    Ok(a)
}

/// Session-owned readiness state for declared tool inputs.
pub struct ReadyGate {
    session: String,
    channel: String,
    generations: BTreeMap<String, u64>,
    ready: BTreeMap<String, (u64, String)>,
}

impl ReadyGate {
    pub fn new(session: String, channel: String) -> Self {
        Self {
            session,
            channel,
            generations: BTreeMap::new(),
            ready: BTreeMap::new(),
        }
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// Begin a tool generation for `input` and return the Env names it starts with. The
    /// previous generation's upstream leaves service now.
    pub fn start(&mut self, input: &str) -> Vec<(String, String)> {
        let generation = self.generations.entry(input.into()).or_insert(0);
        *generation += 1;
        self.ready.remove(input);
        vec![
            (ENV_CHANNEL.into(), self.channel.clone()),
            (ENV_SESSION.into(), self.session.clone()),
            (ENV_GENERATION.into(), generation.to_string()),
            (ENV_INPUT.into(), input.into()),
        ]
    }

    pub fn accept(&mut self, a: &Announcement) -> Result<(), String> {
        if a.session != self.session {
            return Err("another session's announcement".into());
        }
        let current = *self.generations.get(&a.input).ok_or("undeclared input")?;
        if a.generation != current {
            return Err("stale tool generation".into());
        }
        match self.ready.get(&a.input) {
            Some((_, endpoint)) if *endpoint == a.endpoint => Ok(()),
            Some(_) => Err("conflicting endpoint for this generation".into()),
            None => {
                self.ready
                    .insert(a.input.clone(), (a.generation, a.endpoint.clone()));
                Ok(())
            }
        }
    }

    /// The ready upstream for `input`, if its current generation announced one.
    pub fn upstream(&self, input: &str) -> Option<&str> {
        self.ready.get(input).map(|(_, e)| e.as_str())
    }
}

/// Answer one connection on the private channel.
pub fn answer(stream: TcpStream, gate: &mut ReadyGate) -> io::Result<Result<(), String>> {
    let mut line = Vec::new();
    BufReader::new(stream.try_clone()?)
        .take(MAX_FRAME as u64 + 2)
        .read_until(b'\n', &mut line)?;
    let verdict = parse(&line).and_then(|a| gate.accept(&a));
    let mut stream = stream;
    match &verdict {
        Ok(()) => stream.write_all(b"ok\n")?,
        Err(why) => stream.write_all(format!("refused {why}\n").as_bytes())?,
    }
    Ok(verdict)
}
