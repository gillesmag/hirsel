import Foundation

/// `pastUs` is how far the playout clock stands past the newest state (0 inside history), so a
/// caller can extrapolate from `after`. Past the 250 ms horizon the sample is `stale`.
public struct RoomSample<State: Sendable>: Sendable {
    public let before: State
    public let after: State
    public let fraction: Double
    public let pastUs: UInt64
    public let stale: Bool

    package init(before: State, after: State, fraction: Double, pastUs: UInt64 = 0) {
        self.before = before
        self.after = after
        self.fraction = fraction
        self.pastUs = pastUs
        self.stale = pastUs > RoomPlayback.maxDelayUs
    }
}

struct RoomPlayback: Sendable {
    struct Point: Sendable {
        let tick: UInt32
        let mediaUs: Int64
        let state: Data
    }

    struct Track: Sendable {
        var states: [Point] = []
        var transits: [Int64] = []
        var originUs: Int64 = 0
        var cursor: (now: UInt64, media: Int64)?
    }

    static let maxDelayUs: UInt64 = 250_000

    let rate: UInt32
    let minDelayUs: UInt32
    let tick: @Sendable (Data) throws -> UInt32
    let id: UUID
    var tracks: [UInt32: Track] = [:]

    init(rate: UInt32, minDelayUs: UInt32, id: UUID, tick: @escaping @Sendable (Data) throws -> UInt32) throws {
        guard (1...1_000_000).contains(rate), minDelayUs <= 250_000 else { throw HirselCodecError.invalidScalar }
        self.rate = rate
        self.minDelayUs = minDelayUs
        self.id = id
        self.tick = tick
    }

    /// The playout delay covers one publication interval plus the arrival jitter, as NetEq's does:
    /// its buffer span counts the newest packet's duration on top of the arrival-delay quantile it
    /// targets (webrtc modules/audio_coding/neteq/packet_buffer.cc, PacketBuffer::GetSpanSamples).
    /// Jitter is the nearest-rank 95th percentile transit above the least, rounded up to the end of
    /// its millisecond; the interval is the lower median gap between retained states' media times.
    static func delayUs(_ track: Track, minDelayUs: UInt32) -> Int64 {
        let sorted = track.transits.sorted()
        let spread = sorted[(95 * sorted.count + 99) / 100 - 1] - sorted[0]
        let gaps = zip(track.states.dropFirst(), track.states).map { $0.mediaUs - $1.mediaUs }.sorted()
        let interval = gaps.isEmpty ? 0 : gaps[(gaps.count + 1) / 2 - 1]
        return min(Int64(maxDelayUs), max(Int64(minDelayUs), (spread / 1000 + 1) * 1000 + interval))
    }

    mutating func observe(_ peer: UInt32, tick: UInt32, state data: Data, arrivalUs: UInt64) {
        let mediaUs = Int64(tick) * 1_000_000 / Int64(rate)
        let point = Point(tick: tick, mediaUs: mediaUs, state: data)
        var track = tracks.removeValue(forKey: peer) ?? Track()
        if let oldest = track.states.first, tick < oldest.tick { track = Track() }
        if let i = track.states.firstIndex(where: { $0.tick >= tick }) {
            if track.states[i].tick == tick { track.states[i] = point }
            else { track.states.insert(point, at: i) }
            if track.states.count > 64 { track.states.removeFirst() }
        } else {
            track.states.append(point)
            if track.states.count > 64 { track.states.removeFirst() }
            track.transits.append(Int64(arrivalUs) - mediaUs)
            if track.transits.count > 64 { track.transits.removeFirst() }
            track.originUs = track.transits.min()! + Self.delayUs(track, minDelayUs: minDelayUs)
        }
        tracks[peer] = track
    }

    /// The clock runs on through a dry spell, so a gap never adds its length to the delay.
    mutating func sample(_ peer: UInt32, at nowUs: UInt64) -> RoomSample<Data>? {
        guard let track = tracks[peer], var previous = track.states.first, let last = track.states.last else { return nil }
        let now = max(nowUs, track.cursor?.now ?? nowUs)
        var at = Int64(bitPattern: now &- UInt64(bitPattern: track.originUs))
        if let cursor = track.cursor {
            let d = Int64(now - cursor.now)
            let q = d / 10
            at = max(cursor.media + d - q, min(at, cursor.media + d + q))
        }
        tracks[peer]?.cursor = (now, at)
        if at > last.mediaUs {
            return RoomSample(before: last.state, after: last.state, fraction: 0, pastUs: UInt64(at - last.mediaUs))
        }
        for next in track.states {
            if at <= previous.mediaUs { break }
            if at < next.mediaUs {
                return RoomSample(before: previous.state, after: next.state,
                                  fraction: Double(at - previous.mediaUs) / Double(next.mediaUs - previous.mediaUs))
            }
            previous = next
        }
        return RoomSample(before: previous.state, after: previous.state, fraction: 0)
    }
}
