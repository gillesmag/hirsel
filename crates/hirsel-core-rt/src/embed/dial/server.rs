//! Place-side dialer for the native embed ABI fixtures.
use super::{BYTES_ROWS, push_released, round8, wait_on_thread};
use hirsel_core_layout::cross::{CLIENT, SEQ};
use hirsel_rt_kernel::unit::ledger::{
    Took, UnitCtx,
    conn::{Client, Inbox, Sent},
};
use hirsel_rt_kernel::unit::packing::CrossSend;
use hirsel_rt_kernel::units_lang::ClientH;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

fn begin_seal(unit: &mut UnitCtx, inbox: Inbox, sealing: &mut HashMap<usize, Inbox>) {
    let key = Arc::as_ptr(&inbox.0) as usize;
    unit.seal(&inbox);
    sealing.insert(key, inbox);
}

/// `std.wsock.Dial` crossing rows: `back`, `accept`, then `credential: Bytes` at offset 16.
pub(in crate::embed) const DIAL_ROWS: [[u64; 4]; 3] =
    [[0, CLIENT, 0, 0], [8, CLIENT, 0, 0], [16, SEQ, 1, 1]];

/// Events produced by [`DialServer::poll_event`].
pub enum DialServerEvent {
    /// New session connection accepted (`conn_id`).
    Connected(usize),
    /// Raw bytes received from `conn_id`.
    Bytes(usize, Vec<u8>),
    /// Peer closed `conn_id`.
    Closed(usize),
    /// Dialer client dropped; server should shut down.
    DialerClosed,
}

/// Minimal in-process `Dial` server over `UnitCtx::unfunded()` for harness fixtures
/// that emulate a Hirsel runner place without linking `units`/`units_lang` directly.
pub struct DialServer {
    pub accept_code: u16,
    pub stalled_reader: Option<usize>,
    unit: UnitCtx,
    dial_inbox: Inbox,
    dial_key: usize,
    sessions: HashMap<usize, (Inbox, Client)>,
    sealing: HashMap<usize, Inbox>,
    pending: VecDeque<(Took, usize)>,
}

impl DialServer {
    /// Open `Inbox[Dial]` and offer its client to `launch::maybe_capture_dialer`.
    pub fn bind_and_capture() -> Self {
        let mut unit = UnitCtx::unfunded();
        hirsel_rt_kernel::readiness::Readies::bind(
            unit.port.clone(),
            hirsel_rt_kernel::unit::UnitKey::NONE,
            None,
        );
        let (dial_inbox, dial_client) = unit.conn_open(16, 40, 16 * 4096, 40, &DIAL_ROWS);
        crate::embed::launch::maybe_capture_dialer(&dial_client);
        let mut pending = VecDeque::new();
        push_released(&mut pending, unit.drop_client(dial_client));
        let dial_key = Arc::as_ptr(&dial_inbox.0) as usize;
        Self {
            unit,
            accept_code: 101,
            stalled_reader: None,
            dial_inbox,
            dial_key,
            sessions: HashMap::new(),
            sealing: HashMap::new(),
            pending,
        }
    }

    /// Block until the next server event arrives.
    pub fn next_event(&mut self) -> DialServerEvent {
        loop {
            let (took, ident) = wait_on_thread(&mut self.unit, &mut self.pending);
            match took {
                Took::SealAnswer => {
                    if let Some(inbox) = self.sealing.remove(&ident) {
                        let (_, rel) = self.unit.clean(&inbox);
                        push_released(&mut self.pending, rel);
                    }
                }
                Took::Close if ident == self.dial_key => return DialServerEvent::DialerClosed,
                Took::Close => {
                    if let Some((inbox, out_c)) = self.sessions.remove(&ident) {
                        push_released(&mut self.pending, self.unit.drop_client(out_c));
                        begin_seal(&mut self.unit, inbox, &mut self.sealing);
                        return DialServerEvent::Closed(ident);
                    }
                }
                Took::Item if ident == self.dial_key => {
                    let mut pair: Option<(Client, Client)> = None;
                    let _ = self.dial_inbox.receive_cross(|_, flat, _, _| {
                        // SAFETY: `Dial` begins `[back: *mut ClientH, accept: *mut ClientH]`; this
                        // fixture binds nobody and leaves the credential unread.
                        unsafe {
                            let back = ClientH::take(flat.cast::<*mut ClientH>().read_unaligned());
                            let acc =
                                ClientH::take(flat.add(8).cast::<*mut ClientH>().read_unaligned());
                            pair = Some((back, acc));
                        }
                        Ok::<(), ()>(())
                    });
                    if let Some((back, acc)) = pair {
                        let (to_inbox, to_client) =
                            self.unit.conn_open(8, 24, 65536, 24, &BYTES_ROWS);
                        let to_key = Arc::as_ptr(&to_inbox.0) as usize;
                        let to_ptr = ClientH::publish(to_client);
                        let mut acc_flat = [0u8; 16];
                        // SAFETY: `Accepted` layout: `to` @ 0, `code` @ 8.
                        unsafe {
                            acc_flat
                                .as_mut_ptr()
                                .cast::<*mut ClientH>()
                                .write_unaligned(to_ptr);
                            acc_flat
                                .as_mut_ptr()
                                .add(8)
                                .cast::<u16>()
                                .write_unaligned(self.accept_code);
                            let sent = UnitCtx::send_cross(
                                &acc.0,
                                CrossSend::new(acc_flat.as_ptr()),
                                0,
                                false,
                                || &mut self.unit,
                            );
                            if !matches!(sent, Sent::Accepted) {
                                let client = ClientH::take(to_ptr);
                                push_released(&mut self.pending, self.unit.drop_client(client));
                            }
                        }
                        push_released(&mut self.pending, self.unit.drop_client(acc));
                        self.sessions.insert(to_key, (to_inbox, back));
                        return DialServerEvent::Connected(to_key);
                    }
                }
                Took::Item if self.stalled_reader == Some(ident) => {}
                Took::Item => {
                    let mut buf = Vec::new();
                    if let Some((inbox, _)) = self.sessions.get(&ident) {
                        while inbox
                            .receive_cross(|_, flat, content, _| {
                                // SAFETY: `Bytes` flat header + `content`.
                                unsafe {
                                    let len = flat.add(8).cast::<u64>().read_unaligned() as usize;
                                    if len > 0 {
                                        buf.extend_from_slice(std::slice::from_raw_parts(
                                            content, len,
                                        ));
                                    }
                                }
                                Ok::<(), ()>(())
                            })
                            .is_some()
                        {}
                    }
                    if !buf.is_empty() {
                        return DialServerEvent::Bytes(ident, buf);
                    }
                }
                _ => {}
            }
        }
    }

    /// Send raw bytes back to `conn_id`.
    pub fn send_bytes(&mut self, conn_id: usize, raw: &[u8]) {
        let Some((_, out_c)) = self.sessions.get(&conn_id) else {
            return;
        };
        Self::write(&mut self.unit, &mut self.pending, out_c, raw);
    }

    fn write(
        unit: &mut UnitCtx,
        pending: &mut VecDeque<(Took, usize)>,
        client: &Client,
        raw: &[u8],
    ) {
        let len = raw.len() as u64;
        let carrier = [raw.as_ptr() as u64, len, len];
        // SAFETY: carrier and payload stay live until this send settles.
        let sent = unsafe {
            UnitCtx::send_cross(
                &client.0,
                CrossSend::new(carrier.as_ptr().cast()),
                round8(len),
                true,
                || &mut *unit,
            )
        };
        if let Sent::Waiting(id) = sent {
            let mut deferred = VecDeque::new();
            loop {
                let (took, key) = wait_on_thread(unit, pending);
                match took {
                    Took::Accepted(done) if done == id => break,
                    Took::Closed(done) if done == id => {
                        drop(unit.closed_value(id));
                        break;
                    }
                    other => deferred.push_back((other, key)),
                }
            }
            deferred.append(pending);
            *pending = deferred;
        }
    }

    pub fn disconnect(&mut self, id: usize, final_bytes: &[u8]) {
        let (inbox, client) = self.sessions.remove(&id).unwrap();
        begin_seal(&mut self.unit, inbox, &mut self.sealing);
        if !final_bytes.is_empty() {
            Self::write(&mut self.unit, &mut self.pending, &client, final_bytes);
        }
        push_released(&mut self.pending, self.unit.drop_client(client));
    }

    /// Seal and drain all inboxes cleanly before returning from the place worker.
    pub fn shutdown(mut self) {
        for (_, (inbox, out_c)) in self.sessions.drain() {
            push_released(&mut self.pending, self.unit.drop_client(out_c));
            begin_seal(&mut self.unit, inbox, &mut self.sealing);
        }
        begin_seal(&mut self.unit, self.dial_inbox, &mut self.sealing);
        while !self.sealing.is_empty() {
            let (t, k) = wait_on_thread(&mut self.unit, &mut self.pending);
            if matches!(t, Took::SealAnswer) {
                if let Some(inbox) = self.sealing.remove(&k) {
                    let (_, rel) = self.unit.clean(&inbox);
                    push_released(&mut self.pending, rel);
                }
            }
        }
    }
}
