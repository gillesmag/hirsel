//! The launcher's resolver. The child cannot select a different launch, invent a
//! credential endpoint or extend its Net ceiling.
use hirsel_core_ir::release_recipe::{GrantKind, Recipe};
use hirsel_core_net::{
    CredSource, GrantRule, Name, ResolveRule,
    resolver::{self as wire, Answer, Failure, Instance},
};
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString},
    io::{self, Read},
    net::{Ipv4Addr, Ipv6Addr},
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::Command,
    ptr, thread,
};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Ceiling {
    patterns: Vec<String>,
    endpoints: BTreeMap<String, String>,
}

impl Ceiling {
    pub(crate) fn from_grants<'a>(
        rules: &[GrantRule],
        credentials: impl Iterator<Item = &'a hirsel_core_net::CredGrant>,
    ) -> Self {
        let mut ceiling = Self::default();
        for rule in rules {
            if let GrantRule::Resolve(rule) = rule {
                ceiling.patterns.push(rule.pattern_text());
            }
        }
        for grant in credentials {
            ceiling.credential(&grant.source);
        }
        ceiling
    }

    pub fn from_recipe(recipe: &Recipe) -> Self {
        let mut ceiling = Self::default();
        for grant in &recipe.launch.grants {
            match grant.kind {
                GrantKind::Net => {
                    for text in &grant.values {
                        if let Ok(GrantRule::Resolve(rule)) = GrantRule::parse(text) {
                            ceiling.patterns.push(rule.pattern_text());
                        }
                    }
                }
                GrantKind::Cred => {
                    if let [source, _] = grant.values.as_slice() {
                        ceiling.credential(source);
                    }
                }
                _ => {}
            }
        }
        ceiling
    }

    fn credential(&mut self, source: &str) {
        if let Ok(CredSource::Sts(sts)) = CredSource::parse(source) {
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

fn getaddrinfo(name: &CStr, capacity: usize) -> Answer {
    struct AddrInfo(*mut libc::addrinfo);
    impl Drop for AddrInfo {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: this owns the head returned by a successful getaddrinfo.
                unsafe { libc::freeaddrinfo(self.0) };
            }
        }
    }
    // SAFETY: zero initializes the unused C hint fields. The C string and
    // hints stay live for the call, which writes only to the out pointer.
    let hints = libc::addrinfo {
        ai_family: libc::AF_UNSPEC,
        ai_socktype: libc::SOCK_STREAM,
        ..unsafe { std::mem::zeroed() }
    };
    let mut head = ptr::null_mut();
    let code = unsafe { libc::getaddrinfo(name.as_ptr(), ptr::null(), &hints, &mut head) };
    match code {
        0 => {}
        libc::EAI_NONAME | libc::EAI_NODATA => return Ok(Vec::new()),
        code => return Err(Failure::Resolver(code)),
    }
    let list = AddrInfo(head);
    let mut entry = list.0;
    let mut addresses = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while addresses.len() < capacity && !entry.is_null() {
        // SAFETY: getaddrinfo owns a list of live records, each pointing to
        // its initialized address structure for the reported family.
        let item = unsafe { &*entry };
        let address = match item.ai_family {
            libc::AF_INET => {
                let v4 = unsafe { &*item.ai_addr.cast::<libc::sockaddr_in>() };
                Some(Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)).into())
            }
            libc::AF_INET6 => {
                let v6 = unsafe { &*item.ai_addr.cast::<libc::sockaddr_in6>() };
                Some(Ipv6Addr::from(v6.sin6_addr.s6_addr).into())
            }
            _ => None,
        };
        if let Some(address) = address
            && seen.insert(address)
        {
            addresses.push(address);
        }
        entry = item.ai_next;
    }
    Ok(addresses)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_net::resolver::{Client, Query};
    use std::net::IpAddr;

    #[test]
    fn launch_ceiling_and_host_resolver_agree() {
        use hirsel_core_layout::Os;
        let nss = match crate::host::HOST_TARGET.os() {
            Os::Linux => true,
            Os::Macos | Os::Ios => false,
        };
        if nss && std::env::var_os("HIRSEL_TEST_NSS").is_none() {
            // Configure NSS only in the isolated test process. Other tests and
            // the host's nsswitch.conf retain their normal resolver order.
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("hosts.c");
            std::fs::write(&source, include_str!("../testdata/replay_resolver.c")).unwrap();
            let link = crate::test_fixtures::test_link();
            assert!(
                Command::new(link.driver())
                    .args(["-shared", "-fPIC"])
                    .arg(source)
                    .arg("-o")
                    .arg(dir.path().join("libnss_hirsellaw.so.2"))
                    .status()
                    .unwrap()
                    .success()
            );
            let mut paths = vec![dir.path().to_owned()];
            paths.extend(std::env::split_paths(
                &std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default(),
            ));
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "native_entry::resolver::tests::launch_ceiling_and_host_resolver_agree",
                    "--nocapture",
                ])
                .env("HIRSEL_TEST_NSS", "1")
                .env("LD_LIBRARY_PATH", std::env::join_paths(paths).unwrap())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            // Two oracle lookups, two complete Net queries, two limited ones
            // and one STS query. Refusals below never enter NSS.
            assert_eq!(
                String::from_utf8_lossy(&output.stderr)
                    .matches("resolver called\n")
                    .count(),
                7
            );
            return;
        }
        hirsel_test_platform::resolver::configure();
        let fixture = std::env::var_os("HIRSEL_TEST_NSS").is_some();
        let endpoint = if fixture { "sts.test" } else { "localhost" };
        let source =
            format!("sts:arn:aws:iam::123456789012:role/demo at:{endpoint}:443 file:/token");
        let credential = hirsel_core_net::CredGrant::new("c", &source, "mac").unwrap();
        let ceiling = Ceiling::from_grants(
            &[GrantRule::parse("Resolve *").unwrap()],
            [&credential].into_iter(),
        );
        let connect = || {
            let mut cmd = Command::new("child");
            let peer = ceiling.start(&mut cmd, None).unwrap();
            let token = cmd
                .get_envs()
                .find(|(key, _)| *key == wire::INSTANCE_ENV)
                .unwrap()
                .1
                .unwrap();
            (
                peer,
                hirsel_core_ids::hex::decode(token.to_str().unwrap())
                    .unwrap()
                    .try_into()
                    .unwrap(),
            )
        };
        let (peer, token) = connect();
        let client = Client::new(peer, token);
        let (other, _) = connect();
        assert_eq!(
            Client::new(other, token).lookup(Query::Net(endpoint, 2)),
            Err(Failure::Denied)
        );
        assert_eq!(
            client.lookup(Query::Sts(&wire::cred_binding("other child"))),
            Err(Failure::Denied)
        );
        let names = if fixture {
            ["DUP.TEST.", "relative"]
        } else {
            ["localhost.", "localhost"]
        };
        for name in names {
            let oracle = getaddrinfo(&CString::new(name).unwrap(), usize::MAX).unwrap();
            assert!(!oracle.is_empty());
            assert_eq!(client.lookup(Query::Net(name, 8)), Ok(oracle.clone()));
            assert_eq!(client.lookup(Query::Net(name, 1)), Ok(oracle[..1].to_vec()));
        }
        let addresses = client
            .lookup(Query::Sts(&wire::cred_binding(&source)))
            .unwrap();
        if fixture {
            let expected: [IpAddr; 2] = ["::1".parse().unwrap(), "192.0.2.17".parse().unwrap()];
            assert_eq!(addresses, expected);
            assert_eq!(client.lookup(Query::Net("no-record.test", 4)), Ok(vec![]));
        } else {
            assert_eq!(addresses, getaddrinfo(c"localhost", usize::MAX).unwrap());
        }
    }
}
