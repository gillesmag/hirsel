import CryptoKit
import Darwin
import Foundation
@testable import HirselCore
import HirselLive
import HirselObservable
import RemotePlace
import SecondPlace

extension Data {
    init(hex: String) {
        self.init()
        let bytes = Array(hex.utf8)
        for index in stride(from: 0, to: bytes.count, by: 2) {
            append(UInt8(String(decoding: bytes[index..<index + 2], as: UTF8.self), radix: 16)!)
        }
    }

    var hex: String { map { String(format: "%02x", $0) }.joined() }
}

struct Transcript: Decodable {
    struct Case: Decodable {
        let name: String
        let steps: [Step]
    }

    struct Step: Decodable {
        let peer: String
        let open: Bool?
        let lose: UInt32?
        let up: String?
        let down: String?
        let unit: String?
        let version: UInt64?
        let cuts: [Cut]?
        let fates: [ExpectedFate]?
        let sub: UInt32?
    }

    struct Cut: Decodable {
        let sub: UInt32
        let complete: Bool
        let rows: Int
        let digest: String
    }

    struct ExpectedFate: Decodable {
        let t: UInt64
        let n: UInt64
        let p: UInt64
        let outcome: String
    }

    let cases: [Case]
}

struct CloseLossCase: Decodable {
    let name: String
    let transportCode: UInt32
    let peerCode: UInt32?
}

extension Peer {
    mutating func call(_ item: CallItem) throws -> (CallItem, Data) {
        let id = try u64.encode(nextCall)
        nextCall += 1
        _ = try input(.host(.call(id, place.entries[Int(item.slot)].want, item.arg, item.deadline_ms, Data())))
        guard case let .call(items, local)? = sends.last, local.isEmpty, items.count == 1,
              case let .streamStart(n, sent)? = items.last, n == sent.arg.count else {
            throw LawFailure("Call missing")
        }
        try require(sent.slot == item.slot && sent.deadline_ms == item.deadline_ms && sent.arg == item.arg,
                    "Call changed its binding, argument or deadline")
        calls[key(item.stream.n, item.p)] = (sent, id)
        sends.removeAll()
        return (sent, id)
    }

    mutating func up(_ frame: Frame) throws {
        switch frame {
        case let .call(items, local):
            try require(local.isEmpty, "the recorded case expected stored calls")
            for start in items {
                guard case let .streamStart(n, item) = start, n == item.arg.count else { throw LawFailure("expected complete stored call") }
                _ = try call(item)
            }
        case let .subscribe(wire, slot, arg, cursor, _, _):
            let known = handles.keys.sorted().first { subscriptions[$0] == nil && arguments[$0] == arg }
            let handle = known ?? wire
            if known == nil {
                let entry = memoryPlace.entries[slot == 0 ? 11 : Int(slot)]
                _ = try input(.host(.subscribe(handle, entry.want, arg)))
            }
            guard case let .subscribe(actual, placed, bytes, sentCursor, _, _)? = sends.last else {
                throw LawFailure("Subscribe missing")
            }
            try require(placed == slot && bytes == arg && sentCursor == cursor, "Subscribe changed its binding")
            if let previous = handles[handle] { try require(actual > previous, "subscription ID reused") }
            if handle != wire { handles.removeValue(forKey: handle) }
            handles[wire] = actual
            subscriptions[wire] = handle
            arguments[wire] = arg
            sends.removeAll()
        case let .unsubscribe(wire):
            let handle = subscriptions.removeValue(forKey: wire)!
            _ = try input(.host(.unsubscribe(handle)))
            try require(sends.last == .unsubscribe(handles[wire]!), "Unsubscribe sent the host handle")
            images.removeValue(forKey: handle)
            handles.removeValue(forKey: wire)
            arguments.removeValue(forKey: wire)
            sends.removeAll()
        default: throw LawFailure("unexpected corpus input \(frame)")
        }
    }

    func translated(_ frames: [Done]) -> [Done] {
        frames.map {
            let (item, _) = calls[key($0.stream.n, $0.p)]!
            return Done(stream: item.stream, p: item.p, outcome: $0.outcome)
        }
    }

    mutating func down(_ frame: Frame, _ step: Transcript.Step) throws {
        let translated: Frame
        switch frame {
        case let .batch(version, by, age, groups, stored, local, ordered, credit, round):
            let groups = groups.map {
                switch $0 {
                case let .complete(wire, value, rows, covers): return Group.complete(handles[wire]!, value, rows, covers)
                case let .delta(wire, value, rows, events, covers): return Group.delta(handles[wire]!, value, rows, events, covers)
                }
            }
            translated = .batch(version, by, age, groups, self.translated(stored), local, ordered, credit, round)
        case let .reset(version, by, age, stored, local, ordered):
            translated = .reset(version, by, age, self.translated(stored), local, ordered)
        case let .ended(wire, outcome):
            translated = .ended(handles[wire]!, outcome)
        default: throw LawFailure("unexpected corpus output \(frame)")
        }
        _ = try input(.received(attempt, translated))
        let unit = try page()
        let fates: [Fate]
        switch (step.unit ?? "", unit) {
        case let ("batch", .batch(batch)):
            try require(batch.version == step.version, "wrong Batch version")
            var changed: [UInt32: Bool] = [:]
            for group in batch.groups {
                let handle: UInt32
                let rows: [Row]
                switch group {
                case let .complete(id, _, writes, _):
                    handle = id
                    rows = writes
                    changed[id] = true
                    images[id] = [:]
                case let .delta(id, _, writes, _, _):
                    handle = id
                    rows = writes
                    if changed[id] == nil { changed[id] = false }
                }
                for row in rows { images[handle]?[row.key] = row.value }
            }
            try require(changed.count == step.cuts?.count, "wrong set of changed handles")
            for cut in step.cuts ?? [] {
                let handle = subscriptions[cut.sub]!
                let image = images[handle]!
                try require(changed[handle] == cut.complete && image.count == cut.rows
                            && cutDigest(image) == cut.digest, "image differs from Store Cut")
            }
            fates = batch.fates
        case let ("gap", .gap(gap)):
            subscriptions.removeAll()
            images.removeAll()
            fates = gap.fates
        case let ("ended", .ended(end)):
            guard case let .subscription(handle, outcome) = end.reason, case let .ended(_, wireOutcome) = frame
            else { throw LawFailure("wrong terminal reason") }
            try require(handle == subscriptions[step.sub!] && outcome == wireOutcome, "wrong subscription end")
            images.removeValue(forKey: handle)
            fates = end.fates
        default: throw LawFailure("wrong unit \(unit)")
        }
        let expected = step.fates ?? []
        try require(fates.count == expected.count, "wrong Fate count")
        for (fate, expected) in zip(fates, expected) {
            let (_, id) = calls[key(expected.n, expected.p)]!
            guard case let .runner(outcome, deliveredAt) = fate.outcome else { throw LawFailure("wrong Fate kind") }
            let encoded = try OutcomeCodec.encode(outcome)
            try require(fate.intent == id && expected.outcome == encoded.hex && deliveredAt == step.version,
                        "wrong Fate, outcome or delivery version")
            try require(!state.pendingIDs.contains(id), "Fate published before pending retired")
        }
    }
}

struct RoomFullCase: Decodable {
    let live: String
    let reason: String
}

struct RoomFullCases: Decodable {
    struct Quota: Decodable { let sub: UInt32; let limit: UInt32; let ended: String }
    let quota: Quota
    let waiting: [RoomFullCase]
}

func roomFull(_ fixture: RoomFullCases) throws {
    let q = fixture.quota
    let encoded = Data(hex: q.ended)
    let expected = Frame.ended(q.sub, .refused(.roomMembershipQuota(q.limit)))
    guard try FrameCodec.decode(encoded) == expected, try FrameCodec.encode(expected) == encoded else {
        throw LawFailure("membership quota frame")
    }
    try require(subprotocolName == "hirsel.16", "Swift kernel must advertise hirsel.16")
    let cases = fixture.waiting
    let (want, place) = roomPlace()
    for test in cases {
        let vector = Data(hex: test.live)
        try require(vector.count == 20, "\(test.reason): expected 20-byte Live vector")
        let decoded = try FrameCodec.decode(vector)
        try require(try FrameCodec.encode(decoded) == vector, "\(test.reason): round-trip")
        var trailing = vector
        trailing.append(Data(repeating: 0, count: 49))
        do {
            _ = try FrameCodec.decode(trailing)
            throw LawFailure("\(test.reason): trailing roster bytes must refuse")
        } catch is HirselCodecError {}
        var peer = Peer(place: place)
        try peer.open()
        _ = try peer.input(.host(.subscribe(90, want, Data())))
        guard case let .subscribe(wire, _, _, _, _, _)? = peer.sends.last else { throw LawFailure("Subscribe missing") }
        var liveForWire = vector
        var le = wire.littleEndian
        withUnsafeBytes(of: &le) { liveForWire.replaceSubrange(12..<16, with: $0) }
        _ = try peer.input(.received(peer.attempt, try FrameCodec.decode(liveForWire)))
        guard case let .room(parts) = try peer.page(), parts.count == 1,
              case let .waiting(90, reason) = parts[0],
              String(describing: reason) == test.reason.prefix(1).lowercased() + test.reason.dropFirst()
        else { throw LawFailure(test.reason) }
    }
    var peer = Peer(place: place)
    try peer.open()
    _ = try peer.input(.host(.subscribe(90, want, Data())))
    guard case let .subscribe(wire, _, _, _, _, _)? = peer.sends.last else { throw LawFailure("Subscribe missing") }
    let caller = Caller(issuer: 2, subject: Data([1]))
    let completeUpdate = RoomUpdate(incarnation: .init(item0: 1, item1: 0), revision: 3, snapshot: true,
                                    joined: [.init(item0: 1, item1: caller), .init(item0: 2, item1: caller)],
                                    states: [.init(item0: 1, item1: Data([42]))], msgs: [], left: [], gap: 0, lost: 0)
    _ = try peer.input(.received(peer.attempt, .live([.complete(wire, 2, completeUpdate)])))
    guard case let .room(completeParts) = try peer.page(), completeParts.count == 1,
          case let .complete(90, 2, gotComplete) = completeParts[0],
          gotComplete.snapshot, gotComplete.states == [.init(item0: 1, item1: Data([42]))]
    else { throw LawFailure("Complete snapshot state") }
    let deltaUpdate = RoomUpdate(incarnation: .init(item0: 1, item1: 0), revision: 3, snapshot: true,
                                 joined: [], states: [.init(item0: 1, item1: Data([99]))],
                                 msgs: [.init(item0: 1, item1: false, item2: Data([11])),
                                        .init(item0: 1, item1: true, item2: Data([22]))],
                                 left: [], gap: 0, lost: 0)
    _ = try peer.input(.received(peer.attempt, .live([.delta(wire, deltaUpdate)])))
    guard case let .room(deltaParts) = try peer.page(), deltaParts.count == 1,
          case let .delta(90, gotDelta) = deltaParts[0],
          gotDelta.states == [.init(item0: 1, item1: Data([99]))],
          gotDelta.msgs == [.init(item0: 1, item1: false, item2: Data([11])),
                            .init(item0: 1, item1: true, item2: Data([22]))]
    else { throw LawFailure("Delta state and message order") }
}

func roomSendCredit() throws {
    let (want, place) = roomPlace()
    var peer = Peer(place: place)
    try peer.open()
    _ = try peer.input(.host(.subscribe(90, want, Data())))
    guard case let .subscribe(wire, _, _, _, _, _)? = peer.sends.last else { throw LawFailure("Subscribe missing") }
    _ = try peer.input(.received(peer.attempt, RoomGrantCase.Image(seat: 1, peers: [1], revision: 1).live(wire)))
    _ = try peer.page()
    func written() -> [Data] {
        peer.sends.compactMap { frame -> Data? in
            if case let .send(_, _, message) = frame { return message }
            return nil
        }
    }
    func send(_ byte: UInt8) -> Bool {
        do {
            _ = try peer.input(.host(.send(90, nil, Data([byte]))))
            return true
        } catch {
            return false
        }
    }
    let early = send(1)
    try require(!early && written().isEmpty, "Send before any credit was written")
    _ = try peer.input(.received(peer.attempt, .sendCredit(1)))
    let (second, third) = (send(2), send(3))
    try require(second && !third, "one credit did not carry exactly one Send")
    _ = try peer.input(.received(peer.attempt, .sendCredit(1)))
    _ = try peer.input(.received(peer.attempt, .sendCredit(0)))
    let repeated = send(4)
    try require(!repeated, "a repeated total carried a Send")
    _ = try peer.input(.received(peer.attempt, .sendCredit(2)))
    let raised = send(5)
    try require(raised, "a raised total did not carry a Send")
    try require(written() == [Data([2]), Data([5])], "Send frames written under credit")
}

func roomGrantTransitions(_ cases: [RoomGrantCase]) throws {
    let (want, place) = roomPlace()
    for test in cases {
        let name = "\(test.from.rawValue) to \(test.to.rawValue)"
        var peer = Peer(place: place)
        try peer.open()
        let handle: UInt32 = 90
        _ = try peer.input(.host(.subscribe(handle, want, Data())))
        guard case let .subscribe(wire, _, _, _, _, _)? = peer.sends.last else { throw LawFailure("Subscribe missing") }
        _ = try peer.input(.received(peer.attempt, .batch(1, .holder, 0, [.complete(wire, test.from.bytes, [], [])], [], [], [], nil, nil)))
        _ = try peer.page()
        if let initial = test.initial {
            _ = try peer.input(.received(peer.attempt, initial.live(wire)))
            guard case .room = try peer.page() else { throw LawFailure("initial roster missing") }
        }
        let initialSeat = peer.state.roomRoster(handle)?.seat
        _ = try peer.input(.received(peer.attempt, .batch(2, .holder, 0, [.delta(wire, test.to.bytes, [], [], [])], [], [], [], nil, nil)))
        guard case let .batch(batch) = try peer.page(),
              batch.groups == [.delta(handle, test.to.bytes, [], [], [])] else { throw LawFailure("grant Batch missing") }
        let atBatch = peer.state.roomRoster(handle)
        var seatChanges: [[UInt32?]] = []
        if initialSeat != atBatch?.seat { seatChanges.append([atBatch?.seat, initialSeat]) }
        try test.batchState.assertRoster(atBatch, seatChanges, "\(name) at Batch")
        if let part = test.part {
            _ = try peer.input(.received(peer.attempt, part.live(wire)))
            guard case .room = try peer.page() else { throw LawFailure("\(name) roster missing") }
        }
        let after = peer.state.roomRoster(handle)
        if atBatch?.seat != after?.seat { seatChanges.append([after?.seat, atBatch?.seat]) }
        try test.after.assertRoster(after, seatChanges, "\(name) after Live")
        try require(peer.sends == [.subscribe(wire, 0, Data(), nil, nil, nil)], "\(name) changed its room subscription")
    }
}

func key(_ nonce: UInt64, _ position: UInt64) -> String { "\(nonce):\(position)" }

private struct CallRoute: Decodable {
    let kind: String
    let recovery: String?
    let wire: String
    let position: UInt64?
    let loss: UInt32?
    let reconnect: String?
    let reply: String?
    let end: String?

    func entry(_ slot: Int) throws -> EntryValidation {
        let mode: Recovery?
        switch recovery {
        case nil: mode = nil
        case "Recovered": mode = .recovered
        case "Unrecovered": mode = .unrecovered
        case "Participating": mode = .participating
        default: throw LawFailure("unknown recovery mode")
        }
        return EntryValidation(want: Want(identity: Data([UInt8(slot)]), args_fp: 1, result_fp: 2, recovery: mode),
                               arguments: { _ in }, result: { _ in }, slots: [], kind: kind == "granted" ? .granted : .call)
    }
}

func callRoutes(_ file: URL) throws {
    let routes = try JSONDecoder().decode([CallRoute].self, from: Data(contentsOf: file))
    let entries = try routes.enumerated().map { try $0.element.entry($0.offset) }
    var peer = Peer(place: PlaceConfiguration(digest: digest, target: "corpus", allowance: 1_048_576, entries: entries))
    try peer.open()
    var streamID: StreamId?
    for (slot, route) in routes.enumerated() {
        let id = Data([UInt8(slot)])
        _ = try peer.input(.host(.call(id, entries[slot].want, id, 1000, Data())))
        guard let sent = peer.sends.popLast(), case let .call(stream, local) = sent else {
            throw LawFailure("missing call for \(route.kind)")
        }
        let outcome: Outcome = route.reply == "InDoubt" ? .inDoubt : .returned(id)
        let reply: Frame
        switch route.wire {
        case "CallItem":
            guard case let .streamStart(n, item)? = stream.first, n == item.arg.count, stream.count == 1, local.isEmpty else {
                throw LawFailure("\(route.kind) must use CallItem")
            }
            streamID = streamID ?? item.stream
            try require(item.slot == UInt32(slot) && item.stream == streamID && item.p == route.position &&
                        item.arg == id, "wrong stream, position or arguments for \(route.kind)")
            reply = .batch(1, .holder, 0, [], [Done(stream: item.stream, p: item.p, outcome: outcome)], [], [], nil, nil)
        case "LocalItem":
            guard case let .localStart(n, item)? = stream.first, n == item.arg.count, stream.count == 1, local.isEmpty else { throw LawFailure("missing LocalItem") }
            try require(item.slot == UInt32(slot) && item.arg == id, "wrong local slot or arguments")
            reply = .batch(1, .holder, 0, [], [], [LocalDone(id: item.id, outcome: outcome)], [], nil, nil)
        default: throw LawFailure("unknown wire list")
        }
        if let code = route.loss {
            _ = try peer.input(.lost(peer.attempt, code))
            guard case let .gap(gap) = try peer.page() else { throw LawFailure("missing transport gap") }
            try peer.open(reconnecting: true)
            if route.reconnect == "LocallyUnknown" {
                try require(gap.fates == [Fate(intent: id, outcome: .locallyUnknown)] && peer.sends.isEmpty,
                            "granted call could run twice")
                continue
            }
            try require(route.reconnect == "resend" && gap.fates.isEmpty && peer.sends == [sent],
                        "compute retry changed its identity, position or arguments")
            peer.sends.removeAll()
        }
        _ = try peer.input(.received(peer.attempt, reply))
        let unit = try peer.page()
        if route.end == "Incompatible" {
            let rejected = PublishedEnd(reason: .malformed, fates: [Fate(intent: id, outcome: .locallyUnknown)])
            try require(peer.state.isEnded && unit == .ended(rejected), "wire InDoubt published a granted Fate")
        } else {
            guard case let .batch(batch) = unit else { throw LawFailure("missing call publication") }
            try require(batch.fates == [Fate(intent: id, outcome: .runner(outcome, 1))], "wrong call fate")
        }
    }
}

func cutDigest(_ image: [Data: Data]) -> String {
    var hash = SHA256()
    func field(_ bytes: Data) {
        var count = UInt32(bytes.count).bigEndian
        withUnsafeBytes(of: &count) { hash.update(bufferPointer: $0) }
        hash.update(data: bytes)
    }
    for key in image.keys.sorted(by: { $0.lexicographicallyPrecedes($1) }) {
        field(key)
        field(image[key]!)
    }
    return Data(hash.finalize()).hex
}

func replay(_ test: Transcript.Case) throws {
    var peers: [String: Peer] = [:]
    for step in test.steps {
        if step.open == true {
            var peer = peers[step.peer] ?? Peer()
            try peer.open(reconnecting: peer.state.isOffline)
            peers[step.peer] = peer
        } else if let lossCode = step.lose {
            let attempt = peers[step.peer]!.attempt
            _ = try peers[step.peer]!.input(.lost(attempt, lossCode))
            _ = try peers[step.peer]!.page()
        } else if let up = step.up {
            try peers[step.peer]!.up(FrameCodec.decode(Data(hex: up)))
        } else if let down = step.down {
            try peers[step.peer]!.down(FrameCodec.decode(Data(hex: down)), step)
        }
    }
}

func malformedAndBudget() throws {
    var peer = Peer()
    try peer.open()
    let want = memoryPlace.entries[6].want
    _ = try peer.input(.host(.subscribe(101, want, Data())))
    _ = try peer.input(.host(.subscribe(102, want, Data())))
    let row = Row(slot: 0, key: Data(hex: "000000010000000000000001"), value: try u64.encode(1))
    let good = Group.complete(1, Data(), [row], [])
    let frame = Frame.batch(1, .holder, 0, [good], [], [], [], nil, nil)
    _ = try peer.input(.received(peer.attempt, frame))
    let size = Budget(bytes: UInt64(try FrameCodec.encode(frame).count), work: 2)
    let short = Budget(bytes: size.bytes, work: 1)
    try require(try peer.input(.host(.pull(short))) == .needBudget(size), "budget did not preserve the exact head")
    try require(try peer.page() == .batch(PublishedBatch(version: 1, groups: [.complete(101, Data(), [row], [])], fates: [])),
                "sufficient budget changed the held unit or exposed a wire ID")
    let invalid = Group.delta(2, nil, [], [], [])
    let original = CallItem(stream: StreamId(t: 0, n: 0), p: 0, slot: 0, deadline_ms: 1000, arg: Data(), trace: nil)
    let (sent, id) = try peer.call(original)
    let owed = [Fate(intent: id, outcome: .locallyUnknown)]
    let done = Done(stream: sent.stream, p: sent.p, outcome: .returned(Data()))
    _ = try peer.input(.received(peer.attempt, .batch(2, .holder, 0, [good, invalid], [done], [], [], nil, nil)))
    try require(try peer.page() == .ended(PublishedEnd(reason: .malformed, fates: owed)),
                "late malformed group exposed a partial unit or its staged reply")

    var limited = Peer()
    let hard = Budget(bytes: 1_000_000, work: 2)
    try limited.open(configuration: Open(required: [.sessionMemory], hard: hard,
                                         reserve: Budget(bytes: 1024, work: 1)))
    _ = try limited.input(.host(.subscribe(101, want, Data())))
    let big = Frame.batch(1, .holder, 0, [.complete(1, Data(), [row, row], [])], [], [], [], nil, nil)
    _ = try limited.input(.received(limited.attempt, big))
    let required = Budget(bytes: UInt64(try FrameCodec.encode(big).count), work: 3)
    let capacity = CapacityEnd(required: required, hard: hard, owed: [])
    try require(try limited.page() == .ended(PublishedEnd(reason: .capacity(capacity), fates: [])),
                "oversize head failed to publish a capacity end")
}

func crashAtSend() throws {
    var peer = Peer()
    try peer.open()
    let item = CallItem(stream: StreamId(t: 0, n: 0), p: 0, slot: 0, deadline_ms: 1000, arg: try u64.encode(5), trace: nil)
    let (original, id) = try peer.call(item)
    _ = try peer.input(.lost(peer.attempt, 1006))
    _ = try peer.page()
    _ = try peer.input(.host(.detach(id)))
    try require(peer.state.pendingIDs == [id], "detach forgot a potentially executed request")
    try peer.open(reconnecting: true)
    try require(peer.sends == [.call([.streamStart(UInt32(original.arg.count), original)], [])], "same-process retry changed the send identity")
    let returned = Outcome.returned(try u64.encode(5))
    _ = try peer.input(.received(peer.attempt, .batch(8, .holder, 0, [], [Done(stream: original.stream, p: original.p, outcome: returned)], [], [], nil, nil)))
    try require(try peer.page() == .batch(PublishedBatch(version: 8, groups: [],
        fates: [Fate(intent: id, outcome: .runner(returned, 8))])), "stored reply did not settle the original intent")
    let fresh = ClientState(place: memoryPlace, nonce: 3800)
    let required = Open(required: [.crashDurable], hard: config.hard, reserve: config.reserve)
    let (_, output) = ClientState.step(fresh, .host(.open(required)))
    try require(output.refusal == .capabilityUnavailable(.crashDurable) && output.effects.isEmpty,
                "process restart offered recovery the Swift profile cannot supply")

    peer.now += 100_001
    let (renewed, _) = try peer.call(item)
    try require(renewed.stream.t == peer.now && renewed.p == 0,
                "new work reused a stream past the retention window")

    var expired = Peer()
    try expired.open()
    let (old, lostID) = try expired.call(item)
    _ = try expired.input(.lost(expired.attempt, 1006))
    _ = try expired.page()
    try expired.open(reconnecting: true)
    _ = try expired.input(.received(expired.attempt, .batch(8, .holder, 0, [],
        [Done(stream: old.stream, p: old.p, outcome: .refused(.historyUnavailable))], [], [], nil, nil)))
    try require(try expired.page() == .batch(PublishedBatch(version: 8, groups: [],
        fates: [Fate(intent: lostID, outcome: .locallyUnknown)])),
        "expired retry reported a refusal as the original call's outcome")
}

func crashedProcess() throws {
    let preflight = Process()
    preflight.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
    preflight.arguments = ["--crash-at-send"]
    let pipe = Pipe()
    preflight.standardOutput = pipe
    try preflight.run()
    let sent = try pipe.fileHandleForReading.readToEnd()
    preflight.waitUntilExit()
    try require(preflight.terminationStatus == 86 && sent == Data("sent".utf8),
                "process did not exit with an unsettled Send")
    let restarted = ClientState(place: memoryPlace, nonce: 3801)
    try require(restarted.pendingIDs.isEmpty, "process restart exposed volatile intent")
}

func exitAtSend() throws -> Never {
    var peer = Peer()
    try peer.open()
    _ = try peer.call(CallItem(stream: StreamId(t: 0, n: 0), p: 0, slot: 0,
                               deadline_ms: 1000, arg: try u64.encode(5), trace: nil))
    try require(peer.state.pendingIDs.count == 1, "the child retired the unsatisfied intent")
    try FileHandle.standardOutput.write(contentsOf: Data("sent".utf8))
    _exit(86)
}

@main
struct ClientCorpus {
    static func main() async throws {
        let args = CommandLine.arguments
        if args == [args[0], "--crash-at-send"] { try exitAtSend() }
        let corpus = try JSONDecoder().decode(Transcript.self, from: Data(contentsOf: URL(fileURLWithPath: args[1])))
        try require(clientContractDigest == args[2], "Swift contract digest did not match the independent corpus")
        let other: HirselCore.PlaceConfiguration = SecondPlace.placeConfiguration
        try require(other.digest == RemotePlace.placeConfiguration.digest, "Place bindings did not share one Core")
        for test in corpus.cases {
            do {
                try replay(test)
                print("PASS \(test.name)")
            } catch {
                throw LawFailure("\(test.name): \(error)")
            }
        }
        let losses = URL(fileURLWithPath: args[1]).deletingLastPathComponent().appendingPathComponent("client-close-loss.json")
        for test in try JSONDecoder().decode([CloseLossCase].self, from: Data(contentsOf: losses)) {
            var peer = Peer()
            peer.credential = Data([17, 21])
            try peer.hello()
            try require(peer.asked == 1, "\(test.name): the open did not ask for one credential")
            _ = try peer.input(.lost(peer.attempt, test.transportCode))
            try require(peer.state.isOffline && peer.state.lastCloseCode == test.peerCode,
                        "\(test.name): wrong offline state or peer close code")
            _ = try peer.page()
            try peer.hello(reconnecting: true)
            try require(peer.asked == 2, "\(test.name): the retry did not ask for a fresh credential")
            print("PASS \(test.name)")
        }
        try malformedAndBudget()
        print("PASS malformed_peers and budgeted_pull")
        try callRoutes(URL(fileURLWithPath: args[1]).deletingLastPathComponent().appendingPathComponent("client-call-routes.json"))
        print("PASS compute, granted, recovered, unrecovered and participating call routes")
        try crashAtSend()
        try crashedProcess()
        print("PASS crash_at_send memory profile")
        let grantPath = URL(fileURLWithPath: args[1]).deletingLastPathComponent().appendingPathComponent("client-room-grants.json")
        try roomGrantTransitions(JSONDecoder().decode([RoomGrantCase].self, from: Data(contentsOf: grantPath)))
        print("PASS room_grant_transitions")
        let full = grantPath.deletingLastPathComponent().appendingPathComponent("client-room-full.json")
        try roomFull(JSONDecoder().decode(RoomFullCases.self, from: Data(contentsOf: full)))
        print("PASS room_full")
        try roomSendCredit()
        print("PASS room_send_credit")
        let playout = grantPath.deletingLastPathComponent().appendingPathComponent("client-room-playout.json")
        try roomPlayout(JSONDecoder().decode([PlayoutCase].self, from: Data(contentsOf: playout)))
        print("PASS room_playout")
        if args.count > 3 { try await live(URL(string: args[3])!) }
    }
}

@MainActor
func live(_ url: URL) async throws {
    try await liveFeature(event: RemotePlace.Place.Modules.runner.Entries.swift_events, write: RemotePlace.Place.Modules.runner.Entries.swift_emit) { credential in
        try RemoteSession(url: url, place: RemotePlace.placeConfiguration, credential: { credential })
    }
#if HIRSEL_TAP
    try await tapLaws(event: RemotePlace.Place.Modules.runner.Entries.swift_events, write: RemotePlace.Place.Modules.runner.Entries.swift_emit) { credential in
        try RemoteSession(url: url, place: RemotePlace.placeConfiguration, credential: { credential })
    }
#endif
    try await roomFeature(RemotePlace.Place.Modules.runner.Entries.swift_room) {
        let session = try RemoteSession(url: url, place: RemotePlace.placeConfiguration, credential: { Data("allow".utf8) })
        try await session.submit(.open(Open(required: [.sessionMemory, .live], hard: Budget(bytes: 1_000_000, work: 10_000),
                                            reserve: Budget(bytes: 1024, work: 32))))
        return session
    }
}
