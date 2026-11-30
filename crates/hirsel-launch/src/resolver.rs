//! The launcher's resolver. The child cannot select a different launch, invent a
//! credential endpoint or extend its Net ceiling.
use hirsel_core_net::{
    CredSource, Name, ResolveRule,
    resolver::{self as wire, Failure, Instance, getaddrinfo},
};
use std::{
    collections::BTreeMap,
    ffi::CString,
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::Command,
    thread,
};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Ceiling {
    patterns: Vec<String>,
    endpoints: BTreeMap<String, String>,
}

impl Ceiling {
    /// Admit lookups of names matching a `Resolve` rule's pattern text.
    pub fn resolve(&mut self, pattern: String) {
        self.patterns.push(pattern);
    }

    /// Admit the STS endpoint of a credential source, bound to that source.
    pub fn credential(&mut self, source: &str) {
        if let Ok(parsed) = CredSource::parse(source)
            && parsed.needs_resolver()
            && let CredSource::Sts(sts) = parsed
        {
            self.endpoints.insert(
                hirsel_core_ids::hex::encode(&wire::cred_binding(source)),
                sts.host,
            );
        }
    }

    pub fn needed(&self) -> bool {
        !self.patterns.is_empty() || !self.endpoints.is_empty()
    }

    /// Put the lifecycle stream (when present) in the first control message.
    /// The private channel then carries lookup messages for this child alone.
    pub fn start(
        &self,
        command: &mut Command,
        lifecycle: Option<&UnixStream>,
    ) -> io::Result<UnixStream> {
        let (mut host, child) = UnixStream::pair()?;
        let mut instance = Instance::default();
        std::fs::File::open("/dev/urandom")?.read_exact(&mut instance)?;
        command.env(wire::INSTANCE_ENV, hirsel_core_ids::hex::encode(&instance));
        if let Some(lifecycle) = lifecycle {
            wire::send_stream(&host, wire::LIFECYCLE, lifecycle)?;
        }
        let broker = Broker {
            instance,
            rules: self
                .patterns
                .iter()
                .map(|p| ResolveRule::new(p).ok_or_else(wire::invalid))
                .collect::<io::Result<_>>()?,
            endpoints: self.endpoints.clone(),
        };
        thread::Builder::new()
            .name("hirsel-resolver-channel".into())
            .spawn(move || {
                while let Ok((service, mut reply)) = wire::receive_stream(&host) {
                    let Ok(length) = wire::read(&mut host).map(u16::from_le_bytes) else {
                        break;
                    };
                    // instance + capacity + DNS length + the longest accepted spelling
                    let mut payload = [0u8; 16 + 8 + 1 + 255];
                    let Some(payload) = payload.get_mut(..usize::from(length)) else {
                        break;
                    };
                    if host.read_exact(payload).is_err() {
                        break;
                    }
                    match broker.request(service, payload) {
                        Ok((name, capacity)) => {
                            let mut destination = match reply.try_clone() {
                                Ok(stream) => stream,
                                Err(error) => {
                                    let _ = wire::write_answer(
                                        &mut reply,
                                        Err(Failure::Transport(
                                            error.raw_os_error().unwrap_or(libc::EIO),
                                        )),
                                    );
                                    continue;
                                }
                            };
                            let worker = thread::Builder::new()
                                .name("hirsel-host-resolve".into())
                                .spawn(move || {
                                    let _ = wire::write_answer(
                                        &mut destination,
                                        getaddrinfo(&name, capacity),
                                    );
                                });
                            if let Err(e) = worker {
                                let _ = wire::write_answer(
                                    &mut reply,
                                    Err(Failure::Transport(
                                        e.raw_os_error().unwrap_or(libc::EAGAIN),
                                    )),
                                );
                            }
                        }
                        Err(error) => {
                            let _ = wire::write_answer(
                                &mut reply,
                                Err(if error.raw_os_error() == Some(libc::EACCES) {
                                    Failure::Denied
                                } else {
                                    Failure::Transport(libc::EPROTO)
                                }),
                            );
                        }
                    }
                }
            })?;
        Ok(child)
    }

    pub fn direct(&self, command: &mut Command) -> io::Result<()> {
        command.env_remove(wire::INSTANCE_ENV);
        if !self.needed() {
            return Ok(());
        }
        let child = self.start(command, None)?;
        // SAFETY: only async-signal-safe fd operations run after fork. The
        // closure owns the source until Command has spawned its child.
        unsafe {
            command.pre_exec(move || {
                let fd = child.as_raw_fd();
                let rc = if fd == wire::SLOT {
                    libc::fcntl(fd, libc::F_SETFD, 0)
                } else {
                    libc::dup2(fd, wire::SLOT)
                };
                if rc < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(())
    }
}

struct Broker {
    instance: Instance,
    rules: Vec<ResolveRule>,
    endpoints: BTreeMap<String, String>,
}

impl Broker {
    fn request(&self, service: u8, mut payload: &[u8]) -> io::Result<(CString, usize)> {
        let denied = || io::Error::from_raw_os_error(libc::EACCES);
        if wire::read::<16>(&mut payload)? != self.instance {
            return Err(denied());
        }
        let (name, capacity) = match service {
            wire::NET => {
                let capacity = u64::from_le_bytes(wire::read(&mut payload)?);
                let [length] = wire::read(&mut payload)?;
                let mut bytes = vec![0; usize::from(length)];
                payload.read_exact(&mut bytes)?;
                let name = std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(Name::parse)
                    .ok_or_else(denied)?;
                if !matches!(name, Name::Dns(_))
                    || !self.rules.iter().any(|rule| rule.permits(&name))
                {
                    return Err(denied());
                }
                (
                    bytes,
                    usize::try_from(capacity).map_err(|_| wire::invalid())?,
                )
            }
            wire::STS => {
                let key = wire::read::<32>(&mut payload)?;
                (
                    self.endpoints
                        .get(&hirsel_core_ids::hex::encode(&key))
                        .ok_or_else(denied)?
                        .as_bytes()
                        .to_vec(),
                    usize::MAX,
                )
            }
            _ => return Err(wire::invalid()),
        };
        if !payload.is_empty() {
            return Err(wire::invalid());
        }
        Ok((CString::new(name).map_err(|_| wire::invalid())?, capacity))
    }
}
