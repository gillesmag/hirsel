//! Who answers a hostname lookup (NET-11, and the STS endpoint of a `Cred`
//! source). The answer follows the shape of the host, which each entry point
//! names. A Place under a launcher asks it over the inherited channel, since the
//! launcher owns libc's resolver. An Apple app embeds the runtime and has no
//! launcher, so it asks libc in-process. A raw executable has no resolver.
//! Only the embedding library holds the in-process lookup: a standalone Place
//! image never links libc's resolver.
use hirsel_core_net::resolver::{Answer, Binding};
use std::{
    io,
    os::{fd::OwnedFd, unix::net::UnixStream},
};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use hirsel_core_net::resolver::{Client, INSTANCE_ENV, Query, SLOT, invalid};

#[derive(Clone)]
enum Source {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Launcher(Client),
    #[cfg(all(target_vendor = "apple", not(feature = "standalone")))]
    InProcess,
}

/// The source of answers, absent in a raw executable.
#[derive(Clone, Default)]
pub(crate) struct Resolver(Option<Source>);

impl Resolver {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn launcher(client: Client) -> Self {
        Self(Some(Source::Launcher(client)))
    }

    /// The runtime embedded in an app process, which no launcher started.
    #[cfg(not(feature = "standalone"))]
    pub(crate) fn embedded() -> Self {
        #[cfg(target_vendor = "apple")]
        return Self(Some(Source::InProcess));
        #[cfg(not(target_vendor = "apple"))]
        Self(None)
    }

    /// The channel a launcher left in its slot, taken with `inherited`.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn without_channel() -> io::Result<Self> {
        if std::env::var_os(INSTANCE_ENV).is_some() {
            return Err(invalid());
        }
        Ok(Self(None))
    }

    /// iOS has no launcher to leave a channel.
    #[cfg(target_os = "ios")]
    pub(crate) fn receive(_: fn(i32) -> io::Result<OwnedFd>) -> io::Result<Self> {
        Ok(Self(None))
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn without_channel() -> io::Result<Self> {
        Ok(Self(None))
    }

    /// Runner's lifecycle stream, which arrives on the launcher channel.
    pub(crate) fn lifecycle(&self) -> Option<io::Result<UnixStream>> {
        match self.0.as_ref()? {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Source::Launcher(client) => Some(client.lifecycle().and_then(|stream| {
                stream.set_nonblocking(true)?;
                Ok(stream)
            })),
            #[cfg(all(target_vendor = "apple", not(feature = "standalone")))]
            Source::InProcess => None,
        }
    }

    /// The blocking lookup for a worker thread, or none without a resolver.
    pub(crate) fn net(&self) -> Option<impl FnOnce(&str, usize) -> Answer + Send + use<>> {
        let source = self.0.clone()?;
        Some(move |name: &str, capacity: usize| match source {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Source::Launcher(client) => client.lookup(Query::Net(name, capacity)),
            #[cfg(all(target_vendor = "apple", not(feature = "standalone")))]
            Source::InProcess => in_process(name, capacity),
        })
    }

    /// The STS endpoint of a bound `Cred` source. A launcher takes the endpoint
    /// from the source it bound, and an embedded runtime resolves `host`.
    #[cfg_attr(
        any(target_os = "linux", target_os = "ios", feature = "standalone"),
        expect(unused_variables)
    )]
    pub(crate) fn sts(&self, host: &str, binding: &Binding) -> Option<Answer> {
        Some(match self.0.as_ref()? {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Source::Launcher(client) => client.lookup(Query::Sts(binding)),
            #[cfg(all(target_vendor = "apple", not(feature = "standalone")))]
            Source::InProcess => in_process(host, usize::MAX),
        })
    }
}

#[cfg(all(target_vendor = "apple", not(feature = "standalone")))]
fn in_process(name: &str, capacity: usize) -> Answer {
    use hirsel_core_net::resolver::{Failure, getaddrinfo};
    let name = std::ffi::CString::new(name).map_err(|_| Failure::Resolver(libc::EAI_NONAME))?;
    getaddrinfo(&name, capacity)
}
