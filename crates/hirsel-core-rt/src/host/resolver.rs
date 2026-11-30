//! Who answers a hostname lookup (NET-11, and the STS endpoint of a `Cred`
//! source). A Linux or macOS Place asks its launcher, which owns libc's
//! resolver. An iOS app has no launcher and asks libc in-process.
use hirsel_core_net::resolver::{Answer, Binding};
use std::{
    io,
    os::{fd::OwnedFd, unix::net::UnixStream},
};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod provider {
    use super::*;
    use hirsel_core_net::resolver::{Client, INSTANCE_ENV, Query, SLOT, invalid};

    /// The launcher channel, absent in a raw executable.
    #[derive(Clone, Default)]
    pub(crate) struct Resolver(Option<Client>);

    impl Resolver {
        pub(crate) fn launcher(client: Client) -> Self {
            Self(Some(client))
        }

        /// The channel a launcher left in its slot, taken with `inherited`.
        pub(crate) fn receive(inherited: fn(i32) -> io::Result<OwnedFd>) -> io::Result<Self> {
            let Some(value) = std::env::var_os(INSTANCE_ENV) else {
                return Ok(Self(None));
            };
            let instance = value
                .to_str()
                .and_then(hirsel_core_ids::hex::decode)
                .and_then(|b| b.try_into().ok())
                .ok_or_else(invalid)?;
            Ok(Self::launcher(Client::new(
                UnixStream::from(inherited(SLOT)?),
                instance,
            )))
        }

        /// A launch that takes no channel refuses one that names an instance.
        pub(crate) fn without_channel() -> io::Result<Self> {
            if std::env::var_os(INSTANCE_ENV).is_some() {
                return Err(invalid());
            }
            Ok(Self(None))
        }

        /// Runner's lifecycle stream, which arrives on the channel.
        pub(crate) fn lifecycle(&self) -> Option<io::Result<UnixStream>> {
            self.0.as_ref().map(|client| {
                let stream = client.lifecycle()?;
                stream.set_nonblocking(true)?;
                Ok(stream)
            })
        }

        /// The blocking lookup for a worker thread, or none without a launcher.
        pub(crate) fn net(&self) -> Option<impl FnOnce(&str, usize) -> Answer + Send + use<>> {
            let client = self.0.clone()?;
            Some(move |name: &str, capacity: usize| client.lookup(Query::Net(name, capacity)))
        }

        /// The launcher takes the endpoint from the bound source.
        pub(crate) fn sts(&self, _host: &str, binding: &Binding) -> Option<Answer> {
            Some(self.0.as_ref()?.lookup(Query::Sts(binding)))
        }
    }
}

#[cfg(target_os = "ios")]
mod provider {
    use super::*;
    use hirsel_core_net::resolver::{Failure, getaddrinfo};

    #[derive(Clone, Default)]
    pub(crate) struct Resolver;

    impl Resolver {
        pub(crate) fn receive(_: fn(i32) -> io::Result<OwnedFd>) -> io::Result<Self> {
            Ok(Self)
        }

        pub(crate) fn without_channel() -> io::Result<Self> {
            Ok(Self)
        }

        pub(crate) fn lifecycle(&self) -> Option<io::Result<UnixStream>> {
            None
        }

        pub(crate) fn net(&self) -> Option<impl FnOnce(&str, usize) -> Answer + Send + use<>> {
            Some(lookup)
        }

        pub(crate) fn sts(&self, host: &str, _: &Binding) -> Option<Answer> {
            Some(lookup(host, usize::MAX))
        }
    }

    fn lookup(name: &str, capacity: usize) -> Answer {
        let name = std::ffi::CString::new(name).map_err(|_| Failure::Resolver(libc::EAI_NONAME))?;
        getaddrinfo(&name, capacity)
    }
}

pub(crate) use provider::Resolver;
