//! The public operator listeners and the private Catalog stream handoff.
use super::ready::{READ, Readiness, ReadyEvent, Watch};
use super::session::{Event, Wire};
use crate::operator::{Answer, Ask};
use crate::operator_cli::{
    context, pairing,
    transport::{self, CONNECT_TIMEOUT, tls},
};
use hirsel_core_net::sign_key::Generated;
use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::{Semaphore, oneshot, watch};

const HANDOFF: &str = "launcher-operator.sock";
const PENDING: usize = 32;
const CONNECTIONS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Session {
    generation: u64,
    pid: libc::pid_t,
}

struct Offer {
    session: Session,
    slot: u64,
    key: [u8; 32],
    pairing: bool,
}

struct Broker {
    offers: mpsc::SyncSender<Offer>,
    wake: UnixDatagram,
    session: watch::Receiver<Option<Session>>,
    next: std::sync::atomic::AtomicU64,
    pending: Mutex<BTreeMap<u64, (Session, oneshot::Sender<UnixStream>)>>,
}

struct Slot<'a>(&'a Broker, u64);
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.pending.lock().unwrap().remove(&self.1);
    }
}

impl Broker {
    async fn offer(
        &self,
        session: Session,
        key: [u8; 32],
        pairing: bool,
    ) -> io::Result<UnixStream> {
        use std::sync::atomic::Ordering::Relaxed;
        let slot = self
            .next
            .try_update(Relaxed, Relaxed, |n| n.checked_add(1))
            .map_err(|_| io::Error::other("operator handoff slots exhausted"))?;
        let (ready, incoming) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap();
            if pending.len() >= PENDING {
                return Err(io::Error::other("operator handoff is busy"));
            }
            pending.insert(slot, (session, ready));
        }
        let _slot = Slot(self, slot);
        self.offers
            .try_send(Offer {
                session,
                slot,
                key,
                pairing,
            })
            .map_err(io::Error::other)?;
        match self.wake.send(&[1]) {
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e),
        }
        tokio::time::timeout(CONNECT_TIMEOUT, incoming)
            .await
            .map_err(|_| io::ErrorKind::TimedOut)?
            .map_err(io::Error::other)
    }

    async fn claim(&self, socket: UnixStream) -> io::Result<()> {
        let session = self.session.borrow().ok_or(io::ErrorKind::NotConnected)?;
        let socket = socket.into_std()?;
        if super::bootstrap::peer_pid(&socket) != Some(session.pid) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut socket = UnixStream::from_std(socket)?;
        let slot = tokio::time::timeout(CONNECT_TIMEOUT, async {
            if socket.read_u32_le().await? != 8 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            socket.read_u64_le().await
        })
        .await
        .map_err(|_| io::ErrorKind::TimedOut)??;
        let mut pending = self.pending.lock().unwrap();
        if *self.session.borrow() == Some(session)
            && pending
                .get(&slot)
                .is_some_and(|(owner, _)| *owner == session)
        {
            if let Some((_, ready)) = pending.remove(&slot) {
                let _ = ready.send(socket);
            }
        }
        Ok(())
    }
}

pub(super) struct Remote {
    wake: UnixDatagram,
    watch: Watch,
    offers: mpsc::Receiver<Offer>,
    session: watch::Sender<Option<Session>>,
    generation: u64,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    sockets: [PathBuf; 2],
}

impl Remote {
    pub(super) fn start(poll: &Readiness, addr: SocketAddr, state: &Path) -> io::Result<Self> {
        let sockets = [state.join(HANDOFF), state.join(pairing::LOCAL_SOCKET)];
        let handoff = super::cli::bind_control(&sockets[0])?;
        let local = super::cli::bind_control(&sockets[1])?;
        handoff.set_nonblocking(true)?;
        local.set_nonblocking(true)?;
        let host = context::identity(state)?;
        let founder = Arc::new(context::pairing_identity(state)?);
        let tcp = std::net::TcpListener::bind(addr)?;
        let addr = tcp.local_addr()?;
        tcp.set_nonblocking(true)?;
        let (wake, notify) = UnixDatagram::pair()?;
        wake.set_nonblocking(true)?;
        notify.set_nonblocking(true)?;
        let ready_watch = poll.watch(wake.as_raw_fd(), READ)?;
        let (out, offers) = mpsc::sync_channel(PENDING);
        let (session, sessions) = watch::channel(None);
        let (stop, stopped) = oneshot::channel();
        let (ready, started) = mpsc::sync_channel(0);
        let broker = Arc::new(Broker {
            offers: out,
            wake: notify,
            session: sessions,
            next: 1.into(),
            pending: Mutex::default(),
        });
        let state = state.to_owned();
        let thread = std::thread::Builder::new()
            .name("hirsel-operator-listener".into())
            .spawn(move || {
                let run = || -> io::Result<()> {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?;
                    runtime.block_on(async {
                        let profile = hirsel_tls::OwnedKex::provisioned()?;
                        let quic = quinn::Endpoint::server(tls::server(&host, profile)?, addr)?;
                        let tcp = TcpListener::from_std(tcp)?;
                        let handoff = tokio::net::UnixListener::from_std(handoff)?;
                        let local = tokio::net::UnixListener::from_std(local)?;
                        if ready.send(Ok(())).is_ok() {
                            Server {
                                quic,
                                profile,
                                tcp,
                                local,
                                handoff,
                                host: Arc::new(host),
                                founder,
                                state,
                                broker,
                            }
                            .run(stopped)
                            .await;
                        }
                        Ok(())
                    })
                };
                if let Err(e) = run() {
                    let _ = ready.send(Err(e));
                }
            })?;
        let remote = Self {
            wake,
            watch: ready_watch,
            offers,
            session,
            generation: 0,
            stop: Some(stop),
            thread: Some(thread),
            sockets,
        };
        started.recv().map_err(io::Error::other)??;
        Ok(remote)
    }

    pub(super) fn session(&mut self, pid: Option<libc::pid_t>) {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("operator host generation");
        self.session.send_replace(pid.map(|pid| Session {
            generation: self.generation,
            pid,
        }));
    }

    pub(super) fn offers(&self, events: &[ReadyEvent]) -> Vec<Event> {
        if !self.watch.fired(events) {
            return Vec::new();
        }
        while self.wake.recv(&mut [0]).is_ok() {}
        let current = *self.session.borrow();
        self.offers
            .try_iter()
            .filter(|offer| Some(offer.session) == current)
            .map(|offer| Event::OperatorOffer(offer.slot, offer.key.to_vec(), offer.pairing))
            .collect()
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            #[expect(
                clippy::disallowed_methods,
                reason = "joined in drop: resuming the panic mid-unwind would abort, and the panic hook already reported it"
            )]
            let _ = thread.join();
        }
        for path in &self.sockets {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct Server {
    quic: quinn::Endpoint,
    profile: hirsel_tls::OwnedKex,
    tcp: TcpListener,
    local: tokio::net::UnixListener,
    handoff: tokio::net::UnixListener,
    host: Arc<tls::Identity>,
    founder: Arc<Generated>,
    state: PathBuf,
    broker: Arc<Broker>,
}

impl Server {
    async fn run(self, mut stopped: oneshot::Receiver<()>) {
        let quic = Arc::new(Semaphore::new(CONNECTIONS));
        let pairing = Arc::new(Semaphore::new(CONNECTIONS));
        let handoff = Arc::new(Semaphore::new(PENDING));
        let invitations = Arc::new(Mutex::new(pairing::Invitations::default()));
        loop {
            let deadline = invitations.lock().unwrap().next_deadline();
            tokio::select! {
                _ = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at.into()).await,
                        None => std::future::pending::<()>().await,
                    }
                } => invitations.lock().unwrap().expire(),
                _ = &mut stopped => break,
                Some(incoming) = self.quic.accept() => {
                    let profile = self.profile;
                    let Ok(permit) = quic.clone().try_acquire_owned() else { incoming.refuse(); continue; };
                    let broker = self.broker.clone();
                    tokio::spawn(async move { let _permit = permit; let _ = exchange(incoming, &broker, profile).await; });
                }
                Ok((socket, _)) = self.tcp.accept() => {
                    let Ok(permit) = pairing.clone().try_acquire_owned() else { continue; };
                    let broker = self.broker.clone();
                    let state = self.state.clone();
                    let invitations = invitations.clone();
                    let host = self.host.clone();
                    let founder = self.founder.clone();
                    tokio::spawn(async move { let _permit = permit; let _ = pair(socket, &broker, &state, &invitations, &founder, &host).await; });
                }
                Ok((socket, _)) = self.handoff.accept() => {
                    let Ok(permit) = handoff.clone().try_acquire_owned() else { continue; };
                    let broker = self.broker.clone();
                    tokio::spawn(async move { let _permit = permit; let _ = broker.claim(socket).await; });
                }
                Ok((mut socket, _)) = self.local.accept() => {
                    if socket.peer_cred().is_ok_and(|cred| cred.uid() == crate::operator::operator_uid())
                        && self.broker.session.borrow().is_some()
                    {
                        if let Ok(permit) = handoff.clone().try_acquire_owned()
                            && let Ok(invitation) = invitations.lock().unwrap().issue(&self.founder.public) {
                            tokio::spawn(async move {
                                let _permit = permit;
                                let _ = tokio::time::timeout(CONNECT_TIMEOUT, socket.write_all(&invitation.encode())).await;
                            });
                        }
                    }
                }
            }
        }
    }
}

async fn exchange(
    incoming: quinn::Incoming,
    broker: &Broker,
    profile: hirsel_tls::OwnedKex,
) -> io::Result<()> {
    let conn = tokio::time::timeout(CONNECT_TIMEOUT, incoming.into_future())
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
        .map_err(io::Error::other)?;
    let evidence = tls::peer(&conn, profile)?;
    let hirsel_tls::PeerAuth::PresentedEd25519(key) = evidence.auth else {
        return Err(io::Error::other("operator client key required"));
    };
    let (send, recv) = tokio::time::timeout(CONNECT_TIMEOUT, conn.accept_bi())
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
        .map_err(io::Error::other)?;
    let mut sessions = broker.session.clone();
    let session = sessions
        .borrow_and_update()
        .ok_or(io::ErrorKind::NotConnected)?;
    tokio::select! {
        _ = sessions.changed() => (),
        result = async {
            let socket = broker.offer(session, key, false).await?;
            transport::relay(socket, send, recv).await;
            Ok::<_, io::Error>(())
        } => result?,
    }
    Ok(())
}

async fn read_answer(socket: &mut UnixStream) -> io::Result<Answer> {
    let size = socket.read_u32_le().await? as usize;
    if size > 4096 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut frame = vec![0; size];
    socket.read_exact(&mut frame).await?;
    Answer::decode(&frame)
}

async fn catalog(state: &Path) -> io::Result<u128> {
    let mut socket = UnixStream::connect(state.join(hirsel_bundled::OPERATOR_SOCKET)).await?;
    let ask = Ask::Identify.encode();
    socket.write_u32_le(ask.len() as u32).await?;
    socket.write_all(&ask).await?;
    match read_answer(&mut socket).await? {
        Answer::Catalog(hi, lo) => Ok(u128::from(hi) << 64 | u128::from(lo)),
        _ => Err(io::Error::other("Catalog identity unavailable")),
    }
}

async fn pair(
    socket: tokio::net::TcpStream,
    broker: &Broker,
    state: &Path,
    invitations: &Mutex<pairing::Invitations>,
    founder: &Generated,
    host: &tls::Identity,
) -> io::Result<()> {
    let mut sessions = broker.session.clone();
    let session = sessions
        .borrow_and_update()
        .ok_or(io::ErrorKind::NotConnected)?;
    tokio::select! {
        _ = sessions.changed() => Err(io::ErrorKind::ConnectionAborted.into()),
        result = pairing::serve(socket, invitations, founder, host, async || catalog(state).await, async |key| {
            let mut handoff = broker.offer(session, key, true).await?;
            match read_answer(&mut handoff).await? {
                Answer::OperatorKey(confirmed, true) if confirmed == key => Ok(()),
                _ => Err(io::Error::other("Catalog refused operator enrollment")),
            }
        }) => result,
    }
}
