//! Dev desk calls over a dedicated child socket or the packed launcher's control stream.
use super::*;
use session::{DeskAsker, DeskTarget};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};

type Reply = Result<(u64, Vec<u8>), String>;

#[derive(Clone)]
pub(crate) enum DeskEndpoint {
    Dedicated(Arc<Mutex<Option<DevEndpoint>>>),
    Packed(SyncSender<DeskCall>),
}

impl DeskEndpoint {
    pub(crate) fn exchange(
        &self,
        ask: u64,
        pin: u64,
        target: DeskTarget,
        frame: Vec<u8>,
        timeout: Duration,
    ) -> Reply {
        match self {
            Self::Dedicated(endpoint) => exchange_child(endpoint, ask, pin, target, frame, timeout),
            Self::Packed(requests) => {
                let (reply, answer) = mpsc::channel();
                let deadline = Instant::now() + timeout;
                let command = HostCommand::DeskAt(ask, DeskAsker::Operator, pin, target, frame);
                requests
                    .try_send(DeskCall {
                        ask,
                        command,
                        deadline,
                        reply,
                    })
                    .map_err(|error| match error {
                        TrySendError::Full(_) => "Busy: a dev desk call is queued".to_owned(),
                        TrySendError::Disconnected(_) => "Conflict: dev Place stopped".to_owned(),
                    })?;
                answer
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .map_err(|error| match error {
                        mpsc::RecvTimeoutError::Timeout => {
                            "Busy: dev Place desk reply timed out".to_owned()
                        }
                        mpsc::RecvTimeoutError::Disconnected => {
                            "Conflict: dev Place stopped".to_owned()
                        }
                    })?
            }
        }
    }
}

pub(crate) struct DeskCall {
    ask: u64,
    command: HostCommand,
    deadline: Instant,
    reply: Sender<Reply>,
}

pub(super) struct PackedDesk {
    sender: SyncSender<DeskCall>,
    requests: Receiver<DeskCall>,
    pending: Option<DeskCall>,
}

impl PackedDesk {
    pub(super) fn new() -> Self {
        let (sender, requests) = mpsc::sync_channel(1);
        Self {
            sender,
            requests,
            pending: None,
        }
    }

    pub(super) fn endpoint(&self) -> DeskEndpoint {
        DeskEndpoint::Packed(self.sender.clone())
    }

    pub(super) fn forward(&mut self, send: impl FnOnce(&HostCommand) -> bool) {
        let now = Instant::now();
        if self
            .pending
            .as_ref()
            .is_some_and(|call| call.deadline <= now)
        {
            self.pending = None;
        }
        if self.pending.is_some() {
            return;
        }
        if let Ok(call) = self.requests.try_recv()
            && now < call.deadline
        {
            if send(&call.command) {
                self.pending = Some(call);
            } else {
                let _ = call
                    .reply
                    .send(Err("Conflict: dev Place stopped".to_owned()));
            }
        }
    }

    pub(super) fn answer(&mut self, ask: u64, pin: u64, frame: Vec<u8>) {
        if self.pending.as_ref().is_some_and(|call| call.ask == ask) {
            let call = self.pending.take().unwrap();
            let _ = call.reply.send(Ok((pin, frame)));
        }
    }
}

pub(crate) struct DevEndpoint {
    pub(super) stream: UnixStream,
    input: Vec<u8>,
    pub(super) closed: bool,
}

impl DevEndpoint {
    pub(crate) fn new(stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            input: Vec::new(),
            closed: false,
        })
    }

    pub(super) fn fill(&mut self) {
        let mut buffer = [0; 1 << 16];
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) => return self.closed = true,
                Ok(n) => self.input.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return self.closed = true,
            }
        }
    }

    pub(super) fn frame(&mut self) -> Option<Vec<u8>> {
        let size = u32::from_le_bytes(self.input.get(..4)?.try_into().unwrap()) as usize;
        if size > session::MAX_FRAME {
            self.closed = true;
            return None;
        }
        let body = self.input.get(4..4 + size)?.to_vec();
        self.input.drain(..4 + size);
        Some(body)
    }
}

/// Sends one `HostCommand::DeskAt` frame over the live dev child's HostControl socketpair
/// and waits for its matching `HostReply::Desk`.
fn exchange_child(
    endpoint: &Arc<Mutex<Option<DevEndpoint>>>,
    ask: u64,
    pin: u64,
    target: DeskTarget,
    frame: Vec<u8>,
    timeout: Duration,
) -> Result<(u64, Vec<u8>), String> {
    let mut guard = endpoint
        .lock()
        .map_err(|_| "Conflict: dev desk endpoint poisoned".to_owned())?;
    let Some(conn) = guard.as_mut() else {
        return Err("Conflict: no serving Place in dev session".to_owned());
    };
    if conn.closed {
        return Err("Conflict: dev Place stopped".to_owned());
    }
    let deadline = Instant::now() + timeout;
    let send = (|| -> io::Result<()> {
        conn.stream.set_nonblocking(false)?;
        hirsel_host_tools::socket_option(conn.stream.set_write_timeout(Some(timeout)))?;
        write_frame(
            &mut conn.stream,
            &HostCommand::DeskAt(ask, DeskAsker::Operator, pin, target, frame),
        )?;
        conn.stream.set_nonblocking(true)?;
        Ok(())
    })();
    if let Err(error) = send {
        let _ = conn.stream.set_nonblocking(true);
        return Err(format!("Conflict: dev desk send failed: {error}"));
    }
    while Instant::now() < deadline {
        conn.fill();
        while let Some(raw) = conn.frame() {
            match HostReply::decode(&raw) {
                Ok(HostReply::Desk(got_ask, answered, reply, _)) if got_ask == ask => {
                    return Ok((answered, reply));
                }
                Ok(_) => {}
                Err(error) => {
                    return Err(format!("Conflict: malformed dev desk reply: {error}"));
                }
            }
        }
        if conn.closed {
            return Err("Conflict: dev Place stopped".to_owned());
        }
        std::thread::sleep(
            Duration::from_millis(5).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    Err("Busy: dev Place desk reply timed out".to_owned())
}
