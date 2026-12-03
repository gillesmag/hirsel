//! The operator codec runs over a credential-checked Unix socket or an authenticated QUIC stream.
use crate::operator;
use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

pub(crate) mod tls;
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn address(host: &str) -> io::Result<impl Iterator<Item = SocketAddr>> {
    host.to_socket_addrs()
}

pub(super) fn connect(
    host: &str,
    pin: [u8; 32],
    identity: tls::Identity,
    observer: Option<super::Observer>,
) -> io::Result<operator::Connection> {
    let (client, remote) = UnixStream::pair()?;
    remote.set_nonblocking(true)?;
    let (ready, connected) = std::sync::mpsc::sync_channel(1);
    let host = host.to_owned();
    std::thread::Builder::new()
        .name("hirsel-operator".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            runtime.block_on(async {
                let result = open(&host, pin, &identity).await;
                let (endpoint, conn, send, recv, evidence) = match result {
                    Ok(exchange) => exchange,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                if ready.send(Ok(evidence)).is_ok() {
                    if let Ok(local) = tokio::net::UnixStream::from_std(remote) {
                        relay(local, send, recv).await;
                    }
                }
                conn.close(0u32.into(), b"");
                // Give the peer the close once; its exchange also has a negotiated idle timeout.
                drop(endpoint);
            });
        })?;
    let evidence = loop {
        if let Some(observer) = observer {
            observer.check()?;
        }
        match connected.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => break result?,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return Err(io::ErrorKind::BrokenPipe.into()),
        }
    };
    let mut operator = operator::Connection::stream(client, operator::MAX_FRAME as u64);
    operator.peer_evidence = Some(evidence);
    Ok(operator)
}

async fn open(
    host: &str,
    pin: [u8; 32],
    identity: &tls::Identity,
) -> io::Result<(
    quinn::Endpoint,
    quinn::Connection,
    quinn::SendStream,
    quinn::RecvStream,
    hirsel_tls::PeerEvidence,
)> {
    let addresses = tokio::net::lookup_host(host).await?;
    let profile = hirsel_tls::OwnedKex::provisioned()?;
    let config = tls::client(pin, identity, profile)?;
    let mut last = io::ErrorKind::AddrNotAvailable.into();
    for addr in addresses {
        let bind = if addr.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let endpoint = quinn::Endpoint::client(bind.parse().unwrap())?;
        match tokio::time::timeout(CONNECT_TIMEOUT, async {
            let conn = endpoint
                .connect_with(config.clone(), addr, "operator.hirsel")
                .map_err(io::Error::other)?
                .await
                .map_err(io::Error::other)?;
            let evidence = tls::peer(&conn, profile)?;
            let (send, recv) = conn.open_bi().await.map_err(io::Error::other)?;
            Ok::<_, io::Error>((conn, send, recv, evidence))
        })
        .await
        {
            Ok(Ok((conn, send, recv, evidence))) => {
                return Ok((endpoint, conn, send, recv, evidence));
            }
            Ok(Err(err)) => last = err,
            Err(_) => last = io::ErrorKind::TimedOut.into(),
        }
    }
    Err(last)
}

pub(crate) async fn relay(
    local: tokio::net::UnixStream,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
) {
    let (mut from_local, mut to_local) = local.into_split();
    let upload = async {
        tokio::io::copy(&mut from_local, &mut send).await?;
        send.finish().map_err(io::Error::other)?;
        Ok::<_, io::Error>(())
    };
    let download = async {
        tokio::io::copy(&mut recv, &mut to_local).await?;
        to_local.shutdown().await
    };
    let _ = tokio::try_join!(upload, download);
}
