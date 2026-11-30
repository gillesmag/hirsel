import Foundation

final class EmbedRoomPlayback: @unchecked Sendable {
    private let lock = NSLock()
    private var playback: RoomPlayback?
    private var members = 0

    func configure(rate: UInt32, minDelayUs: UInt32, tick: @escaping @Sendable (Data) throws -> UInt32) throws {
        let next = try RoomPlayback(rate: rate, minDelayUs: minDelayUs, id: UUID(), tick: tick)
        lock.withLock { playback = next }
    }

    func apply(_ event: RoomEvent, arrivalUs: UInt64) throws {
        switch event {
        case .full:
            lock.withLock { playback?.tracks.removeAll() }
        case .peers(let change):
            // On renewal the relay lists every old admission first in left. A new
            // admission in the same event may already have reused one of those IDs.
            let (config, retired) = lock.withLock {
                let retired = change.renewed ? members : 0
                members += change.joined.count - change.left.count
                return (playback.map { ($0.id, $0.tick) }, retired)
            }
            guard let (id, select) = config else { return }
            // Run the application's selector outside the lock.
            let ticks = try change.states.map { try $0.state.map(select) }
            lock.withLock {
                guard playback?.id == id else { return }
                if change.renewed || change.incarnation == nil { playback?.tracks.removeAll() }
                for peer in change.joined { playback?.tracks.removeValue(forKey: UInt32(peer.peer)) }
                for (entry, tick) in zip(change.states, ticks) {
                    let peer = UInt32(entry.peer)
                    if let tick, let state = entry.state {
                        playback?.observe(peer, tick: tick, state: state, arrivalUs: arrivalUs)
                    } else {
                        playback?.tracks.removeValue(forKey: peer)
                    }
                }
                for peer in change.left.dropFirst(retired) {
                    playback?.tracks.removeValue(forKey: UInt32(peer))
                }
            }
        default:
            break
        }
    }

    func sample(_ peer: UInt64, nowUs: UInt64) -> RoomSample<Data>? {
        guard let id = UInt32(exactly: peer) else { return nil }
        return lock.withLock { playback?.sample(id, at: nowUs) }
    }
}
