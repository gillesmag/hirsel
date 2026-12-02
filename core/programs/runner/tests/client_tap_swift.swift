// Tap laws for the Swift client. This file compiles to nothing in the plain build.
#if HIRSEL_TAP
import Foundation
import HirselCore
import HirselLive
import HirselObservable
import HirselTap

private func hex(_ bytes: Data) -> String { bytes.map { String(format: "%02x", $0) }.joined() }
private func unhex(_ text: String) throws -> Data {
    var bytes = Data(), index = text.startIndex
    while index < text.endIndex {
        let end = text.index(index, offsetBy: 2)
        guard let byte = UInt8(text[index ..< end], radix: 16) else { throw LawFailure("the recording holds non-hex payload") }
        bytes.append(byte)
        index = end
    }
    return bytes
}

/// The image the Observable adapter holds, in the recorder's spelling. Observable.swift folds it independently.
@MainActor
private func adapterImage(_ adapter: ObservableSession, _ handle: UInt32) -> TapImage? {
    guard let image = adapter.publication.images[handle] else { return nil }
    var rows: [String: String] = [:]
    for (slot, values) in image.rows {
        for (key, value) in values { rows["\(slot):\(hex(key))"] = hex(value) }
    }
    return TapImage(value: hex(image.value), rows: rows)
}

@MainActor
func tapLaws(event: EventBinding<UInt8, HirselUnit, UInt8>,
             write: CallBinding<UInt64, HirselResult<UInt64, HirselUnit>>,
             session: (Data) throws -> RemoteSession) async throws {
    let budget = Budget(bytes: 1_000_000, work: 10_000)
    let config = Open(required: [.sessionMemory, .live], hard: budget, reserve: Budget(bytes: 1024, work: 32))
    let secret = Data("allow".utf8)
    let world = TapWorldEvidence(fixture: "store.fixture", driver: "driver.seed", verdict: "Pass",
                                 concurrentWritersRecorded: false)

    // Subscribes, takes the first image, then commits `writes` values and takes each update.
    func traffic(_ recorder: TapRecorder, writes: [UInt64]) async throws -> (RemoteSession, ObservableSession) {
        let remote = try session(secret)
        await recorder.attach(remote)
        let adapter = ObservableSession(remote)
        try await remote.submit(.open(config))
        try await remote.submit(event.query.command(90, 7))
        _ = try await adapter.next(budget)
        for (index, value) in writes.enumerated() {
            try await remote.submit(write.command(Data([UInt8(index + 1)]), value, deadline: 10_000))
            _ = try await adapter.next(budget)
        }
        return (remote, adapter)
    }

    // Bug: a payload capture exports the Hello credential, or claims a grade its evidence does not establish.
    // Oracle: the credential literal; the image Observable.swift folded from the same pulls; the grade table of
    // DESIGN.md Step 4.
    let whole = TapRecorder(scope: "law", capture: .payload)
    let (first, firstAdapter) = try await traffic(whole, writes: [9])
    let recording = whole.recording()
    // This Place binds the credential bytes as the caller's subject, so the Welcome and the principal
    // legitimately carry them. Decode every exported step instead: no Hello and no completed credential
    // request may still hold a credential.
    let exported = try JSONDecoder().decode(TapRecording.self, from: JSONEncoder().encode(recording))
    for entry in exported.entries {
        if let text = entry.payloadInput, case let .completed(_, .credential(value)) = try StepInputCodec.decode(unhex(text)) {
            try require(value == nil, "the recording exported a completed credential")
        }
        for effect in try entry.payloadOutput.map({ try StepOutputCodec.decode(unhex($0)).effects }) ?? [] {
            if case let .send(.hello(credential, _, _, _)) = effect.request {
                try require(credential == nil, "the recording exported the Hello credential")
            }
        }
    }
    try require(Set(recording.redactions.map(\.field)) == ["Hello.credential", "Completed.Credential"],
                "the recording did not name both credential redactions")
    guard case let .complete(projection) = tapReplay(recording) else { throw LawFailure("a whole capture did not replay") }
    try require(projection.images[90] == adapterImage(firstAdapter, 90) && projection.images[90] != nil,
                "the replayed projection differs from the published image")
    try require(projection.pending.isEmpty, "the replayed projection kept a settled intent")
    try require(whole.exportRepro().grade == 1 && whole.exportRepro().world == nil, "a capture alone is grade 1")
    try require(whole.exportRepro(world: world).grade == 2, "a fixture, driver and verdict establish grade 2")
    try require(whole.exportRepro(world: TapWorldEvidence(fixture: "", driver: "driver.seed", verdict: "Pass",
                                                          concurrentWritersRecorded: false)).grade == 1,
                "a scenario without its Store fixture was exported as grade 2")
    try require(whole.exportRepro(serving: TapServingEvidence(tape: "tape:1", verdict: "Match")).grade == 3,
                "a sealed tape and its verdict establish grade 3")
    try require(whole.exportRepro(serving: TapServingEvidence(tape: "tape:1", verdict: "")).grade == 1,
                "a tape without its replay verdict was exported as grade 3")
    print("PASS tap_recording_redacts_and_grades")

    // Bug: Observe leaks a private entry or field, hands out the credential, raises the capture level,
    // or changes the session. Oracle: the denial table of DESIGN.md Step 4.
    let granted = whole.observe(entries: [event.query.want], fields: [.state, .timeline, .pending, .images])
    let stranger = whole.observe(entries: [], fields: [.state, .images])
    let commands = { whole.recording().entries.map(\.input).filter { $0.hasPrefix("host.") } }
    let before = commands()
    try require(Observe.tools == ["read"], "Observe lists a tool besides read")
    try require(granted.read(.credential) == .denied(.credential), "Observe read the credential")
    try require(granted.read(.storage) == .denied(.storageArguments), "Observe read storage arguments")
    try require(granted.read(.recording) == .denied(.privateField), "Observe read the whole recording")
    try require(granted.read(.capture(.payload)) == .denied(.captureEscalation), "Observe raised the capture level")
    try require(granted.read(.command("call")) == .denied(.mutation), "Observe accepted a command")
    try require(granted.read(.pending(arguments: true)) == .denied(.privateField), "Observe read ungranted arguments")
    try require(stranger.read(.image(handle: 90)) == .denied(.privateEntry), "Observe read an ungranted entry")
    try require(stranger.read(.timeline(after: -1)) == .denied(.privateField), "Observe read an ungranted field")
    try require(granted.read(.image(handle: 90))
                    == .ok(.image(version: firstAdapter.publication.images[90]?.version, adapterImage(firstAdapter, 90))),
                "a granted read differs from the published image")
    try require(commands() == before, "an Observe read submitted a command")
    await first.close()
    print("PASS tap_observe_denies")

    // Bug: a bounded ring drops steps silently, or a metadata capture keeps payload bytes.
    // Oracle: sequences are 0..<next and a ring of four keeps the last four.
    let small = TapRecorder(scope: "law", capture: .metadata, ring: 4)
    let (second, _) = try await traffic(small, writes: [11, 12])
    let bounded = small.recording()
    try require(bounded.entries.map(\.sequence) == Array(bounded.next - 4 ..< bounded.next), "the ring kept the wrong steps")
    try require(bounded.lost == [TapRange(from: 0, to: bounded.next - 5, reason: "Evicted")],
                "the recording did not name its evicted range")
    try require(bounded.entries.allSatisfy { $0.payloadInput == nil && $0.payloadOutput == nil } && bounded.checkpoint == nil,
                "a metadata capture kept payload bytes")
    guard case let .partial(holes, _) = tapReplay(bounded), holes.contains(where: { $0.reason == "CaptureLevel" }) else {
        throw LawFailure("a metadata capture replayed as a whole projection")
    }
    try require(small.exportRepro(world: world).grade == 0, "a partial timeline was exported above grade 0")
    try require(small.observe(entries: [event.query.want], fields: [.images]).read(.image(handle: 90))
                    == .denied(.captureEscalation), "Observe read payload from a metadata capture")
    await second.close()

    // A payload ring that overflows folds evicted steps into its checkpoint, so the projection stays whole.
    let ring = TapRecorder(scope: "law", capture: .payload, ring: 4)
    let (third, thirdAdapter) = try await traffic(ring, writes: [13, 14, 15])
    let wrapped = ring.recording()
    try require(wrapped.checkpointSequence == wrapped.next - 4 && wrapped.lost.isEmpty, "the payload ring lost steps")
    guard case let .complete(folded) = tapReplay(wrapped) else { throw LawFailure("an overflowed payload ring did not replay") }
    try require(folded.images[90] == adapterImage(thirdAdapter, 90) && folded.images[90] != nil,
                "ring overflow changed the replayed projection")
    await third.close()
    print("PASS tap_metadata_ring_names_its_holes")
}
#endif
