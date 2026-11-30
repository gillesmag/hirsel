import Foundation

public struct RoomSample<State: Sendable>: Sendable {
    public let before: State
    public let after: State
    public let fraction: Double

    package init(before: State, after: State, fraction: Double) {
        self.before = before
        self.after = after
        self.fraction = fraction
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

    mutating func observe(_ peer: UInt32, tick: UInt32, state data: Data, arrivalUs: UInt64) {
        let mediaUs = Int64(tick) * 1_000_000 / Int64(rate)
        let point = Point(tick: tick, mediaUs: mediaUs, state: data)
        var track = tracks.removeValue(forKey: peer) ?? Track()
        if let oldest = track.states.first, tick < oldest.tick { track = Track() }
        if let i = track.states.firstIndex(where: { $0.tick >= tick }) {
            if track.states[i].tick == tick { track.states[i] = point }
            else { track.states.insert(point, at: i) }
        } else {
            track.states.append(point)
            track.transits.append(Int64(arrivalUs) - mediaUs)
            if track.transits.count > 64 { track.transits.removeFirst() }
            let sorted = track.transits.sorted()
            let spread = sorted[(95 * sorted.count + 99) / 100 - 1] - sorted[0]
            let delay = min(250_000, max(Int64(minDelayUs), (spread / 1000 + 1) * 1000))
            track.originUs = sorted[0] + delay
        }
        if track.states.count > 64 { track.states.removeFirst() }
        tracks[peer] = track
    }

    mutating func sample(_ peer: UInt32, at nowUs: UInt64) -> RoomSample<Data>? {
        guard let track = tracks[peer], var previous = track.states.first, let last = track.states.last else { return nil }
        let now = max(nowUs, track.cursor?.now ?? nowUs)
        let end = UInt64(last.mediaUs) &+ UInt64(bitPattern: track.originUs)
        var at = now >= end ? last.mediaUs : Int64(bitPattern: now &- UInt64(bitPattern: track.originUs))
        if let cursor = track.cursor {
            let d = now - cursor.now
            let q = d / 10
            let remaining = UInt64(last.mediaUs - cursor.media)
            let low = min(remaining, d - q)
            let (fast, overflow) = d.addingReportingOverflow(q)
            let high = overflow ? remaining : min(remaining, fast)
            at = max(cursor.media + Int64(low), min(at, cursor.media + Int64(high)))
        }
        tracks[peer]?.cursor = (now, at)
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
