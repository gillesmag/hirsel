use super::*;

pub(super) unsafe fn client_stream(state: &mut HandshakeState) -> Result<Stream, Outcome> {
    #[expect(clippy::unwrap_used, reason = "taken once, at the first step")]
    let name = state.name.take().unwrap();
    let alpn = std::mem::take(&mut state.alpn);
    // SAFETY: the issued handshake pins its run's registry through delivery.
    let run = unsafe { &*state.run };
    let cache = crate::os_tls::Cache::run(run);
    let tx_capacity = cache.settings()?.committed_ciphertext;
    // The credential loads before any byte is sent: `Tls(Key)` (TLS-1).
    let presenting = match state.client.take() {
        Some(client) => Some(off_slot(HostCall::Bounded, || {
            crate::os_tls::Presenting::load(
                client.chain,
                client.key.bytes.as_deref().map(|b| &b[..]),
            )
        })?),
        None => None,
    };
    if state.roots.is_none() && platform_tls() {
        return off_slot(HostCall::Bounded, || {
            Stream::platform(state.profile, name, alpn, presenting, tx_capacity)
        });
    }
    let auth = if matches!(state.pin, hirsel_core_net::TlsTrust::Roots(_)) {
        hirsel_tls::PeerAuth::PrivatePkix
    } else {
        hirsel_tls::PeerAuth::PublicPkix
    };
    let roots = match state.roots.take() {
        Some(roots) => roots,
        None => off_slot(HostCall::Bounded, || {
            cache.system.get_or_init(system_roots).clone()
        })
        .map_err(error)?,
    };
    // Building a client configuration can take milliseconds of CPU.
    let cacheable = state.cacheable;
    off_slot(HostCall::Bounded, || {
        let config = match &presenting {
            Some(presenting) => {
                cache.presenting_config(state.profile, roots, alpn, presenting.clone())
            }
            None => cache.client_config(state.profile, roots, alpn, cacheable),
        };
        config.and_then(|config| {
            Stream::new(state.profile, name, config, auth, presenting, tx_capacity)
        })
    })
}
