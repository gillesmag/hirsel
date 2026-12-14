use crate::codec::{
    self, CallCredit, CallItem, Done, Entry, Frame, Outcome, Position, Refusal, StoreId, StreamId,
    Want, WindowWant,
};
use crate::{BITS, IMAGE_BYTES, Result, flip};
use futures_util::{SinkExt, StreamExt};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, client::IntoClientRequest},
};

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub struct Client {
    pub socket: Socket,
    pub credential: Vec<u8>,
    pub image: Vec<u8>,
    pub version: u64,
    domain: (StoreId, u32),
    pub bookmark: Option<Position>,
    pub toggle_slot: u32,
    pub board_slot: u32,
    pub stream: StreamId,
    pub repairs: usize,
    resubscribes: usize,
    subscribed: bool,
    sub: u32,
    pending: bool,
    window: Window,
    deferred: VecDeque<(Instant, Frame)>,
}

struct Window {
    epoch: u64,
    grant: CallCredit,
    frame_max: u32,
    spent_calls: u64,
    spent_bytes: u64,
}

impl Window {
    fn can_send(&self, amount: u64) -> bool {
        self.spent_calls < self.grant.calls
            && amount <= self.grant.byte_count.saturating_sub(self.spent_bytes)
            && amount + codec::CALL_FRAME_HEADER_BYTES <= u64::from(self.frame_max)
    }
    fn grant(&mut self, epoch: u64, credit: CallCredit) {
        if epoch == self.epoch
            && credit.calls >= self.grant.calls
            && credit.byte_count >= self.grant.byte_count
        {
            self.grant = credit;
        }
    }
}
impl Client {
    pub async fn connect(url: &str, wants: &[Want], credential: Option<Vec<u8>>) -> Result<Self> {
        Self::connect_bookmarked(url, wants, credential, None).await
    }

    async fn connect_bookmarked(
        url: &str,
        wants: &[Want],
        credential: Option<Vec<u8>>,
        bookmark: Option<Position>,
    ) -> Result<Self> {
        let mut request = url.into_client_request()?;
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            format!("{}, hirsel", codec::SUBPROTOCOL).parse()?,
        );
        // The credential rides the upgrade, never a frame (RUNNER-SPEC "Upgrade credential").
        let credential = credential.unwrap_or_else(|| rand::random::<[u8; 16]>().to_vec());
        request.headers_mut().insert(
            "Authorization",
            format!("Bearer {}", codec::bearer_token(&credential)).parse()?,
        );
        let (mut socket, response) = tokio_tungstenite::connect_async_with_config(
            request,
            Some(crate::websocket_config()),
            true,
        )
        .await?;
        if response
            .headers()
            .get("Sec-WebSocket-Protocol")
            .is_some_and(|s| s == "hirsel")
        {
            return match socket.next().await.transpose()? {
                Some(Message::Close(Some(close))) if u16::from(close.code) == 4405 => {
                    Err("WireRevision (4405)".into())
                }
                _ => Err("expected WireRevision close".into()),
            };
        }
        if let MaybeTlsStream::Plain(tcp) = socket.get_ref() {
            tcp.set_nodelay(true)?;
        }
        socket
            .send(Message::Binary(
                // The Runner's wire client asks for its whole call window up front.
                codec::encode(&Frame::Hello(
                    wants.to_vec(),
                    WindowWant {
                        calls: codec::CALLS_MAX,
                        byte_count: (crate::MAX_FRAME as u64) - codec::CALL_FRAME_HEADER_BYTES,
                        head_bytes: 0,
                    },
                    bookmark,
                ))
                .into(),
            ))
            .await?;
        // Mint at the server's keyed time, so the stream is never in its future.
        let (epoch, grant, frame_max, keyed_at, domain) = match read_frame(&mut socket).await? {
            Frame::Welcome(
                _,
                epoch,
                grant,
                frame_max,
                _,
                _,
                _,
                _,
                keyed_at,
                _,
                store,
                branch,
                _,
            ) => (epoch, grant, frame_max, keyed_at, (store, branch)),
            Frame::RefusedOpen(Refusal::Behind(applied)) => {
                return Err(format!("open refused: Behind({applied:?})").into());
            }
            Frame::Reset(_, _, _, done, local, ordered)
                if done.is_empty() && local.is_empty() && ordered.is_empty() =>
            {
                return Err("open refused: bookmark Reset".into());
            }
            _ => return Err("expected Welcome first".into()),
        };
        let stream = StreamId {
            t: keyed_at,
            n: rand::random(),
        };
        let mut slots = Vec::new();
        for _ in wants {
            match read_frame(&mut socket).await? {
                // Call.slot indexes the Hello list, regardless of Ready's registry slot.
                Frame::Placed(Entry::Ready(_)) => slots.push((slots.len()) as u32),
                _ => return Err("checkbox entry not Ready; pass the generated --wants file".into()),
            }
        }
        if slots.len() != 2 {
            return Err("expected [toggle, board] entries".into());
        }
        Ok(Self {
            socket,
            credential,
            image: vec![0; IMAGE_BYTES],
            version: 0,
            domain,
            bookmark,
            toggle_slot: slots[0],
            board_slot: slots[1],
            stream,
            repairs: 0,
            resubscribes: 0,
            subscribed: false,
            sub: 0,
            pending: false,
            window: Window {
                epoch,
                grant,
                frame_max,
                spent_calls: 0,
                spent_bytes: 0,
            },
            deferred: VecDeque::new(),
        })
    }
    pub async fn send(&mut self, frame: Frame) -> Result<()> {
        self.send_timed(frame).await.map(|_| ())
    }
    async fn send_timed(&mut self, frame: Frame) -> Result<Instant> {
        let message = Message::Binary(codec::encode(&frame).into());
        let at = Instant::now();
        self.socket.send(message).await?;
        Ok(at)
    }
    pub async fn subscribe(&mut self) -> Result<()> {
        self.sub = self
            .sub
            .checked_add(1)
            .ok_or("subscription ids exhausted")?;
        self.pending = true;
        self.subscribed = true;
        self.send(Frame::Subscribe(
            self.sub,
            self.board_slot,
            vec![],
            None,
            None,
            None,
        ))
        .await
    }
    pub async fn snapshot(&mut self) -> Result<usize> {
        self.subscribe().await?;
        loop {
            if let Frame::Batch(_, _, _, groups, ..) = self.receive().await?
                && let Some(whole) = groups.iter().rev().find(
                    |group| matches!(group, codec::Group::Complete(sub, ..) if *sub == self.sub),
                )
            {
                return Ok(whole.rows().len());
            }
        }
    }
    pub async fn receive(&mut self) -> Result<Frame> {
        self.receive_timed().await.map(|(_, f)| f)
    }
    pub async fn receive_timed(&mut self) -> Result<(Instant, Frame)> {
        let (at, frame) = match self.deferred.pop_front() {
            Some(deferred) => deferred,
            None => loop {
                match self.read_update().await? {
                    Some(update) => break update,
                    None => continue,
                }
            },
        };
        match &frame {
            Frame::Batch(version, _, _, groups, ..) => {
                if *version < self.version {
                    return Err("session version decreased".into());
                }
                self.version = *version;
                if apply_batch(&mut self.image, &mut self.pending, self.sub, groups)? {
                    self.repairs += 1;
                }
                self.remember(*version);
            }
            Frame::Reset(version, ..) => {
                if *version < self.version {
                    return Err("Reset version decreased".into());
                }
                self.version = *version;
                self.remember(*version);
                self.image.fill(0);
                if self.subscribed {
                    self.subscribe().await?;
                    self.resubscribes += 1;
                }
            }
            Frame::Ended(_, outcome) => return Err(format!("board ended: {outcome:?}").into()),
            _ => return Err("unexpected server frame after Placed".into()),
        }
        Ok((at, frame))
    }

    fn remember(&mut self, version: u64) {
        let (store, branch) = self.domain;
        self.bookmark = Some(Position {
            store,
            branch,
            version,
        });
    }
    async fn read_update(&mut self) -> Result<Option<(Instant, Frame)>> {
        let (at, frame) = read_frame_timed(&mut self.socket).await?;
        match frame {
            Frame::Credit(epoch, credit) => {
                self.window.grant(epoch, credit);
                Ok(None)
            }
            Frame::Batch(_, _, _, _, _, _, _, Some(credit), _) => {
                self.window.grant(self.window.epoch, credit);
                Ok(Some((at, frame)))
            }
            frame => Ok(Some((at, frame))),
        }
    }
    async fn spend(&mut self, amount: u64) -> Result<()> {
        if !self.window.can_send(amount) {
            if amount + codec::CALL_FRAME_HEADER_BYTES > u64::from(self.window.frame_max) {
                return Err("call exceeds the frame limit".into());
            }
            let head_bytes = u32::try_from(amount)?;
            // The new demand is one item: return the unused credit it cannot spend.
            let w = &mut self.window;
            w.spent_calls = w.spent_calls.max(w.grant.calls.saturating_sub(1));
            w.spent_bytes = w.spent_bytes.max(w.grant.byte_count.saturating_sub(amount));
            let demand = WindowWant {
                calls: 1,
                byte_count: amount,
                head_bytes,
            };
            let window = Frame::Window(w.epoch, demand, w.spent_calls, w.spent_bytes, vec![]);
            let epoch = w.epoch;
            self.send(window).await?;
            while !self.window.can_send(amount) {
                match self.read_update().await? {
                    Some((_, Frame::WindowRefused(e, head, _)))
                        if e == epoch && head == head_bytes =>
                    {
                        return Err("call exceeds the place window".into());
                    }
                    Some(frame) => self.deferred.push_back(frame),
                    None => (),
                }
            }
        }
        self.window.spent_calls += 1;
        self.window.spent_bytes += amount;
        Ok(())
    }
    pub async fn start_call(&mut self, p: u64, bit: u32) -> Result<()> {
        self.start_call_timed(p, bit).await.map(|_| ())
    }
    pub async fn start_call_timed(&mut self, p: u64, bit: u32) -> Result<Instant> {
        let item = CallItem {
            stream: self.stream,
            p,
            slot: self.toggle_slot,
            deadline_ms: 30_000,
            arg: bit.to_le_bytes().to_vec(),
            trace: None,
        };
        self.spend(item.credit_bytes()).await?;
        self.send_timed(Frame::Call(
            vec![codec::CallStart::StreamStart(4, item)],
            vec![],
        ))
        .await
    }
    pub async fn finish_call(&mut self, p: u64) -> Result<bool> {
        loop {
            let frame = self.receive().await?;
            let done = outcomes(frame);
            if done.len() > 1 {
                return Err("more than one outcome for a single in-flight call".into());
            }
            if let Some(done) = done.first() {
                if done.stream != self.stream || done.p != p {
                    return Err("unexpected or duplicate final outcome".into());
                }
                return returned(done);
            }
        }
    }
}

/// WIRE §3: groups apply in wire order. Every `Complete` for the subscription replaces its
/// image from empty, the first one and each repair alike, so a key absent from it is gone. A
/// `Delta` applies to the image. Returns whether a `Complete` replaced an image the
/// subscription had already completed.
fn apply_batch(
    image: &mut Vec<u8>,
    pending: &mut bool,
    sub: u32,
    groups: &[codec::Group],
) -> Result<bool> {
    let mut repaired = false;
    for group in groups.iter().filter(|group| group.sub() == sub) {
        match group {
            codec::Group::Complete(_, _, rows, _) => {
                let mut whole = vec![0; IMAGE_BYTES];
                for row in rows {
                    codec::apply_row(&mut whole, row)?;
                }
                *image = whole;
                repaired |= !*pending;
                *pending = false;
            }
            codec::Group::Delta(_, _, rows, _, _) => {
                if *pending {
                    return Err("live subscription row arrived before its Complete".into());
                }
                for row in rows {
                    codec::apply_row(image, row)?;
                }
            }
        }
    }
    Ok(repaired)
}

#[cfg(test)]
mod tests {
    use super::*;
    // A repair's `Complete` replaces the image from empty so omitted chunks are cleared.
    #[test]
    fn every_complete_replaces_the_image_from_empty() -> Result<()> {
        let mut image = vec![0; IMAGE_BYTES];
        let mut pending = true;
        let mut bits = vec![0; IMAGE_BYTES];
        bits[0] = 2;
        assert!(
            apply_batch(
                &mut image,
                &mut pending,
                2,
                &[codec::Group::changed(2, vec![codec::chunk_row(0, &bits)])]
            )
            .is_err()
        );
        assert!(!apply_batch(
            &mut image,
            &mut pending,
            2,
            &[codec::Group::whole(2, vec![codec::chunk_row(0, &bits)])]
        )?);
        assert_eq!(image[0], 2);
        assert!(apply_batch(
            &mut image,
            &mut pending,
            2,
            &[codec::Group::whole(2, vec![])]
        )?);
        assert_eq!(image[0], 0);
        Ok(())
    }
}
pub fn outcomes(frame: Frame) -> Vec<Done> {
    match frame {
        Frame::Batch(_, _, _, _, done, ..) | Frame::Reset(_, _, _, done, ..) => done,
        _ => vec![],
    }
}
pub fn returned(done: &Done) -> Result<bool> {
    match &done.outcome {
        Outcome::Returned(b) if b == &[0, 0, 0, 0, 0] => Ok(false),
        Outcome::Returned(b) if b == &[0, 0, 0, 0, 1] => Ok(true),
        other => Err(format!("toggle did not return a bool: {other:?}").into()),
    }
}
async fn read_frame(socket: &mut Socket) -> Result<Frame> {
    read_frame_timed(socket).await.map(|(_, f)| f)
}
async fn read_frame_timed(socket: &mut Socket) -> Result<(Instant, Frame)> {
    loop {
        match socket.next().await.transpose()? {
            Some(Message::Binary(bytes)) => {
                let at = Instant::now();
                return Ok((at, codec::decode(&bytes)?));
            }
            Some(Message::Ping(_)) => socket.flush().await?,
            Some(Message::Pong(_)) => (),
            _ => return Err("connection ended before the expected frame".into()),
        }
    }
}

pub fn seeded(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[derive(Debug)]
pub struct Converged {
    pub clients: usize,
    pub returned: usize,
    pub reconnects: usize,
    pub repairs: usize,
    pub resubscribes: usize,
    pub version: u64,
    pub checksum: u64,
}

pub async fn converge(
    url: &str,
    wants: &[Want],
    n: usize,
    toggles: usize,
    rate: u32,
) -> Result<Converged> {
    if n < 2 || toggles < 2 || rate == 0 {
        return Err("converge requires >=2 clients, >=2 toggles, positive rate".into());
    }
    let mut clients = Vec::new();
    for _ in 0..n {
        let mut c = Client::connect(url, wants, None).await?;
        c.snapshot().await?;
        clients.push(c);
    }
    let start = Instant::now() + Duration::from_millis(20);
    let mut tasks = JoinSet::new();
    for (id, mut client) in clients.into_iter().enumerate() {
        let url = url.to_owned();
        let wants = wants.to_vec();
        tasks.spawn(async move {
            let mut state = id as u64 + 0x1062;
            let reconnect = 1 + seeded(&mut state) as usize % (toggles - 1);
            let mut returned_bits = Vec::new();
            for j in 0..toggles {
                sleep_until(start + Duration::from_secs_f64(j as f64 / f64::from(rate))).await;
                let bit = if j < 6 {
                    [0, 7, 8, 511, 512, 999_999][j]
                } else {
                    (seeded(&mut state) % u64::from(BITS)) as u32
                };
                let p = j as u64;
                client.start_call(p, bit).await?;
                if j == reconnect {
                    // Deliberately lose a possible outcome and resend the same p on the same principal.
                    let credential = client.credential.clone();
                    let repairs = client.repairs;
                    let resubscribes = client.resubscribes;
                    let stream = client.stream;
                    let bookmark = client.bookmark;
                    drop(client);
                    client = Client::connect_bookmarked(&url, &wants, Some(credential), bookmark)
                        .await?;
                    client.stream = stream;
                    client.repairs = repairs;
                    client.resubscribes = resubscribes;
                    client.snapshot().await?;
                    client.start_call(p, bit).await?;
                }
                client.finish_call(p).await?;
                returned_bits.push(bit);
            }
            Ok::<_, crate::Error>((client, returned_bits))
        });
    }
    let mut finished = Vec::new();
    let mut oracle = vec![0; IMAGE_BYTES];
    let mut count = 0;
    while let Some(r) = tasks.join_next().await {
        let (c, bits) = r??;
        count += bits.len();
        for bit in bits {
            flip(&mut oracle, bit);
        }
        finished.push(c);
    }
    let mut fresh = Client::connect(url, wants, None).await?;
    fresh.snapshot().await?;
    if fresh.image != oracle {
        return Err("fresh server table differs from XOR of Returned toggles".into());
    }
    let version = fresh.version;
    let mut repairs = fresh.repairs;
    let mut resubscribes = fresh.resubscribes;
    for mut client in finished {
        // A sub due for repair gets its image only once its owner drains, with no commit
        // needed (RUNNER-SPEC §3 "Repair"), so the image is awaited, not only the version.
        while client.version < version || client.pending || client.image != oracle {
            let frame = tokio::time::timeout(Duration::from_secs(30), client.receive())
                .await
                .map_err(|_| "subscriber image differs from XOR of Returned toggles")??;
            if !outcomes(frame).is_empty() {
                return Err("duplicate final outcome after last call".into());
            }
        }
        repairs += client.repairs;
        resubscribes += client.resubscribes;
        client.socket.close(None).await?;
    }
    fresh.socket.close(None).await?;
    Ok(Converged {
        clients: n,
        returned: count,
        reconnects: n,
        repairs,
        resubscribes,
        version,
        checksum: fresh.image.iter().map(|&byte| u64::from(byte)).sum(),
    })
}
