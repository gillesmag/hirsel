// The Tap build product. It exists only in a package built with HIRSEL_TAP=1 (CAP-9): that build
// adds one hook to RemoteSession, and this module records each kernel step through it.
import Foundation
import HirselCore
import HirselLive

public let tapRecordingFormat = "hirsel.tap.v1"
public let tapReproFormat = "hirsel.repro.v1"

/// `payload` records codec bytes of step inputs and outputs. Only the host that makes the recorder can choose it.
public enum TapCapture: String, Codable, Sendable { case metadata, payload }

public struct TapImage: Codable, Equatable, Sendable {
    public var value: String
    public var rows: [String: String]
    public init(value: String, rows: [String: String]) { self.value = value; self.rows = rows }
}

/// The client projection: what the session has published, by handle, and the intents still pending.
public struct TapProjection: Codable, Equatable, Sendable {
    public var version: UInt64?
    public var images: [UInt32: TapImage] = [:]
    public var pending: [String] = []
    public var ended: String?
    public init() {}

    /// Applies one published unit. CLIENT-SPEC §2: Complete replaces from empty, Delta edits, Gap and Ended drop.
    public mutating func fold(_ unit: Publication) {
        let fates: [Fate]
        switch unit {
        case .room, .latest: return
        case let .batch(batch):
            fates = batch.fates
            if let version = batch.version { self.version = version }
            for group in batch.groups {
                switch group {
                case let .complete(handle, value, rows):
                    images[handle] = TapImage(value: tapHex(value), rows: [:])
                    edit(handle, rows)
                case let .delta(handle, value, rows, _):
                    guard images[handle] != nil else { continue }
                    if let value { images[handle]!.value = tapHex(value) }
                    edit(handle, rows)
                }
            }
        case let .gap(gap):
            fates = gap.fates
            for handle in gap.handles { images[handle] = nil }
        case let .ended(end):
            fates = end.fates
            if case let .subscription(handle, _) = end.reason { images[handle] = nil }
            else { images.removeAll(); ended = tapCase(end.reason) }
        }
        let settled = Set(fates.map { tapHex($0.intent) })
        pending.removeAll { settled.contains($0) }
    }

    private mutating func edit(_ handle: UInt32, _ rows: [Row]) {
        for row in rows {
            let name = "\(row.slot):\(tapHex(row.key))"
            if let value = row.value { images[handle]!.rows[name] = tapHex(value) }
            else { images[handle]!.rows[name] = nil }
        }
    }
}

public struct TapEntry: Codable, Equatable, Sendable {
    public var sequence: Int
    /// Milliseconds since the Unix epoch.
    public var at: UInt64
    /// The step input, as `Tag.variant`.
    public var input: String
    /// The intent a Call names.
    public var intent: String?
    /// Each effect as `operation:request`.
    public var effects: [String]
    /// The published unit's tag, when the step returned a page.
    public var page: String?
    public var refused: Bool
    /// Hex of the `StepInput` and `StepOutput` codec bytes. Present only at payload capture.
    public var payloadInput: String?
    public var payloadOutput: String?
}

public struct TapRange: Codable, Equatable, Sendable {
    public var from: Int
    public var to: Int
    /// `Evicted`, `Unencodable`, `MissingStart`, `CaptureLevel` or `Malformed`.
    public var reason: String
    public init(from: Int, to: Int, reason: String) { self.from = from; self.to = to; self.reason = reason }
}

public struct TapRedaction: Codable, Equatable, Sendable {
    public var sequence: Int
    /// `Hello.credential` or `Completed.Credential`.
    public var field: String
}

public struct TapRecording: Codable, Equatable, Sendable {
    public var format: String
    public var contract: String?
    public var subprotocol: String
    /// The scope label the host gave, and the principal the Place bound.
    public var scope: String
    public var principal: String?
    public var capture: TapCapture
    /// The projection after every entry below `checkpointSequence`. Absent at metadata capture.
    public var checkpointSequence: Int
    public var checkpoint: TapProjection?
    /// The next sequence number the recorder would assign.
    public var next: Int
    public var entries: [TapEntry]
    public var redactions: [TapRedaction]
    public var lost: [TapRange]
}

public enum TapProjectionVerdict: Equatable, Sendable {
    case complete(TapProjection)
    /// A timeline with explicit holes.
    case partial(holes: [TapRange], timeline: [String])
}

/// Grade 1. Folds the checkpoint and every recorded page into a projection, or names what is missing.
public func tapReplay(_ recording: TapRecording) -> TapProjectionVerdict {
    var holes: [TapRange] = []
    let first = recording.entries.first?.sequence ?? recording.next
    if recording.capture != .payload || recording.checkpoint == nil {
        holes.append(TapRange(from: 0, to: recording.next - 1, reason: "CaptureLevel"))
    } else if recording.checkpointSequence != first {
        holes.append(TapRange(from: recording.checkpointSequence, to: first - 1, reason: "MissingStart"))
    }
    holes += recording.lost
    var projection = recording.checkpoint ?? TapProjection()
    var expected = first
    if holes.isEmpty {
        for entry in recording.entries {
            guard entry.sequence == expected, let text = entry.payloadOutput, let bytes = tapUnhex(text),
                  let output = try? StepOutputCodec.decode(bytes) else {
                holes.append(TapRange(from: entry.sequence, to: entry.sequence, reason: "Malformed"))
                break
            }
            expected += 1
            if entry.input == "host.call", !entry.refused, let intent = entry.intent { projection.pending.append(intent) }
            if case let .page(page)? = output.pull { projection.fold(page.unit) }
        }
    }
    if holes.isEmpty { return .complete(projection) }
    return .partial(holes: holes, timeline: recording.entries.map { "\($0.sequence) \($0.input)" })
}

/// Grade 2 evidence: the scenario verdict of a `sim.world` run of this capture over a starting Store fixture.
public struct TapWorldEvidence: Equatable, Sendable {
    public var fixture: String
    public var driver: String
    public var verdict: String
    /// False labels a scenario whose concurrent writers were not recorded.
    public var concurrentWritersRecorded: Bool
    public init(fixture: String, driver: String, verdict: String, concurrentWritersRecorded: Bool) {
        self.fixture = fixture; self.driver = driver; self.verdict = verdict
        self.concurrentWritersRecorded = concurrentWritersRecorded
    }
}

/// Grade 3 evidence: an operator-sealed serving tape and the verdict of its own replay.
public struct TapServingEvidence: Equatable, Sendable {
    public var tape: String
    public var verdict: String
    public init(tape: String, verdict: String) { self.tape = tape; self.verdict = verdict }
}

public struct TapRepro: Equatable, Sendable {
    public var format: String
    /// The highest grade the attached evidence establishes. 0 is a partial timeline.
    public var grade: Int
    public var recording: TapRecording
    public var projection: TapProjectionVerdict
    /// Present only when established. A client capture never produces either.
    public var world: TapWorldEvidence?
    public var serving: TapServingEvidence?
}

public func tapExportRepro(_ recording: TapRecording, world: TapWorldEvidence? = nil,
                           serving: TapServingEvidence? = nil) -> TapRepro {
    let projection = tapReplay(recording)
    var whole = false
    if case .complete = projection { whole = true }
    let scenario = world.flatMap { whole && !$0.fixture.isEmpty && !$0.driver.isEmpty && !$0.verdict.isEmpty ? $0 : nil }
    let sealed = serving.flatMap { !$0.tape.isEmpty && !$0.verdict.isEmpty ? $0 : nil }
    let grade = sealed != nil ? 3 : scenario != nil ? 2 : whole ? 1 : 0
    return TapRepro(format: tapReproFormat, grade: grade, recording: recording, projection: projection,
                    world: scenario, serving: sealed)
}

public enum ObserveField: Sendable { case state, timeline, pending, arguments, images }
public enum ObserveDenial: Equatable, Sendable {
    case privateEntry, privateField, credential, storageArguments, captureEscalation, mutation
}
/// What a local reader may ask. Every case past `image` is denied whatever the grant.
public enum ObserveQuery: Sendable {
    case state
    case timeline(after: Int)
    case pending(arguments: Bool)
    case image(handle: UInt32)
    case recording
    case credential
    case storage
    case capture(TapCapture)
    case command(String)
}
public struct ObservedIntent: Equatable, Sendable {
    public var intent: String
    public var entry: String
    public var arguments: String?
}
public enum ObserveAnswer: Equatable, Sendable {
    case state(next: Int)
    case timeline([String], lost: [TapRange])
    case pending([ObservedIntent], withheld: Int)
    case image(version: UInt64?, TapImage?)
}
public enum ObserveResult: Equatable, Sendable {
    case ok(ObserveAnswer)
    case denied(ObserveDenial)
}

/// Observe reads and nothing else: it holds no session, command or credential, so it has no way to call.
public struct Observe: Sendable {
    /// The whole tool surface a local server may list for this handle.
    public static let tools = ["read"]
    fileprivate let answer: @Sendable (ObserveQuery) -> ObserveResult
    public func read(_ query: ObserveQuery) -> ObserveResult { answer(query) }
}

/// The recorder behind one tapped session. The host that made it holds the only reference.
public final class TapRecorder: @unchecked Sendable {
    public let capture: TapCapture
    private let ring: Int
    private let scope: String
    private let lock = NSLock()
    private var entries: [TapEntry] = []
    private var folds: [(Publication?, String?)] = []
    private var checkpointSequence = 0
    private var checkpoint: TapProjection?
    private var current = TapProjection()
    private var lost: [TapRange] = []
    private var redactions: [TapRedaction] = []
    private var intents: [(intent: String, entry: String, arguments: String?)] = []
    private var handles: [UInt32: String] = [:]
    private var principal: String?
    private var next = 0

    public init(scope: String, capture: TapCapture = .metadata, ring: Int = 4096) {
        precondition(ring > 0, "Tap ring must be positive")
        self.scope = scope
        self.capture = capture
        self.ring = ring
        if capture == .payload { checkpoint = TapProjection() }
    }

    /// Records every later kernel step of `session`. Attach before `open`.
    public func attach(_ session: RemoteSession) async {
        await session.installTap { [self] input, output in record(input, output) }
    }

    private func record(_ input: StepInput, _ output: StepOutput) {
        lock.lock()
        defer { lock.unlock() }
        let sequence = next
        next += 1
        var entry = TapEntry(sequence: sequence, at: UInt64(max(0, Date().timeIntervalSince1970 * 1_000)),
                             input: tapLabel(input), intent: nil, effects: output.effects.map(tapEffect),
                             page: nil, refused: output.refusal != nil, payloadInput: nil, payloadOutput: nil)
        var call: String?
        if case let .host(command) = input, output.refusal == nil {
            if case let .call(id, want, argument, _, _) = command {
                call = tapHex(id)
                intents.append((tapHex(id), tapHex(want.identity), capture == .payload ? tapHex(argument) : nil))
            } else if case let .subscribe(handle, want, _) = command {
                handles[handle] = tapHex(want.identity)
            }
        }
        if case let .host(.call(id, _, _, _, _)) = input { entry.intent = tapHex(id) }
        if case let .received(_, .welcome(caller, _, _, _, _, _, _, _, _, _, _, _)) = input { principal = tapHex(caller.subject) }
        var unit: Publication?
        if case let .page(page)? = output.pull {
            unit = page.unit
            entry.page = tapCase(page.unit)
        }
        var kept = true
        if capture == .payload {
            do {
                let (typed, shown) = try encode(sequence, input, output)
                entry.payloadInput = typed
                entry.payloadOutput = shown
            } catch { lose(sequence, "Unencodable"); kept = false }
        }
        if kept {
            if let call { current.pending.append(call) }
            if let unit {
                current.fold(unit)
                let settled = Set(current.pending)
                intents.removeAll { !settled.contains($0.intent) }
            }
        }
        entries.append(entry)
        folds.append(kept ? (unit, call) : (nil, nil))
        while entries.count > ring { evict() }
    }

    private func encode(_ sequence: Int, _ input: StepInput, _ output: StepOutput) throws -> (String, String) {
        var effects = output.effects
        for index in effects.indices {
            if case let .send(.hello(credential, wants, window, bookmark)) = effects[index].request, credential != nil {
                redactions.append(TapRedaction(sequence: sequence, field: "Hello.credential"))
                effects[index] = StepEffect(operation: effects[index].operation, request: .send(.hello(nil, wants, window, bookmark)))
            }
        }
        var typed = input
        if case let .completed(operation, .credential(value)) = input, value != nil {
            redactions.append(TapRedaction(sequence: sequence, field: "Completed.Credential"))
            typed = .completed(operation, .credential(nil))
        }
        let shown = StepOutput(effects: effects, pull: output.pull, refusal: output.refusal)
        return (tapHex(try StepInputCodec.encode(typed)), tapHex(try StepOutputCodec.encode(shown)))
    }

    private func lose(_ sequence: Int, _ reason: String) {
        if let last = lost.indices.last, lost[last].reason == reason, lost[last].to == sequence - 1 { lost[last].to = sequence }
        else { lost.append(TapRange(from: sequence, to: sequence, reason: reason)) }
    }

    private func evict() {
        let entry = entries.removeFirst(), (unit, call) = folds.removeFirst()
        if checkpoint != nil {
            if let call { checkpoint!.pending.append(call) }
            if let unit { checkpoint!.fold(unit) }
        } else {
            lose(entry.sequence, "Evicted")
        }
        checkpointSequence = entry.sequence + 1
        redactions.removeAll { $0.sequence <= entry.sequence }
    }

    /// A copy of the recording.
    public func recording() -> TapRecording {
        lock.lock()
        defer { lock.unlock() }
        return TapRecording(format: tapRecordingFormat, contract: clientContractDigest, subprotocol: subprotocolName,
                            scope: scope, principal: principal, capture: capture,
                            checkpointSequence: checkpointSequence, checkpoint: checkpoint, next: next,
                            entries: entries, redactions: redactions, lost: lost)
    }

    public func exportRepro(world: TapWorldEvidence? = nil, serving: TapServingEvidence? = nil) -> TapRepro {
        tapExportRepro(recording(), world: world, serving: serving)
    }

    /// A read-only handle for a local reader, limited to these entries and fields. The grant never widens.
    public func observe(entries: [Want], fields: Set<ObserveField>) -> Observe {
        let allowed = Set(entries.map { tapHex($0.identity) })
        return Observe { [self] query in answer(allowed, fields, query) }
    }

    private func answer(_ allowed: Set<String>, _ fields: Set<ObserveField>, _ query: ObserveQuery) -> ObserveResult {
        lock.lock()
        defer { lock.unlock() }
        switch query {
        case .credential: return .denied(.credential)
        case .storage: return .denied(.storageArguments)
        case .recording: return .denied(.privateField)
        case .capture: return .denied(.captureEscalation)
        case .command: return .denied(.mutation)
        case .state:
            guard fields.contains(.state) else { return .denied(.privateField) }
            return .ok(.state(next: next))
        case let .timeline(after):
            guard fields.contains(.timeline) else { return .denied(.privateField) }
            return .ok(.timeline(entries.filter { $0.sequence > after }.map { "\($0.sequence) \($0.input)" }, lost: lost))
        case let .pending(arguments):
            guard fields.contains(.pending) else { return .denied(.privateField) }
            if arguments && !fields.contains(.arguments) { return .denied(.privateField) }
            if arguments && capture != .payload { return .denied(.captureEscalation) }
            let visible = intents.filter { allowed.contains($0.entry) }
            return .ok(.pending(visible.map { ObservedIntent(intent: $0.intent, entry: $0.entry,
                                                             arguments: arguments ? $0.arguments : nil) },
                                withheld: intents.count - visible.count))
        case let .image(handle):
            guard fields.contains(.images) else { return .denied(.privateField) }
            guard let entry = handles[handle], allowed.contains(entry) else { return .denied(.privateEntry) }
            guard capture == .payload else { return .denied(.captureEscalation) }
            return .ok(.image(version: current.version, current.images[handle]))
        }
    }
}

// The case name alone: a payload never reaches a label.
private func tapCase(_ value: Any) -> String {
    Mirror(reflecting: value).children.first?.label ?? String(describing: value)
}

private func tapLabel(_ input: StepInput) -> String {
    switch input {
    case let .host(command): return "host.\(tapCase(command))"
    case let .received(_, frame): return "received.\(tapCase(frame))"
    case let .completed(_, completion): return "completed.\(tapCase(completion))"
    default: return tapCase(input)
    }
}

private func tapEffect(_ effect: StepEffect) -> String {
    if case let .send(frame) = effect.request { return "\(effect.operation):send.\(tapCase(frame))" }
    return "\(effect.operation):\(tapCase(effect.request))"
}

private func tapHex(_ bytes: Data) -> String {
    bytes.map { String(format: "%02x", $0) }.joined()
}

private func tapUnhex(_ text: String) -> Data? {
    guard text.count % 2 == 0 else { return nil }
    var bytes = Data(capacity: text.count / 2)
    var index = text.startIndex
    while index < text.endIndex {
        let end = text.index(index, offsetBy: 2)
        guard let byte = UInt8(text[index..<end], radix: 16) else { return nil }
        bytes.append(byte)
        index = end
    }
    return bytes
}
