import Foundation
@testable import HirselCore

struct RoomGrantCase: Decodable {
    enum Grant: String, Decodable {
        case denied = "Denied", watch = "Watch", spoke = "Spoke", join = "Join"

        var bytes: Data {
            switch self {
            case .denied: return Data([0, 0, 0, 0])
            case .watch: return Data([1, 0, 0, 0])
            case .spoke: return Data([2, 0, 0, 0])
            case .join: return Data([3, 0, 0, 0])
            }
        }
    }

    struct Image: Decodable {
        let seat: UInt32?
        let peers: [UInt32]
        let revision: UInt64

        func live(_ sub: UInt32) -> Frame {
            let caller = Caller(issuer: 2, subject: Data([1]))
            return .live([.complete(sub, seat, RoomUpdate(incarnation: .init(item0: 1, item1: 0),
                                    revision: revision, snapshot: true,
                                    joined: peers.map { .init(item0: $0, item1: caller) },
                                    states: [], msgs: [], left: [], gap: 0, lost: 0))])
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
    var asked = 0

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
                asked += 1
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

    mutating func hello(reconnecting: Bool = false, configuration: Open = config) throws {
        _ = try input(.host(reconnecting ? .reconnect : .open(configuration)))
        guard case let .hello(wants, _, _)? = sends.first else { throw LawFailure("Hello missing") }
        try require(wants == place.entries.map(\.want), "Hello changed Want.recovery")
        sends.removeAll()
    }

    mutating func open(reconnecting: Bool = false, configuration: Open = config) throws {
        try hello(reconnecting: reconnecting, configuration: configuration)
        let grant = CallCredit(calls: 100_000, byte_count: 10_000_000, share_calls: 256, share_bytes: 1_000_000)
        _ = try input(.received(attempt, .welcome(Caller(issuer: 2, subject: Data([1])), attempt,
            grant, 262_144, 4_194_304, digest, "corpus", 1_048_576, 1_369_353_600_000, 100_000, StoreId(hi: 0, lo: 0), 0,
            QueueLimits(item_bytes: 8_388_608, positions: 64, retained_bytes: 262_144))))
        for i in place.entries.indices {
            _ = try input(.received(attempt, .placed(.ready(i == 11 ? 0 : UInt32(i)))))
        }
    }

    mutating func page() throws -> Publication {
        guard case let .page(page)? = try input(.host(.pull(budget))) else { throw LawFailure("missing page") }
        _ = try input(.host(.release(page.id)))
        return page.unit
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
        guard case let .subscribe(wire, _, _, _, _, _)? = peer.sends.last else { throw LawFailure("Subscribe missing") }
        try peer.state.playout(handle, want: want, rate: test.rate, minDelayUs: test.minDelayUs, id: id) { UInt32($0[0]) }
        let initial = RoomGrantCase.Image(seat: 1, peers: [1], revision: 1)
        _ = try peer.input(.received(peer.attempt, initial.live(wire)))
        _ = try peer.page()
        func delta(_ tick: UInt8?, left: [UInt32]) -> Frame {
            .live([.delta(wire, RoomUpdate(incarnation: .init(item0: 1, item1: 0),
                          revision: 1, snapshot: true, joined: [],
                          states: tick.map { [.init(item0: 1, item1: Data([$0, 255 - $0]))] } ?? [],
                          msgs: [], left: left, gap: 0, lost: 0))])
        }
        try test.replay(arrive: { tick, us in
            _ = try peer.input(.received(peer.attempt, delta(tick, left: [])), arrivalUs: us)
            _ = try peer.page()
        }, sample: { now in
            peer.state.roomSample(handle, id: id, peer: 1, nowUs: now).map { ($0.before, $0.after, $0.fraction, $0.pastUs, $0.stale) }
        }, depart: {
            _ = try peer.input(.received(peer.attempt, delta(nil, left: [1])))
            _ = try peer.page()
        })
    }
}
