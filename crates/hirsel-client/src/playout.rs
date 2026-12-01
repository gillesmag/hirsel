//! Room state playout: a per-peer clock that replays states at the pace they were published.
use std::sync::Arc;

/// Past this horizon a sample is stale.
pub const MAX_DELAY_US: u64 = 250_000;
const HISTORY: usize = 64;

/// `past_us` is how far the playout clock stands past the newest state (0 inside history), so a
/// caller can extrapolate from `after`.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomSample {
    pub before: Arc<[u8]>,
    pub after: Arc<[u8]>,
    pub fraction: f64,
    pub past_us: u64,
    pub stale: bool,
}

impl RoomSample {
    fn new(before: &Arc<[u8]>, after: &Arc<[u8]>, fraction: f64, past_us: u64) -> Self {
        Self {
            before: before.clone(),
            after: after.clone(),
            fraction,
            past_us,
            stale: past_us > MAX_DELAY_US,
        }
    }
}

/// Reads a state's tick. The kernel has already checked the bytes against the Room's state type.
pub type Tick = fn(&[u8]) -> Option<u32>;

#[derive(Clone)]
struct Point {
    tick: u32,
    media_us: i64,
    state: Arc<[u8]>,
}

#[derive(Clone, Default)]
struct Track {
    states: Vec<Point>,
    transits: Vec<i64>,
    origin_us: i64,
    /// The last sample's clock reading and the media time it played.
    cursor: Option<(u64, i64)>,
}

#[derive(Clone)]
pub(crate) struct RoomPlayback {
    rate: u32,
    min_delay_us: u32,
    pub id: u64,
    pub tick: Tick,
    tracks: Vec<(u32, Track)>,
}

impl RoomPlayback {
    pub fn new(rate: u32, min_delay_us: u32, id: u64, tick: Tick) -> Option<Self> {
        ((1..=1_000_000).contains(&rate) && u64::from(min_delay_us) <= MAX_DELAY_US).then(|| Self {
            rate,
            min_delay_us,
            id,
            tick,
            tracks: Vec::new(),
        })
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
    }

    pub fn remove(&mut self, peer: u32) {
        self.tracks.retain(|(id, _)| *id != peer);
    }

    pub fn retain(&mut self, mut keep: impl FnMut(u32) -> bool) {
        self.tracks.retain(|(id, _)| keep(*id));
    }

    /// The playout delay covers one publication interval plus the arrival jitter, as NetEq's
    /// does: its buffer span counts the newest packet's duration on top of the arrival-delay
    /// quantile it targets (webrtc modules/audio_coding/neteq/packet_buffer.cc,
    /// PacketBuffer::GetSpanSamples). Jitter is the nearest-rank 95th percentile transit above
    /// the least, rounded up to the end of its millisecond; the interval is the lower median gap
    /// between retained states' media times.
    fn delay_us(track: &Track, min_delay_us: u32) -> i64 {
        let mut sorted = track.transits.clone();
        sorted.sort_unstable();
        let spread = sorted[(95 * sorted.len()).div_ceil(100) - 1] - sorted[0];
        let mut gaps: Vec<i64> = track
            .states
            .windows(2)
            .map(|pair| pair[1].media_us - pair[0].media_us)
            .collect();
        gaps.sort_unstable();
        let interval = if gaps.is_empty() {
            0
        } else {
            gaps[gaps.len().div_ceil(2) - 1]
        };
        ((spread / 1000 + 1) * 1000 + interval)
            .max(i64::from(min_delay_us))
            .min(MAX_DELAY_US as i64)
    }

    pub fn observe(&mut self, peer: u32, tick: u32, state: &[u8], arrival_us: u64) {
        let media_us = i64::from(tick) * 1_000_000 / i64::from(self.rate);
        let point = Point {
            tick,
            media_us,
            state: state.into(),
        };
        let at = match self.tracks.iter().position(|(id, _)| *id == peer) {
            Some(at) => at,
            None => {
                self.tracks.push((peer, Track::default()));
                self.tracks.len() - 1
            }
        };
        let track = &mut self.tracks[at].1;
        if track
            .states
            .first()
            .is_some_and(|oldest| tick < oldest.tick)
        {
            *track = Track::default();
        }
        match track.states.iter().position(|held| held.tick >= tick) {
            Some(i) if track.states[i].tick == tick => track.states[i] = point,
            Some(i) => {
                track.states.insert(i, point);
                if track.states.len() > HISTORY {
                    track.states.remove(0);
                }
            }
            None => {
                track.states.push(point);
                if track.states.len() > HISTORY {
                    track.states.remove(0);
                }
                track.transits.push(arrival_us as i64 - media_us);
                if track.transits.len() > HISTORY {
                    track.transits.remove(0);
                }
                let least = *track.transits.iter().min().unwrap();
                track.origin_us = least + Self::delay_us(track, self.min_delay_us);
            }
        }
    }

    /// The clock runs on through a dry spell, so a gap never adds its length to the delay.
    pub fn sample(&mut self, peer: u32, now_us: u64) -> Option<RoomSample> {
        let track = &mut self.tracks.iter_mut().find(|(id, _)| *id == peer)?.1;
        let last = track.states.last()?;
        let now = track.cursor.map_or(now_us, |(seen, _)| seen.max(now_us));
        let mut at = now.wrapping_sub(track.origin_us as u64) as i64;
        if let Some((seen, media)) = track.cursor {
            // The cursor follows the clock within a tenth, so a moved origin never jumps it.
            let elapsed = (now - seen) as i64;
            let slew = elapsed / 10;
            at = at.min(media + elapsed + slew).max(media + elapsed - slew);
        }
        track.cursor = Some((now, at));
        if at > last.media_us {
            return Some(RoomSample::new(
                &last.state,
                &last.state,
                0.0,
                (at - last.media_us) as u64,
            ));
        }
        let mut previous = &track.states[0];
        for next in &track.states {
            if at <= previous.media_us {
                break;
            }
            if at < next.media_us {
                let fraction =
                    (at - previous.media_us) as f64 / (next.media_us - previous.media_us) as f64;
                return Some(RoomSample::new(&previous.state, &next.state, fraction, 0));
            }
            previous = next;
        }
        Some(RoomSample::new(&previous.state, &previous.state, 0.0, 0))
    }
}
