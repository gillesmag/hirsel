import Foundation
import HirselCore
import HirselLive
import HirselObservable

struct LawFailure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

func require(_ condition: Bool, _ assertion: String) throws {
    if !condition { throw LawFailure(assertion) }
}

@MainActor
func liveFeature(event: EventBinding<UInt8, HirselUnit, UInt8>,
                 write: CallBinding<UInt64, HirselResult<UInt64, HirselUnit>>,
                 session: (Data) throws -> RemoteSession) async throws {
    let budget = Budget(bytes: 1_000_000, work: 10_000)
    let config = Open(required: [.sessionMemory, .live], hard: budget, reserve: Budget(bytes: 1024, work: 32))
    let u64 = HirselCodec(UInt64.self)
    let oversized = try session(Data(repeating: 65, count: 65))
    let expected = HandshakeRefusal.subjectTooLong(limit: 64, actual: 65)
    do {
        try await oversized.submit(.open(config))
        throw LawFailure("oversized Caller reached Welcome")
    } catch let refusal as HandshakeRefusal { try require(refusal == expected, "open lost subject byte counts") }
    do {
        _ = try await oversized.next(budget)
        throw LawFailure("pre-Welcome refusal became a publication")
    } catch let refusal as HandshakeRefusal { try require(refusal == expected, "pull lost subject byte counts") }
    await oversized.close()
    try require(await oversized.handshakeRefusal == expected, "Close replaced the handshake refusal")
    print("PASS typed pre-Welcome SubjectTooLong on open and pull")

    let denied = try session(Data("deny".utf8))
    try await denied.submit(.open(config))
    guard case let .page(denial) = try await denied.next(budget),
          case let .ended(end) = denial.unit, end.reason == .fenced else {
        throw LawFailure("Runner connect hook did not deny")
    }
    await denied.release(denial.id)
    print("PASS Runner connect hook denial")

    let remote = try session(Data("allow".utf8))
    let adapter = ObservableSession(remote)
    let view = adapter.view(90, event.query)

    try await remote.submit(.open(config))
    try await remote.submit(event.query.command(90, 7))
    guard case let .needBudget(required) = try await adapter.next(Budget(bytes: 0, work: 0)) else {
        throw LawFailure("initial image did not report its pull cost")
    }
    _ = try await adapter.next(required)
    try require(try view.image() != nil && adapter.publication.events.isEmpty,
                "initial complete did not decode its unit result or replayed events")

    let id = Data([1])
    try await remote.submit(write.command(id, 9, deadline: 10_000))
    _ = try await adapter.next(budget)
    guard case let .batch(update)? = adapter.publication.unit,
          let fate = update.fates.first,
          case let .runner(.returned(answer), _) = fate.outcome else {
        throw LawFailure("Runner write did not publish its content and Fate")
    }
    try require(fate.intent == id && adapter.publication.pending.isEmpty, "pending survived its Fate")
    try require(try write.result.decode(answer) == .ok(9), "Runner write returned the wrong result")
    let image = try view.image()
    try require(image?.version == update.version && image?.rows[0]?.values.first == u64.encode(9),
                "Fate preceded its versioned image")
    try require(try view.events(event.payload) == [65, 65], "exact events lost order or multiplicity")

    try await remote.submit(event.query.command(91, 8))
    _ = try await adapter.next(budget)
    guard case let .ended(end)? = adapter.publication.unit,
          end.reason == .subscription(91, .refused(.notAllowed)) else {
        throw LawFailure("event admission did not deny the other topic")
    }
    try await remote.submit(.reconnect)
    let writer = try session(Data("allow".utf8))
    try await writer.submit(.open(config))
    let missed = Data([2])
    try await writer.submit(write.command(missed, 11, deadline: 10_000))
    guard case let .page(writePage) = try await writer.next(budget),
          case let .batch(writes) = writePage.unit,
          let written = writes.fates.first, written.intent == missed,
          case let .runner(.returned(bytes), _) = written.outcome else {
        throw LawFailure("second session did not commit during the gap")
    }
    try require(try write.result.decode(bytes) == .ok(11), "second session returned the wrong value")
    await writer.release(writePage.id)
    await writer.close()

    _ = try await adapter.next(budget)
    guard case let .gap(gap)? = adapter.publication.unit, gap.handles == [90], case nil = try view.image() else {
        throw LawFailure("transport gap preserved the old event image")
    }
    _ = try await adapter.next(budget)
    let repaired = try view.image()
    try require(repaired?.rows[0]?.values.first == u64.encode(11) && adapter.publication.events.isEmpty,
                "reconnect did not repair without replaying missed events")

    try await remote.submit(.unsubscribe(90))
    let cancelled = Task { try await adapter.next(budget) }
    cancelled.cancel()
    do {
        _ = try await cancelled.value
        throw LawFailure("cancelled pull completed")
    } catch is CancellationError {}
    let closed = Task { try await adapter.next(budget) }
    await remote.close()
    guard case .published = try await closed.value,
          case let .ended(end)? = adapter.publication.unit, end.reason == .closed, case nil = try view.image() else {
        throw LawFailure("close did not wake the pull with a terminal publication")
    }
    print("PASS Runner allowance, exact events, reconnect gap, repair, cancel, close and budgeted pull")
}

@MainActor
func roomFeature<V>(_ room: RoomBinding<HirselUnit, V, UInt64, UInt64>,
                    open: () async throws -> RemoteSession) async throws {
    func join() async throws -> RemoteSession {
        let session = try await open()
        try await session.submit(room.query.command(1, HirselUnit()))
        return session
    }
    func parts(_ session: RemoteSession) async throws -> [Part] {
        let budget = Budget(bytes: 1_000_000, work: 10_000)
        while case let .page(page) = try await session.next(budget) {
            await session.release(page.id)
            switch page.unit {
            case let .room(parts): return parts
            case .batch: continue
            default: throw LawFailure("Room ended before its next Part: \(page.unit)")
            }
        }
        throw LawFailure("Room exceeded its pull budget")
    }
    func seat(_ session: RemoteSession) async throws -> UInt32 {
        let arrival = try await parts(session)
        guard case let .complete(_, me?, _)? = arrival.first else {
            throw LawFailure("Room join did not return a seat")
        }
        return me
    }
    func updateOf(_ part: Part) -> RoomUpdate? {
        switch part {
        case let .complete(_, _, update), let .delta(_, update): return update
        case .waiting: return nil
        }
    }
    let a = try await join()
    let seatA = try await seat(a)
    let b = try await join()
    let seatB = try await seat(b)
    let joined = try await parts(a)
    try require(seatA != seatB && joined.compactMap(updateOf).flatMap(\.joined).map(\.item0) == [seatB], "Room joined seats")
    let c = try await join()
    let full = try await parts(c)
    guard case .waiting(_, .roomSeats)? = full.first else { throw LawFailure("Room at capacity") }
    await c.close()
    try await b.submit(.set(1, room.state.encode(513)))
    let set = try await parts(a)
    guard let state = set.compactMap(updateOf).flatMap(\.states).first, let value = state.item1 else { throw LawFailure("Room missing state") }
    try require(try state.item0 == seatB && room.state.decode(value) == 513, "Room state")
    try await b.submit(.send(1, seatA, room.message.encode(514)))
    let message = try await parts(a)
    guard let direct = message.compactMap(updateOf).flatMap(\.msgs).first else { throw LawFailure("Room missing message") }
    try require(try direct.item0 == seatB && direct.item1 && room.message.decode(direct.item2) == 514, "Room direct message")
    try await b.submit(.unsubscribe(1))
    let left = try await parts(a)
    try require(left.compactMap(updateOf).flatMap(\.left) == [seatB], "Room departure")
    try await a.submit(.unsubscribe(1))
    await a.close()
    await b.close()
}
