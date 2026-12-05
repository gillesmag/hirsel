//! Strict HTTPS for Hirsel endpoints. The ordinary agent uses host WebPKI.
use hirsel_tls::{OwnedKex, PeerAuth, PeerEvidence};
use rustls::{ClientConnection, StreamOwned, pki_types::ServerName};
use std::io::{self, Read, Write};
use std::sync::Arc;
use ureq::Error;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, TcpConnector, Transport,
    TransportAdapter,
};

#[derive(Debug)]
struct OwnedConnector {
    profile: OwnedKex,
    tls: Arc<rustls::ClientConfig>,
}

struct OwnedTransport {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
    evidence: PeerEvidence,
}

impl std::fmt::Debug for OwnedTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedTransport")
            .field("peer", &self.evidence)
            .finish()
    }
}

impl<In: Transport> Connector<In> for OwnedConnector {
    type Out = OwnedTransport;

    fn connect(
        &self,
        details: &ConnectionDetails,
        transport: Option<In>,
    ) -> Result<Option<Self::Out>, Error> {
        if details.uri.scheme_str() != Some("https") {
            return Err(Error::Tls("owned endpoint requires HTTPS"));
        }
        let transport = transport.ok_or(Error::Tls("owned endpoint has no transport"))?;
        let host = details.uri.host().ok_or(Error::Tls("missing HTTPS host"))?;
        let host = host
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix(']'))
            .unwrap_or(host);
        let name =
            ServerName::try_from(host.to_owned()).map_err(|_| Error::Tls("invalid HTTPS host"))?;
        let mut conn = ClientConnection::new(self.tls.clone(), name)?;
        let mut sock = TransportAdapter::new(transport.boxed(), details.current_time.clone());
        let mut timeout = details.timeout;
        use ureq::unversioned::transport::time::{Duration, Instant};
        if let (Instant::Exact(start), Instant::Exact(now), Duration::Exact(left)) =
            (details.now, (details.current_time)(), timeout.after)
        {
            timeout.after =
                Duration::Exact(left.saturating_sub(now.saturating_duration_since(start)));
        }
        sock.set_timeout(timeout);
        conn.complete_io(&mut sock)?;
        let evidence = PeerEvidence::from_tls(
            &conn,
            self.profile,
            PeerAuth::PublicPkix,
            Some(host.to_owned()),
        )?;
        evidence.trace();
        Ok(Some(OwnedTransport {
            stream: StreamOwned::new(conn, sock),
            buffers: LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            ),
            evidence,
        }))
    }
}

impl Transport for OwnedTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        self.stream.sock.set_timeout(timeout);
        self.stream.write_all(&self.buffers.output()[..amount])?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        self.stream.sock.set_timeout(timeout);
        let n = self.stream.read(self.buffers.input_append_buf())?;
        self.buffers.input_appended(n);
        Ok(n > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.sock.get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

pub fn agent(config: ureq::config::Config, profile: OwnedKex) -> io::Result<ureq::Agent> {
    let roots = super::native_roots().map_err(io::Error::other)?;
    let tls = hirsel_tls::owned_client(profile, roots.into()).map_err(io::Error::other)?;
    let connector = TcpConnector::default().chain(OwnedConnector {
        profile,
        tls: tls.into(),
    });
    Ok(ureq::Agent::with_parts(
        config,
        connector,
        DefaultResolver::default(),
    ))
}
