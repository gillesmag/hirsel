//! The launcher's resolver. The child cannot select a different launch, invent a
//! credential endpoint or extend its Net ceiling.
use hirsel_core_net::{
    CredSource, ResolveRule,
    resolver::{self as wire, Instance},
};
use std::{
    collections::BTreeMap,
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
        let (child, instance) = self.channel(lifecycle)?;
        command.env(wire::INSTANCE_ENV, hirsel_core_ids::hex::encode(&instance));
        Ok(child)
    }

    /// The private lookup stream of a packed Execution, or a dedicated child's control slot.
    pub fn channel(&self, lifecycle: Option<&UnixStream>) -> io::Result<(UnixStream, Instance)> {
        let (host, child) = UnixStream::pair()?;
        let mut instance = Instance::default();
        std::fs::File::open("/dev/urandom")?.read_exact(&mut instance)?;
        if let Some(lifecycle) = lifecycle {
            wire::send_stream(&host, wire::LIFECYCLE, lifecycle)?;
        }
        let broker = wire::Broker::new(
            instance,
            self.patterns
                .iter()
                .map(|p| ResolveRule::new(p).ok_or_else(wire::invalid))
                .collect::<io::Result<_>>()?,
            self.endpoints.clone(),
        );
        thread::Builder::new()
            .name("hirsel-resolver-channel".into())
            .spawn(move || wire::serve(host, broker))?;
        Ok((child, instance))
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
