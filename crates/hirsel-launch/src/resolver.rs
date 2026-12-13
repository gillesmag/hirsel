use hirsel_resolver::{self as wire, Instance, ResolveRule, StsSource};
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
    pub fn resolve(&mut self, pattern: String) {
        self.patterns.push(pattern);
    }

    pub fn credential(&mut self, source: &str) {
        if let Some(sts) = StsSource::parse(source)
            && sts.needs_resolver()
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

    pub fn start(
        &self,
        command: &mut Command,
        lifecycle: Option<&UnixStream>,
    ) -> io::Result<UnixStream> {
        let (child, instance) = self.channel(lifecycle)?;
        command.env(wire::INSTANCE_ENV, hirsel_core_ids::hex::encode(&instance));
        Ok(child)
    }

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
        #[cfg(hirsel_fault_laws)]
        let broker = broker.with_lookup(fault_lookup::provider());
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

#[cfg(hirsel_fault_laws)]
mod fault_lookup;
#[cfg(hirsel_fault_laws)]
pub use fault_lookup::arm;

#[cfg(test)]
#[path = "resolver_tests.rs"]
mod tests;
