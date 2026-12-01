/// Script the launcher side of the actual per-call descriptor protocol.
pub(super) fn resolver_peer() -> (
    hirsel_rt_host::host::resolver::Resolver,
    std::os::unix::net::UnixStream,
) {
    let (host, place) = std::os::unix::net::UnixStream::pair().unwrap();
    let client = hirsel_core_net::resolver::Client::new(place, [42; 16]);
    (
        hirsel_rt_host::host::resolver::Resolver::launcher(client),
        host,
    )
}

pub(super) fn next_lookup(
    host: &mut std::os::unix::net::UnixStream,
    name: &str,
) -> std::os::unix::net::UnixStream {
    use hirsel_core_net::resolver as wire;
    use std::io::Read;
    let (tag, reply) = wire::receive_stream(host).unwrap();
    assert_eq!(tag, wire::NET);
    let size = u16::from_le_bytes(wire::read(host).unwrap());
    assert_eq!(usize::from(size), 25 + name.len());
    assert_eq!(wire::read::<16>(host).unwrap(), [42; 16]);
    let _capacity = u64::from_le_bytes(wire::read(host).unwrap());
    assert_eq!(usize::from(wire::read::<1>(host).unwrap()[0]), name.len());
    let mut spelling = vec![0; name.len()];
    host.read_exact(&mut spelling).unwrap();
    assert_eq!(spelling, name.as_bytes());
    reply
}

/// NET-11: without a launcher, only an Apple app that embeds the runtime
/// resolves, in-process. A raw executable has no resolver on any target.
#[test]
fn only_an_apple_embed_resolves_without_a_launcher() {
    use hirsel_rt_host::host::resolver::Resolver;
    assert!(Resolver::without_channel().unwrap().net().is_none());
    let embedded = Resolver::embedded().net();
    #[cfg(target_vendor = "apple")]
    assert_eq!(
        embedded.unwrap()("127.0.0.1", 1),
        Ok(vec![std::net::IpAddr::from([127, 0, 0, 1])])
    );
    #[cfg(not(target_vendor = "apple"))]
    assert!(embedded.is_none());
}
