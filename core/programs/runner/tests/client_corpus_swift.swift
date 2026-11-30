import CryptoKit
import Darwin
import Foundation
@testable import HirselCore
import HirselLive
import HirselObservable
import RemotePlace
import SecondPlace

struct LawFailure: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}

func require(_ condition: Bool, _ assertion: String) throws {
    if !condition { throw LawFailure(assertion) }
}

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

struct RoomGrantCase: Decodable {
    enum Grant: String, Decodable {
        case denied = "Denied", watch = "Watch", join = "Join"

        var bytes: Data {
            switch self {
            case .denied: return Data([0, 0, 0, 0])
            case .watch: return Data([1, 0, 0, 0])
            case .join: return Data([2, 0, 0, 0])
            }
        }
    }

    struct Image: Decodable {
        let seat: UInt32?
        let peers: [UInt32]
        let revision: UInt64

        func live(_ sub: UInt32) -> Frame {
            let caller = Caller(issuer: 2, subject: Data([1]))
            return .live([Part(sub: sub, kind: .complete(seat), incarnation: .init(item0: 1, item1: 0),
                               revision: revision, snapshot: true,
                               joined: peers.map { .init(item0: $0, item1: caller) },
                               states: [], msgs: [], left: [], gap: 0, lost: 0)])
        }
    }

    struct Expected: Decodable {
        let seat: UInt32?
        let peers: Int
        let revision: UInt64?
        let onSeat: [[UInt32?]]

        enum CodingKeys: String, CodingKey { case seat = "self", peers, revision, onSeat }

        func assertRoster(_ roster: Roster?, _ seatChanges: [[UInt32?]], _ context: String) throws {
            try require(roster?.seat == seat && (roster?.members.count ?? 0) == peers
                        && roster?.snapshotRevision == revision && seatChanges == onSeat,
                        "\(context): wrong seat, roster, revision or seat transition")
            if revision == nil { try require(roster == nil, "\(context): stale incarnation") }
            else { try require(roster?.hi == 1 && roster?.lo == 0, "\(context): wrong incarnation") }
        }
    }

    let from: Grant
    let to: Grant
    let initial: Image?
    let part: Image?
    let batchState: Expected
    let after: Expected
}

let budget = Budget(bytes: 1_000_000, work: 10_000)
let config = Open(required: [.sessionMemory, .live], hard: budget, reserve: Budget(bytes: 1024, work: 32))
let digest = Data([37, 99])
let u64 = HirselCodec(UInt64.self)
let memoryPlace = PlaceConfiguration(digest: digest, target: "corpus", allowance: 1_048_576, entries:
    (0..<12).map { index in
        let kind: EntryValidation.Kind = index == 6 || index == 11 ? .query : .call
        let want = Want(identity: Data([UInt8(index)]), args_fp: UInt64(index * 2 + 1),
                        result_fp: UInt64(index * 2 + 2), recovery: kind == .query ? nil : .recovered)
        // Equal versions records malformed arguments Runner is expected to refuse.
        return EntryValidation(want: want, arguments: { _ in }, result: { _ in },
            slots: [SlotValidation(key: { _ = try HirselCodec(UInt64.self, key: true).decode($0) },
                                   value: { _ = try u64.decode($0) })], kind: kind)
    }
)

struct Peer {
    let place: PlaceConfiguration
    var state: ClientState
    var attempt: UInt64 = 0
    var sends: [Frame] = []
    var subscriptions: [UInt32: UInt32] = [:]
    var handles: [UInt32: UInt32] = [:]
    var arguments: [UInt32: Data] = [:]
    var images: [UInt32: [Data: Data]] = [:]
    var calls: [String: (CallItem, Data)] = [:]
    var nextCall: UInt64 = 1
    var now: UInt64 = 1_369_353_600_000
    var credential: Data?

    init(place: PlaceConfiguration = memoryPlace) {
        self.place = place
        state = ClientState(place: place, nonce: 3799)
    }

    mutating func input(_ value: StepInput, arrivalUs: UInt64 = 0) throws -> PullResult? {
        let (next, output) = ClientState.step(state, value, arrivalUs: arrivalUs)
        state = next
        if let refusal = output.refusal { throw LawFailure("command refused \(refusal)") }
        for effect in output.effects {
            switch effect.request {
            case .credential:
                _ = try input(.completed(effect.operation, .credential(credential)))
            case .connect:
                attempt = effect.operation
                _ = try input(.completed(effect.operation, .done))
            case let .send(frame):
                sends.append(frame)
                _ = try input(.completed(effect.operation, .done))
            case .hangup:
                _ = try input(.completed(effect.operation, .done))
            case .clock:
                _ = try input(.completed(effect.operation, .time(now)))
            default: throw LawFailure("unexpected memory effect \(effect.request)")
            }
        }
        return output.pull
    }

    mutating func hello(reconnecting: Bool = false, configuration: Open = config) throws -> Data? {
        _ = try input(.host(reconnecting ? .reconnect : .open(configuration)))
        guard case let .hello(bytes, wants, _)? = sends.first else { throw LawFailure("Hello missing") }
        try require(wants == place.entries.map(\.want), "Hello changed Want.recovery")
        sends.removeAll()
        return bytes
    }

    mutating func open(reconnecting: Bool = false, configuration: Open = config) throws {
        _ = try hello(reconnecting: reconnecting, configuration: configuration)
        let grant = CallCredit(calls: 100_000, byte_count: 10_000_000, share_calls: 256, share_bytes: 1_000_000)
        _ = try input(.received(attempt, .welcome(Caller(issuer: 2, subject: Data([1])), attempt,
            grant, 262_144, 0, digest, "corpus", 1_048_576, 1_369_353_600_000, 100_000)))
        for i in place.entries.indices {
            _ = try input(.received(attempt, .placed(.ready(i == 11 ? 0 : UInt32(i)))))
        }
    }

    mutating func page() throws -> Publication {
        guard case let .page(page)? = try input(.host(.pull(budget))) else { throw LawFailure("missing page") }
        _ = try input(.host(.release(page.id)))
        return page.unit
    }

    mutating func call(_ item: CallItem) throws -> (CallItem, Data) {
        let id = try u64.encode(nextCall)
        nextCall += 1
        _ = try input(.host(.call(id, memoryPlace.entries[Int(item.slot)].want, item.arg, item.deadline_ms)))
        guard case let .call(items, local)? = sends.last, local.isEmpty, let sent = items.last else {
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
            for item in items { _ = try call(item) }
        case let .subscribe(wire, slot, arg, cursor):
            let known = handles.keys.sorted().first { subscriptions[$0] == nil && arguments[$0] == arg }
            let handle = known ?? wire
            if known == nil {
                let entry = memoryPlace.entries[slot == 0 ? 11 : Int(slot)]
                _ = try input(.host(.subscribe(handle, entry.want, arg)))
            }
            guard case let .subscribe(actual, placed, bytes, sentCursor)? = sends.last else {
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
        case let .batch(version, groups, stored, local):
            let groups = groups.map {
                switch $0 {
                case let .complete(wire, value, rows): return Group.complete(handles[wire]!, value, rows)
                case let .delta(wire, value, rows, events): return Group.delta(handles[wire]!, value, rows, events)
                }
            }
            translated = .batch(version, groups, self.translated(stored), local)
        case let .reset(version, stored, local):
            translated = .reset(version, self.translated(stored), local)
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
                case let .complete(id, _, writes):
                    handle = id
                    rows = writes
                    changed[id] = true
                    images[id] = [:]
                case let .delta(id, _, writes, _):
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

func roomPlace() -> (Want, PlaceConfiguration) {
    let want = Want(identity: Data([1]), args_fp: 1, result_fp: 2, recovery: nil)
    let entry = EntryValidation(want: want, arguments: { _ in }, result: { _ in }, slots: [], kind: .room,
                                state: { _ in }, message: { _ in })
    return (want, PlaceConfiguration(digest: digest, target: "corpus", allowance: 1_048_576, entries: [entry]))
}

func roomPlayout(_ cases: [PlayoutCase]) throws {
    let (want, place) = roomPlace()
    for test in cases {
        var peer = Peer(place: place)
        try peer.open()
        let handle: UInt32 = 90
        let id = UUID()
        _ = try peer.input(.host(.subscribe(handle, want, Data())))
        guard case let .subscribe(wire, _, _, _)? = peer.sends.last else { throw LawFailure("Subscribe missing") }
        try peer.state.playout(handle, want: want, rate: test.rate, minDelayUs: test.minDelayUs, id: id) { UInt32($0[0]) }
        let initial = RoomGrantCase.Image(seat: 1, peers: [1], revision: 1)
        _ = try peer.input(.received(peer.attempt, initial.live(wire)))
        _ = try peer.page()
        func delta(_ tick: UInt8?, left: [UInt32]) -> Frame {
            .live([Part(sub: wire, kind: .delta, incarnation: .init(item0: 1, item1: 0),
                        revision: 1, snapshot: true, joined: [], states: tick.map { [.init(item0: 1, item1: Data([$0, 255 - $0]))] } ?? [], msgs: [], left: left, gap: 0, lost: 0)])
        }
        try test.replay(arrive: { tick, us in
            _ = try peer.input(.received(peer.attempt, delta(tick, left: [])), arrivalUs: us)
            _ = try peer.page()
        }, sample: { now in
            peer.state.roomSample(handle, id: id, peer: 1, nowUs: now).map { ($0.before, $0.after, $0.fraction) }
        }, depart: {
            _ = try peer.input(.received(peer.attempt, delta(nil, left: [1])))
            _ = try peer.page()
        })
    }
}

struct RoomFullCase: Decodable {
    let kind: String
    let reason: String
}

func roomFull(_ cases: [RoomFullCase]) throws {
    let (want, place) = roomPlace()
    for test in cases {
        var peer = Peer(place: place)
        try peer.open()
        _ = try peer.input(.host(.subscribe(90, want, Data())))
        guard case let .subscribe(wire, _, _, _)? = peer.sends.last else { throw LawFailure("Subscribe missing") }
        let part = Part(sub: wire, kind: try PartKindCodec.decode(Data(hex: test.kind)), incarnation: .init(item0: 0, item1: 0),
                        revision: 0, snapshot: false, joined: [], states: [], msgs: [], left: [], gap: 0, lost: 0)
        _ = try peer.input(.received(peer.attempt, .live([part])))
        guard case let .room(parts) = try peer.page(), parts.count == 1,
              case let .waiting(reason) = parts[0].kind,
              String(describing: reason) == test.reason.prefix(1).lowercased() + test.reason.dropFirst()
        else { throw LawFailure(test.reason) }
    }
}

func roomGrantTransitions(_ cases: [RoomGrantCase]) throws {
    let (want, place) = roomPlace()
    for test in cases {
        let name = "\(test.from.rawValue) to \(test.to.rawValue)"
        var peer = Peer(place: place)
        try peer.open()
        let handle: UInt32 = 90
        _ = try peer.input(.host(.subscribe(handle, want, Data())))
        guard case let .subscribe(wire, _, _, _)? = peer.sends.last else { throw LawFailure("Subscribe missing") }
        _ = try peer.input(.received(peer.attempt, .batch(1, [.complete(wire, test.from.bytes, [])], [], [])))
        _ = try peer.page()
        if let initial = test.initial {
            _ = try peer.input(.received(peer.attempt, initial.live(wire)))
            guard case .room = try peer.page() else { throw LawFailure("initial roster missing") }
        }
        let initialSeat = peer.state.roomRoster(handle)?.seat
        _ = try peer.input(.received(peer.attempt, .batch(2, [.delta(wire, test.to.bytes, [], [])], [], [])))
        guard case let .batch(batch) = try peer.page(),
              batch.groups == [.delta(handle, test.to.bytes, [], [])] else { throw LawFailure("grant Batch missing") }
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
        try require(peer.sends == [.subscribe(wire, 0, Data(), nil)], "\(name) changed its room subscription")
    }
}

func key(_ nonce: UInt64, _ position: UInt64) -> String { "\(nonce):\(position)" }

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
    let good = Group.complete(1, Data(), [row])
    let frame = Frame.batch(1, [good], [], [])
    _ = try peer.input(.received(peer.attempt, frame))
    let size = Budget(bytes: UInt64(try FrameCodec.encode(frame).count), work: 2)
    let short = Budget(bytes: size.bytes, work: 1)
    try require(try peer.input(.host(.pull(short))) == .needBudget(size), "budget did not preserve the exact head")
    try require(try peer.page() == .batch(PublishedBatch(version: 1, groups: [.complete(101, Data(), [row])], fates: [])),
                "sufficient budget changed the held unit or exposed a wire ID")
    let invalid = Group.delta(2, nil, [], [])
    let original = CallItem(stream: StreamId(t: 0, n: 0), p: 0, slot: 0, deadline_ms: 1000, arg: Data())
    let (sent, id) = try peer.call(original)
    let owed = [Fate(intent: id, outcome: .locallyUnknown)]
    let done = Done(stream: sent.stream, p: sent.p, outcome: .returned(Data()))
    _ = try peer.input(.received(peer.attempt, .batch(2, [good, invalid], [done], [])))
    try require(try peer.page() == .ended(PublishedEnd(reason: .malformed, fates: owed)),
                "late malformed group exposed a partial unit or its staged reply")

    var limited = Peer()
    let hard = Budget(bytes: 1_000_000, work: 2)
    try limited.open(configuration: Open(required: [.sessionMemory], hard: hard,
                                         reserve: Budget(bytes: 1024, work: 1)))
    _ = try limited.input(.host(.subscribe(101, want, Data())))
    let big = Frame.batch(1, [.complete(1, Data(), [row, row])], [], [])
    _ = try limited.input(.received(limited.attempt, big))
    let required = Budget(bytes: UInt64(try FrameCodec.encode(big).count), work: 3)
    let capacity = CapacityEnd(required: required, hard: hard, owed: [])
    try require(try limited.page() == .ended(PublishedEnd(reason: .capacity(capacity), fates: [])),
                "oversize head failed to publish a capacity end")
}

func crashAtSend() throws {
    var peer = Peer()
    try peer.open()
    let item = CallItem(stream: StreamId(t: 0, n: 0), p: 0, slot: 0, deadline_ms: 1000, arg: try u64.encode(5))
    let (original, id) = try peer.call(item)
    _ = try peer.input(.lost(peer.attempt, 1006))
    _ = try peer.page()
    _ = try peer.input(.host(.detach(id)))
    try require(peer.state.pendingIDs == [id], "detach forgot a potentially executed request")
    try peer.open(reconnecting: true)
    try require(peer.sends == [.call([original], [])], "same-process retry changed the send identity")
    let returned = Outcome.returned(try u64.encode(5))
    _ = try peer.input(.received(peer.attempt, .batch(8, [], [Done(stream: original.stream, p: original.p, outcome: returned)], [])))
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
    _ = try expired.input(.received(expired.attempt, .batch(8, [],
        [Done(stream: old.stream, p: old.p, outcome: .refused(.historyUnavailable))], [])))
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
    // The supervising host knows the child accepted a Send, but has no recorded reply
    // or recoverable identity, so the interrupted submission has an unknown outcome.
    let restarted = ClientState(place: memoryPlace, nonce: 3801)
    try require(restarted.pendingIDs.isEmpty, "process restart exposed volatile intent")
}

func exitAtSend() throws -> Never {
    var peer = Peer()
    try peer.open()
    _ = try peer.call(CallItem(stream: StreamId(t: 0, n: 0), p: 0, slot: 0,
                               deadline_ms: 1000, arg: try u64.encode(5)))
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
            let credential = Data([17, 21])
            peer.credential = credential
            try require(try peer.hello() == credential, "\(test.name): wrong initial credential")
            _ = try peer.input(.lost(peer.attempt, test.transportCode))
            try require(peer.state.isOffline && peer.state.lastCloseCode == test.peerCode,
                        "\(test.name): wrong offline state or peer close code")
            _ = try peer.page()
            try require(try peer.hello(reconnecting: true) == credential, "\(test.name): wrong retry credential")
            print("PASS \(test.name)")
        }
        try malformedAndBudget()
        print("PASS malformed_peers and budgeted_pull")
        try crashAtSend()
        try crashedProcess()
        print("PASS crash_at_send memory profile")
        let grantPath = URL(fileURLWithPath: args[1]).deletingLastPathComponent().appendingPathComponent("client-room-grants.json")
        try roomGrantTransitions(JSONDecoder().decode([RoomGrantCase].self, from: Data(contentsOf: grantPath)))
        print("PASS room_grant_transitions")
        let full = grantPath.deletingLastPathComponent().appendingPathComponent("client-room-full.json")
        try roomFull(JSONDecoder().decode([RoomFullCase].self, from: Data(contentsOf: full)))
        print("PASS room_full")
        let playout = grantPath.deletingLastPathComponent().appendingPathComponent("client-room-playout.json")
        try roomPlayout(JSONDecoder().decode([PlayoutCase].self, from: Data(contentsOf: playout)))
        print("PASS room_playout")
        if args.count > 3 { try await live(URL(string: args[3])!) }
    }
}

@MainActor
func live(_ url: URL) async throws {
    let place = RemotePlace.placeConfiguration
    let denied = try RemoteSession(url: url, place: place, credential: { Data("deny".utf8) })
    try await denied.submit(.open(config))
    guard case let .page(denial) = try await denied.next(budget),
          case let .ended(end) = denial.unit, end.reason == .fenced else {
        throw LawFailure("Runner connect hook did not deny")
    }
    await denied.release(denial.id)
    print("PASS Runner connect hook denial")

    let remote = try RemoteSession(url: url, place: place, credential: { Data("allow".utf8) })
    let adapter = ObservableSession(remote)
    let event = RemotePlace.Place.runner.swift_events
    let write = RemotePlace.Place.runner.swift_emit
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
    // The gap is still queued, so the first driver's new attempt has not read Welcome
    // or subscribed. A different session commits two exact events during that gap.
    let writer = try RemoteSession(url: url, place: place, credential: { Data("allow".utf8) })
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
