import Foundation

private let frameHeader = 12

private extension Budget {
    static var zero: Self { Self(bytes: 0, work: 0) }

    func fits(_ limit: Self) -> Bool { bytes <= limit.bytes && work <= limit.work }

    static func + (a: Self, b: Self) -> Self {
        let (bytes, byteOverflow) = a.bytes.addingReportingOverflow(b.bytes)
        let (work, workOverflow) = a.work.addingReportingOverflow(b.work)
        return Self(bytes: byteOverflow ? .max : bytes, work: workOverflow ? .max : work)
    }

    static func - (a: Self, b: Self) -> Self {
        Self(bytes: a.bytes - b.bytes, work: a.work - b.work)
    }
}

private struct Subscription: Sendable {
    let handle: UInt32
    let entry: Int
    let arguments: Data
    var wire: UInt32?
    var established = false
    var denied = false
    var roster: Roster?
    var playback: RoomPlayback?
}

struct Roster: Sendable {
    let hi: UInt64
    let lo: UInt64
    var revision: UInt64
    var snapshotRevision: UInt64?
    var seat: UInt32?
    var members: Set<UInt32>
}

private struct Lane: Sendable {
    let stream: StreamId
    var position: UInt64 = 0
    var occupied = false
}

private struct Intent: Sendable {
    let id: Data
    let order: UInt64
    let entry: Int
    let argument: Data
    let deadline: UInt32
    var lane: UInt64?
    var position: UInt64?
    var sent = false
    var retrying = false
    var settling = false
}

private struct Unit: Sendable {
    let publication: Publication
    let budget: Budget
    let fates: [Fate]
}

private enum Phase: Sendable, Equatable {
    case idle, dialing, welcome, placing, ready, offline, ended
}

public enum HandshakeRefusal: Error, Equatable, Sendable {
    case subjectTooLong(limit: UInt64, actual: UInt64)
    case behind(StorePosition)
    case bookmarkReset
}

public struct ClientState: Sendable {
    public private(set) var handshakeRefusal: HandshakeRefusal?
    public private(set) var bookmark: StorePosition?
    package var awaitingWelcome: Bool { phase == .dialing || phase == .welcome }

    private let place: PlaceConfiguration
    private let nonce: UInt64
    private var phase: Phase = .idle
    private var attempt: UInt64?
    private var nextOperation: UInt64 = 1
    private var inFlight: [UInt64: DriverRequest] = [:]
    private var caller: Caller?
    private var sample: UInt64 = 0
    private var clockSample: UInt64?
    private var retention: UInt64 = 0
    private var entries: [Entry] = []
    private var subscriptions: [Subscription] = []
    private var nextWire: UInt64 = 1
    private var version: UInt64?
    private var positionDomain: (StoreId, UInt32)?
    private var credit: CallCredit?
    private var creditEpoch: UInt64 = 0
    private var spentCalls: UInt64 = 0
    private var spentBytes: UInt64 = 0
    private var window: WindowWant?
    /// The room `Send` frames this connection may have written, and those it has.
    private var sendCredit: UInt64 = 0
    private var sends: UInt64 = 0
    private var intents: [Intent] = []
    private var lanes: [UInt64: Lane] = [:]
    private var nextLane: UInt64 = 0
    private var nextIntent: UInt64 = 1
    private var open: Open?
    /// The stream whose latest position the host asked for, and whether this connection carries
    /// the ask. One is outstanding at a time.
    private var latest: (stream: StreamId, sent: Bool)?
    private var queued: [Unit] = []
    private var used: Budget = .zero
    private var held: [UInt64: Budget] = [:]
    private var nextPage: UInt64 = 1

    private var frameLimit = 262_144
    private var itemLimit: UInt32 = 0
    private var argumentLimit: UInt64 = 0

    public init(place: PlaceConfiguration, nonce: UInt64) {
        self.place = place
        self.nonce = nonce
    }

    public var canReceive: Bool {
        attempt != nil && queued.isEmpty && held.isEmpty
    }

    public var receiveLimit: Int {
        guard let open else { return frameLimit }
        return min(frameLimit, Int(open.hard.bytes - open.reserve.bytes))
    }

    public var isEnded: Bool { phase == .ended }
    public var isOffline: Bool { phase == .offline }
    public private(set) var lastCloseCode: UInt32?

    public var pendingIDs: [Data] { intents.map(\.id) }

    func roomRoster(_ handle: UInt32) -> Roster? {
        subscriptions.first { $0.handle == handle }?.roster
    }

    package mutating func playout(_ handle: UInt32, want: Want, rate: UInt32, minDelayUs: UInt32,
                                  id: UUID, tick: @escaping @Sendable (Data) throws -> UInt32) throws {
        guard let index = subscriptions.firstIndex(where: { $0.handle == handle }),
              place.entries[subscriptions[index].entry].want == want,
              place.entries[subscriptions[index].entry].kind == .room else { throw HirselCodecError.invalidTag }
        subscriptions[index].playback = try RoomPlayback(rate: rate, minDelayUs: minDelayUs, id: id, tick: tick)
    }

    package mutating func roomSample(_ handle: UInt32, id: UUID, peer: UInt32, nowUs: UInt64) -> RoomSample<Data>? {
        guard let index = subscriptions.firstIndex(where: { $0.handle == handle }),
              subscriptions[index].playback?.id == id else { return nil }
        return subscriptions[index].playback?.sample(peer, at: nowUs)
    }

    public var pending: [PendingIntent] {
        intents.map { intent in
            let phase: IntentPhase
            if let position = intent.position {
                phase = intent.sent ? .sent(position) : .persisted(position)
            } else {
                phase = .queued
            }
            return PendingIntent(
                intent: intent.id, queue: Data(), order: intent.order, entry: place.entries[intent.entry].want,
                arguments: intent.argument, phase: phase
            )
        }
    }

    public static func step(_ prior: Self, _ input: StepInput) -> (Self, StepOutput) {
        step(prior, input, arrivalUs: 0)
    }

    package static func step(_ prior: Self, _ input: StepInput, arrivalUs: UInt64,
                             fromPeer: Bool = true) -> (Self, StepOutput) {
        var state = prior
        var effects: [StepEffect] = []
        var pull: PullResult?
        var refusal: EndReason?
        do {
            switch input {
            case let .host(command):
                (pull, refusal) = try state.command(command, &effects)
            case let .completed(operation, completion):
                try state.complete(operation, completion, &effects)
            case let .received(attempt, frame):
                if attempt == state.attempt { try state.receive(frame, arrivalUs, &effects) }
            case let .lost(attempt, code):
                if attempt == state.attempt { try state.lost(code, &effects, fromPeer: fromPeer) }
            case .leaseLost:
                break
            }
        } catch {
            state = prior
            effects.removeAll()
            state.end(.malformed, &effects)
        }
        return (state, StepOutput(effects: effects, pull: pull, refusal: refusal))
    }

    private mutating func effect(_ request: DriverRequest, _ effects: inout [StepEffect]) -> UInt64 {
        let id = nextOperation
        nextOperation += 1
        inFlight[id] = request
        effects.append(StepEffect(operation: id, request: request))
        return id
    }

    private mutating func send(_ frame: Frame, _ effects: inout [StepEffect]) {
        _ = effect(.send(frame), &effects)
    }

    private mutating func command(_ command: HostCommand, _ effects: inout [StepEffect]) throws -> (PullResult?, EndReason?) {
        switch command {
        case let .open(config):
            guard phase == .idle else { return (nil, .closed) }
            if let capability = config.required.first(where: { $0 == .crashDurable }) {
                return (nil, .capabilityUnavailable(capability))
            }
            guard config.reserve.work > 0, config.reserve.fits(config.hard),
                  Int(exactly: config.hard.bytes) != nil, Int(exactly: config.hard.work) != nil,
                  config.hard.work > config.reserve.work, config.hard.bytes > config.reserve.bytes
            else { return (nil, .malformed) }
            open = config
            phase = .dialing
            _ = effect(.credential, &effects)
        case let .pull(budget):
            guard let head = queued.first else { return (.empty, nil) }
            guard head.budget.fits(budget) else { return (.needBudget(head.budget), nil) }
            queued.removeFirst()
            let ids = Set(head.fates.map(\.intent))
            intents.removeAll { ids.contains($0.id) }
            let id = nextPage
            nextPage += 1
            held[id] = head.budget
            return (.page(Page(id: id, unit: head.publication)), nil)
        case let .release(id):
            if let size = held.removeValue(forKey: id) { used = used - size }
        case .close:
            end(.closed, &effects)
        case .reconnect:
            if attempt != nil {
                try lost(1006, &effects, fromPeer: false)
                _ = effect(.hangup, &effects)
            }
            guard phase == .offline else { return (nil, nil) }
            handshakeRefusal = nil
            phase = .dialing
            _ = effect(.credential, &effects)
        default:
            guard let open, phase != .ended else { return (nil, .closed) }
            switch command {
            // This port stores no intent: a call names a deadline and no queue.
            case let .call(id, want, argument, limit, queue):
                guard let entry = entryIndex(want), place.entries[entry].kind.acceptsCall,
                      !intents.contains(where: { $0.id == id }), let deadline = limit, deadline > 0, queue.isEmpty
                else { return (nil, .malformed) }
                let bytes = intents.reduce(UInt64(argument.count + id.count)) {
                    $0 + UInt64($1.argument.count + $1.id.count)
                }
                guard UInt64(intents.count) < open.reserve.work, bytes <= open.hard.bytes - open.reserve.bytes
                else { return (nil, .capacity(CapacityEnd(required: Budget(bytes: bytes, work: UInt64(intents.count + 1)), hard: open.hard, owed: []))) }
                try place.entries[entry].arguments(argument)
                intents.append(Intent(id: id, order: nextIntent, entry: entry, argument: argument, deadline: deadline))
                nextIntent += 1
            case let .subscribe(handle, want, argument):
                guard let entry = entryIndex(want), !place.entries[entry].kind.acceptsCall,
                      !subscriptions.contains(where: { $0.handle == handle })
                else { return (nil, .malformed) }
                let bytes = subscriptions.reduce(UInt64(argument.count)) { $0 + UInt64($1.arguments.count) }
                guard UInt64(subscriptions.count) < open.hard.work, bytes <= open.hard.bytes - open.reserve.bytes
                else { return (nil, .capacity(CapacityEnd(required: Budget(bytes: bytes, work: UInt64(subscriptions.count + 1)), hard: open.hard, owed: []))) }
                try place.entries[entry].arguments(argument)
                subscriptions.append(Subscription(handle: handle, entry: entry, arguments: argument))
            case let .unsubscribe(handle):
                if let index = subscriptions.firstIndex(where: { $0.handle == handle }) {
                    if let wire = subscriptions.remove(at: index).wire { send(.unsubscribe(wire), &effects) }
                }
            case let .detach(id):
                if let index = intents.firstIndex(where: { $0.id == id && !$0.sent && $0.position == nil && !$0.settling }) {
                    intents[index].settling = true
                    try publishLocal([Fate(intent: id, outcome: .localRefusal("Cancelled"))])
                }
            case let .set(handle, state):
                guard let sub = subscriptions.first(where: { $0.handle == handle }),
                      let validate = place.entries[sub.entry].state, let wire = sub.wire,
                      sub.roster?.seat != nil else { return (nil, .malformed) }
                if let state { try validate(state) }
                send(.set(wire, state), &effects)
            case let .send(handle, peer, message):
                guard let sub = subscriptions.first(where: { $0.handle == handle }),
                      let validate = place.entries[sub.entry].message, let wire = sub.wire,
                      sub.roster?.seat != nil else { return (nil, .malformed) }
                try validate(message)
                guard sends < sendCredit else {
                    return (nil, .capacity(CapacityEnd(required: Budget(bytes: UInt64(message.count), work: 1),
                                                       hard: open.hard, owed: [])))
                }
                sends += 1
                send(.send(wire, peer, message), &effects)
            case .acknowledge:
                // Nothing is retained in session memory.
                return (nil, .malformed)
            case let .latest(stream):
                guard latest == nil else { return (nil, .malformed) }
                latest = (stream, false)
            default:
                break
            }
            if phase == .ready { try activate(&effects) }
        }
        return (nil, nil)
    }

    private func entryIndex(_ want: Want) -> Int? {
        place.entries.firstIndex { $0.want == want }
    }

    private mutating func complete(_ id: UInt64, _ completion: Completion, _ effects: inout [StepEffect]) throws {
        guard let request = inFlight.removeValue(forKey: id) else { return }
        switch (request, completion) {
        case (.credential, .credential):
            attempt = effect(.connect, &effects)
        case (.connect, .done):
            guard attempt == id, phase == .dialing else { return }
            phase = .welcome
            let want = WindowWant(calls: 1, byte_count: UInt64(frameLimit), head_bytes: 0)
            window = want
            send(.hello(place.entries.map(\.want), want, bookmark), &effects)
        case (.send, .done), (.hangup, .done):
            break
        case let (.clock, .time(ms)):
            let anchor = clockSample ?? ms
            clockSample = anchor
            let (now, overflow) = sample.addingReportingOverflow(ms - min(ms, anchor))
            if phase == .ready { try activate(&effects, keyedNow: overflow ? .max : now) }
        case (.credential, .failed):
            end(.fenced, &effects)
        default:
            throw HirselCodecError.invalidTag
        }
    }

    private mutating func receive(_ frame: Frame, _ arrivalUs: UInt64, _ effects: inout [StepEffect]) throws {
        let bytes = try FrameCodec.encode(frame).count
        guard bytes <= frameLimit else { throw HirselCodecError.invalidTag }
        switch (phase, frame) {
        case let (.welcome, .refusedOpen(.behind(applied))):
            try refusedOpen(.behind(applied), &effects)
        case let (.welcome, .reset(_, _, _, stored, local, queued)) where stored.isEmpty && local.isEmpty && queued.isEmpty:
            try refusedOpen(.bookmarkReset, &effects)
        case let (.welcome, .subjectTooLong(limit, actual)):
            guard actual > limit else { throw HirselCodecError.invalidTag }
            handshakeRefusal = .subjectTooLong(limit: limit, actual: actual)
            phase = .ended
            attempt = nil
            inFlight.removeAll()
            intents.removeAll()
            subscriptions.removeAll()
            _ = effect(.hangup, &effects)
        case let (.welcome, .welcome(principal, epoch, grant, limit, argumentMax, digest, target, allowance, time, ttl, store, branch, limits)):
            guard limit >= frameHeader, digest == place.digest, target == place.target,
                  allowance == place.allowance, principal.subject.count <= 64 else {
                end(.fenced, &effects)
                return
            }
            guard let open else { throw HirselCodecError.invalidTag }
            let required = Budget(bytes: UInt64(limit), work: 0)
            guard required.fits(open.hard - open.reserve) else {
                end(.capacity(CapacityEnd(required: required, hard: open.hard, owed: [])), &effects)
                return
            }
            if caller != nil && caller != principal {
                try publishLocal(unknownFates())
                lanes.removeAll()
            }
            caller = principal
            positionDomain = (store, branch)
            handshakeRefusal = nil
            sample = time
            clockSample = nil
            _ = effect(.clock, &effects)
            retention = ttl
            frameLimit = Int(limit)
            itemLimit = limits.item_bytes
            argumentLimit = argumentMax
            credit = grant
            creditEpoch = epoch
            spentCalls = 0
            spentBytes = 0
            phase = place.entries.isEmpty ? .ready : .placing
        case let (.placing, .placed(entry)):
            entries.append(entry)
            if entries.count == place.entries.count { phase = .ready }
        case let (.ready, .credit(epoch, grant)):
            if epoch == creditEpoch, let credit,
               grant.calls >= credit.calls, grant.byte_count >= credit.byte_count {
                self.credit = grant
            }
        case let (.ready, .windowRefused(epoch, head, _)):
            if epoch == creditEpoch, let window, window.head_bytes == head {
                self.window = nil
                if let index = intents.firstIndex(where: { !$0.sent && !$0.settling }) {
                    let fate = refuse(index, "WindowRefused")
                    try publishLocal([fate])
                }
            }
        case let (.ready, .sendCredit(total)):
            sendCredit = max(sendCredit, total)
        case let (.ready, .batch(version, _, _, groups, stored, local, queued, credit, _)) where queued.isEmpty:
            if let grant = credit, let current = self.credit,
               grant.calls >= current.calls, grant.byte_count >= current.byte_count {
                self.credit = grant
            }
            try advance(version)
            let fates = try settle(stored, local, version)
            let ordered = groups.enumerated().sorted {
                (wireID($0.element), $0.offset) < (wireID($1.element), $1.offset)
            }
            var roomGrants: [Int: Data] = [:]
            let mapped = try ordered.compactMap { try apply($0.element, roomGrants: &roomGrants) }
            for (index, grant) in roomGrants {
                // runner.Grant's Denied variant has the little-endian u32 tag 0.
                let denied = grant == Data(repeating: 0, count: 4)
                if denied && !subscriptions[index].denied {
                    subscriptions[index].roster = nil
                    subscriptions[index].playback?.tracks.removeAll()
                }
                subscriptions[index].denied = denied
            }
            let work = mapped.reduce(fates.count) { count, group in
                switch group {
                case let .complete(_, _, rows, _): return count + 1 + rows.count
                case let .delta(_, _, rows, events, _): return count + 1 + rows.count + events.count
                }
            }
            try enqueue(.batch(PublishedBatch(version: version, groups: mapped, fates: fates)),
                        bytes, work, fates, &effects)
            remember(version)
        case let (.ready, .reset(version, _, _, stored, local, queued)) where queued.isEmpty:
            let after = self.version
            try advance(version)
            let fates = try settle(stored, local, version)
            let affected = invalidate(&effects)
            let gap = PublishedGap(after: after, handles: affected, fates: fates)
            try enqueue(.gap(gap), bytes, fates.count, fates, &effects)
            remember(version)
        case let (.ready, .ended(wire, outcome)):
            if let index = try subscription(wire) {
                let sub = subscriptions.remove(at: index)
                try validate(outcome, sub.entry, stored: false)
                try enqueue(.ended(PublishedEnd(reason: .subscription(sub.handle, outcome), fates: [])),
                            bytes, 0, [], &effects)
            }
        case let (.ready, .live(parts)):
            let mapped = try parts.compactMap { try apply($0, arrivalUs) }
            if !mapped.isEmpty { try enqueue(.room(mapped), bytes, 0, [], &effects) }
        case let (.ready, .latestPosition(stream, answer)):
            // The answer names the stream of the one ask this connection carries.
            guard let asked = latest, asked.sent, asked.stream == stream,
                  answer.map({ $0.item1.count == 32 }) ?? true
            else { throw HirselCodecError.invalidTag }
            latest = nil
            try enqueue(.latest(stream, answer.map { .init(item0: $0.item0, item1: $0.item1) }),
                        bytes, 0, [], &effects)
        default:
            throw HirselCodecError.invalidTag
        }
        if phase == .ready { try activate(&effects) }
    }

    private mutating func activate(_ effects: inout [StepEffect], keyedNow: UInt64? = nil) throws {
        for index in subscriptions.indices where subscriptions[index].wire == nil {
            let sub = subscriptions[index]
            guard case let .ready(slot) = entries[sub.entry] else {
                throw HirselCodecError.invalidTag
            }
            guard let wire = UInt32(exactly: nextWire) else {
                end(.fenced, &effects)
                return
            }
            nextWire += 1
            subscriptions[index].wire = wire
            send(.subscribe(wire, slot, sub.arguments, nil, nil, nil), &effects)
        }
        if let asked = latest, !asked.sent {
            latest?.sent = true
            send(.latest(asked.stream), &effects)
        }

        guard let credit else { return }
        var fates: [Fate] = []
        for index in intents.indices where !intents[index].settling {
            let intent = intents[index]
            // A previously sent intent is retried only by the loss transition.
            guard !intent.sent else { continue }
            let recovery = place.entries[intent.entry].want.recovery
            let usesStream = recovery == nil || recovery == .recovered
            let slot: UInt32
            switch entries[intent.entry] {
            case let .ready(value): slot = value
            case let .resolve(value, _) where recovery == .recovered && intent.position != nil: slot = value
            default:
                fates.append(refuse(index, "NoEntry"))
                continue
            }
            let metadata = usesStream ? 48 : 32
            let length = intent.argument.count
            let capacity = frameLimit - frameHeader - metadata
            guard capacity >= 0 else {
                fates.append(refuse(index, "FrameTooLarge"))
                continue
            }
            let initial = min(length, capacity)
            let width = frameLimit - 20
            let pieces = length > initial ? 1 + (length - initial - 1) / width : 0
            let cost = UInt64(metadata + length + pieces * 20)
            guard UInt64(length) <= argumentLimit, cost <= itemLimit else {
                fates.append(refuse(index, "WindowRefused"))
                continue
            }
            guard spentCalls < credit.calls, cost <= credit.byte_count - spentBytes else {
                let demand = WindowWant(calls: 1, byte_count: cost, head_bytes: UInt32(cost))
                if window != demand {
                    window = demand
                    send(.window(creditEpoch, demand, spentCalls, spentBytes, []), &effects)
                }
                break
            }
            let frame: Frame
            if usesStream {
                let id: UInt64
                if let previous = intent.lane {
                    id = previous
                } else if let keyedNow {
                    id = availableLane(at: keyedNow)
                } else {
                    if !inFlight.values.contains(.clock) { _ = effect(.clock, &effects) }
                    break
                }
                var lane = lanes[id]!
                if sample >= retention && lane.stream.t <= sample - retention {
                    fates.append(refuse(index, "HistoryUnavailable"))
                    continue
                }
                let position = intent.position ?? lane.position
                lane.occupied = true
                lanes[id] = lane
                intents[index].lane = id
                intents[index].position = position
                frame = .call([.streamStart(UInt32(length), CallItem(stream: lane.stream, p: position, slot: slot,
                                        deadline_ms: intent.deadline, arg: intent.argument.prefix(initial), trace: nil))], [])
            } else {
                frame = .call([.localStart(UInt32(length), LocalItem(id: intent.order, slot: slot, deadline_ms: intent.deadline, arg: intent.argument.prefix(initial), trace: nil))], [])
            }
            intents[index].sent = true
            spentCalls += 1
            spentBytes += cost
            send(frame, &effects)
            var offset = initial
            while offset < length {
                let end = offset + min(width, length - offset)
                let bytes = intent.argument.dropFirst(offset).prefix(end - offset)
                send(.callPiece(spentCalls - 1, UInt32(offset), bytes), &effects)
                offset = end
            }
        }
        if !fates.isEmpty { try publishLocal(fates) }
    }

    private mutating func refuse(_ index: Int, _ reason: String) -> Fate {
        let intent = intents[index]
        if let lane = intent.lane { lanes.removeValue(forKey: lane) }
        intents[index].settling = true
        return Fate(intent: intent.id, outcome: intent.position == nil ? .localRefusal(reason) : .locallyUnknown)
    }

    private mutating func availableLane(at now: UInt64) -> UInt64 {
        if now >= retention {
            lanes = lanes.filter { $0.value.occupied || $0.value.stream.t > now - retention }
        }
        if let id = lanes.filter({ !$0.value.occupied }).keys.min() { return id }
        let id = nextLane
        nextLane += 1
        lanes[id] = Lane(stream: StreamId(t: now, n: nonce &+ id))
        return id
    }

    private mutating func settle(_ stored: [Done], _ local: [LocalDone], _ version: UInt64) throws -> [Fate] {
        var fates: [Fate] = []
        for done in stored {
            guard let id = lanes.first(where: { $0.value.stream == done.stream })?.key,
                  let index = intents.firstIndex(where: { $0.lane == id && $0.position == done.p && $0.sent && !$0.settling })
            else { throw HirselCodecError.invalidTag }
            let intent = intents[index]
            let recorded = place.entries[intent.entry].want.recovery == .recovered
            try validate(done.outcome, intent.entry, stored: true)
            switch done.outcome {
            case .refused(.requestMismatch), .refused(.historyUnavailable):
                lanes.removeValue(forKey: id)
            case .refused:
                lanes[id]?.occupied = false
            default:
                if recorded && done.p == .max {
                    lanes.removeValue(forKey: id)
                } else {
                    // Compute and granted calls use the position as a reply label only.
                    if recorded { lanes[id]?.position = done.p + 1 }
                    lanes[id]?.occupied = false
                }
            }
            intents[index].settling = true
            let outcome: FateOutcome
            if intent.retrying && done.outcome == .refused(.historyUnavailable) {
                outcome = .locallyUnknown
            } else {
                outcome = .runner(done.outcome, version)
            }
            fates.append(Fate(intent: intent.id, outcome: outcome))
        }
        for done in local {
            guard let index = intents.firstIndex(where: { $0.order == done.id && $0.lane == nil && $0.sent && !$0.settling })
            else { throw HirselCodecError.invalidTag }
            try validate(done.outcome, intents[index].entry, stored: false)
            intents[index].settling = true
            fates.append(Fate(intent: intents[index].id, outcome: .runner(done.outcome, version)))
        }
        return fates
    }

    private func validate(_ outcome: Outcome, _ entry: Int, stored: Bool) throws {
        if case let .returned(bytes) = outcome { try place.entries[entry].result(bytes) }
        if stored && outcome == .inDoubt { throw HirselCodecError.invalidTag }
    }

    private mutating func refusedOpen(_ refusal: HandshakeRefusal, _ effects: inout [StepEffect]) throws {
        try lost(1006, &effects, fromPeer: false)
        handshakeRefusal = refusal
        _ = effect(.hangup, &effects)
    }

    private mutating func remember(_ version: UInt64) {
        if phase == .ready, let (store, branch) = positionDomain {
            bookmark = StorePosition(store: store, branch: branch, version: version)
        }
    }

    private mutating func advance(_ current: UInt64) throws {
        if let version, current < version { throw HirselCodecError.invalidTag }
        version = current
    }

    private func subscription(_ wire: UInt32) throws -> Int? {
        guard wire != 0 && UInt64(wire) < nextWire else { throw HirselCodecError.invalidTag }
        return subscriptions.firstIndex { $0.wire == wire }
    }

    private func wireID(_ group: Group) -> UInt32 {
        switch group {
        case let .complete(wire, _, _, _), let .delta(wire, _, _, _, _): return wire
        }
    }

    // A group's boundaries name each slot once, and a covered slot's spans are nonempty,
    // ascending and disjoint (RUNNER-SPEC §3 Coverage).
    private static func validCovers(_ covers: [SlotCover]) -> Bool {
        guard Set(covers.map(\.slot)).count == covers.count else { return false }
        return covers.allSatisfy { entry in
            guard case let .covered(spans, _) = entry.cover else { return true }
            var floor: Data?, open = false
            for (index, span) in spans.enumerated() {
                if open { return false }
                if index > 0 {
                    guard let lo = span.lo, let floor, !lo.lexicographicallyPrecedes(floor) else { return false }
                }
                if let lo = span.lo, let hi = span.hi, !lo.lexicographicallyPrecedes(hi) { return false }
                if let hi = span.hi { floor = hi } else { open = true }
            }
            return true
        }
    }

    private mutating func apply(_ group: Group, roomGrants: inout [Int: Data]) throws -> Group? {
        switch group {
        case let .complete(_, _, _, covers), let .delta(_, _, _, _, covers):
            guard Self.validCovers(covers) else { throw HirselCodecError.invalidTag }
        }
        switch group {
        case let .complete(wire, value, rows, covers):
            guard let index = try subscription(wire) else { return nil }
            let sub = subscriptions[index]
            let entry = place.entries[sub.entry]
            try entry.result(value)
            for row in rows {
                guard row.value != nil else { throw HirselCodecError.invalidTag }
                try entry.validate(row)
            }
            subscriptions[index].established = true
            if entry.kind == .room { roomGrants[index] = value }
            return .complete(sub.handle, value, rows, covers)
        case let .delta(wire, value, rows, events, covers):
            guard let index = try subscription(wire) else { return nil }
            let sub = subscriptions[index]
            let entry = place.entries[sub.entry]
            guard sub.established else { throw HirselCodecError.invalidTag }
            if let value { try entry.result(value) }
            if entry.kind == .room, let value { roomGrants[index] = value }
            for row in rows { try entry.validate(row) }
            var previous: UInt32?
            for event in events {
                guard let validate = entry.event, previous.map({ $0 < event.order }) ?? true
                else { throw HirselCodecError.invalidTag }
                try validate(event.payload)
                previous = event.order
            }
            return .delta(sub.handle, value, rows, events, covers)
        }
    }

    private mutating func apply(_ part: Part, _ arrivalUs: UInt64) throws -> Part? {
        let wire: UInt32
        switch part {
        case let .waiting(sub, _), let .complete(sub, _, _), let .delta(sub, _): wire = sub
        }
        guard let index = try subscription(wire) else { return nil }
        let sub = subscriptions[index]
        let entry = place.entries[sub.entry]
        guard let validateState = entry.state, let validateMessage = entry.message else {
            throw HirselCodecError.invalidTag
        }
        let update: RoomUpdate
        var current: Roster
        switch part {
        case let .waiting(_, reason):
            subscriptions[index].playback?.tracks.removeAll()
            subscriptions[index].roster = nil
            return .waiting(sub.handle, reason)
        case let .complete(_, seat, body):
            update = body
            current = Roster(hi: body.incarnation.item0, lo: body.incarnation.item1,
                             revision: body.revision, seat: seat, members: [])
        case let .delta(_, body):
            guard let prior = sub.roster, prior.hi == body.incarnation.item0,
                  prior.lo == body.incarnation.item1, body.revision >= prior.revision
            else { throw HirselCodecError.invalidTag }
            update = body
            current = prior
        }
        if let old = sub.roster, old.hi != update.incarnation.item0 || old.lo != update.incarnation.item1 {
            subscriptions[index].playback?.tracks.removeAll()
        }
        for peer in update.joined {
            subscriptions[index].playback?.tracks.removeValue(forKey: peer.item0)
            guard peer.item1.subject.count <= 64, current.members.insert(peer.item0).inserted
            else { throw HirselCodecError.invalidTag }
        }
        for state in update.states {
            guard current.members.contains(state.item0) else { throw HirselCodecError.invalidTag }
            if let data = state.item1 {
                try validateState(data)
                if let tick = try subscriptions[index].playback?.tick(data) {
                    subscriptions[index].playback?.observe(state.item0, tick: tick, state: data, arrivalUs: arrivalUs)
                }
            } else {
                subscriptions[index].playback?.tracks.removeValue(forKey: state.item0)
            }
        }
        for msg in update.msgs { try validateMessage(msg.item2) }
        for peer in update.left {
            subscriptions[index].playback?.tracks.removeValue(forKey: peer)
            current.members.remove(peer)
            if current.seat == peer { current.seat = nil }
        }
        current.revision = update.revision
        if update.snapshot {
            current.snapshotRevision = update.revision
            if let ids = subscriptions[index].playback?.tracks.keys {
                for peer in ids where !current.members.contains(peer) {
                    subscriptions[index].playback?.tracks.removeValue(forKey: peer)
                }
            }
        }
        subscriptions[index].roster = current
        switch part {
        case .waiting:
            preconditionFailure("unreachable")
        case let .complete(_, seat, body):
            return .complete(sub.handle, seat, body)
        case let .delta(_, body):
            return .delta(sub.handle, body)
        }
    }

    private mutating func invalidate(_ effects: inout [StepEffect]) -> [UInt32] {
        var affected: [UInt32] = []
        for index in subscriptions.indices {
            let sub = subscriptions[index]
            if sub.established && place.entries[sub.entry].kind == .event { affected.append(sub.handle) }
            if let wire = sub.wire, attempt != nil { send(.unsubscribe(wire), &effects) }
            subscriptions[index].wire = nil
            subscriptions[index].established = false
            subscriptions[index].denied = false
            subscriptions[index].roster = nil
            subscriptions[index].playback?.tracks.removeAll()
        }
        return affected
    }

    private mutating func lost(_ code: UInt32, _ effects: inout [StepEffect], fromPeer: Bool) throws {
        positionDomain = nil
        lastCloseCode = fromPeer && ![0, 1005, 1006, 1015].contains(code) ? code : nil
        attempt = nil
        inFlight.removeAll()
        (sendCredit, sends) = (0, 0)
        if [1002, 1003, 1007, 1009, 4404, 4405].contains(code) {
            end(.malformed, &effects)
            return
        }
        if [4401, 4402, 4403, 1008].contains(code) {
            end(.fenced, &effects)
            return
        }
        phase = .offline
        // The read changes nothing, so the next connection asks again.
        latest?.sent = false
        entries.removeAll()
        let affected = invalidate(&effects)
        let fates = unknownFates(nonReplayableOnly: true)
        for index in intents.indices where !intents[index].settling {
            intents[index].retrying = intents[index].position != nil
            intents[index].sent = false
        }
        let gap = PublishedGap(after: version, handles: affected, fates: fates)
        version = nil
        try enqueue(.gap(gap), 0, fates.count, fates, &effects)
    }

    private mutating func unknownFates(nonReplayableOnly: Bool = false, includeQueued: Bool = false) -> [Fate] {
        var fates: [Fate] = []
        for index in intents.indices where !intents[index].settling {
            let intent = intents[index]
            if nonReplayableOnly, let lane = intent.lane {
                guard place.entries[intent.entry].kind == .granted else { continue }
                lanes[lane]?.occupied = false
            }
            let unknown = intent.sent || intent.position != nil
            if !unknown && !includeQueued { continue }
            intents[index].settling = true
            fates.append(Fate(intent: intent.id, outcome: unknown ? .locallyUnknown : .localRefusal("Closed")))
        }
        return fates
    }

    private mutating func publishLocal(_ fates: [Fate]) throws {
        let budget = Budget(bytes: 0, work: UInt64(fates.count))
        guard let open, (used + budget).fits(open.hard) else { throw HirselCodecError.countOverflow }
        used = used + budget
        queued.append(Unit(publication: .batch(PublishedBatch(version: nil, groups: [], fates: fates)),
                           budget: budget, fates: fates))
    }

    private mutating func enqueue(_ unit: Publication, _ bytes: Int, _ work: Int, _ fates: [Fate],
                                  _ effects: inout [StepEffect]) throws {
        guard let open else { throw HirselCodecError.invalidTag }
        let budget = Budget(bytes: UInt64(bytes), work: UInt64(work))
        if !(used + budget).fits(open.hard - open.reserve) {
            let reason = EndReason.capacity(CapacityEnd(required: budget, hard: open.hard, owed: []))
            let abandoned = fates.map { Fate(intent: $0.intent, outcome: .locallyUnknown) }
            end(reason, &effects, settled: abandoned)
            return
        }
        used = used + budget
        queued.append(Unit(publication: unit, budget: budget, fates: fates))
    }

    private mutating func end(_ reason: EndReason, _ effects: inout [StepEffect], settled: [Fate] = []) {
        guard phase != .ended else { return }
        phase = .ended
        inFlight.removeAll()
        if attempt != nil { _ = effect(.hangup, &effects) }
        attempt = nil
        subscriptions.removeAll()
        latest = nil
        let owed = settled + unknownFates(includeQueued: true)
        let size = Budget(bytes: 0, work: UInt64(owed.count))
        queued.append(Unit(publication: .ended(PublishedEnd(reason: reason, fates: owed)), budget: size, fates: owed))
        used = used + size
    }
}
