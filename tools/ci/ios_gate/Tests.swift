import CryptoKit
import Foundation
import XCTest
import SimGateCore
@testable import SimGate

let fixtureCredential = Data(repeating: 0x42, count: 16)
let baseGrants = "Clock\nRandom\nTasks\nStderr\nNet=Connect 127.0.0.1/32 1-1"

func withRuntime<Value>(_ grants: String = baseGrants,
                        _ body: (Runtime) async throws -> Value) async throws -> Value {
    let runtime = try Runtime.start(grants: grants)
    let result: Value
    do {
        result = try await body(runtime)
    } catch {
        try await runtime.stop()
        throw error
    }
    try await runtime.stop()
    return result
}

final class RuntimeTests: XCTestCase {
    func testProjection() throws {
        let resource = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "projection", withExtension: "json"))
        let shipped = try Data(contentsOf: resource)
        XCTAssertEqual(Data(SHA256.hash(data: shipped)), manifest_fp)
        let bytes = hirsel_embed_v1_manifest()
        let rawManifest = try XCTUnwrap(bytes.ptr)
        var linkedFingerprint = [UInt8](repeating: 0, count: 32)
        XCTAssertEqual(hirsel_embed_harness_manifest_fp(rawManifest, bytes.len, &linkedFingerprint), 0)
        XCTAssertEqual(Data(linkedFingerprint), manifest_fp)
        let manifest = Data(bytes: rawManifest, count: bytes.len)
        var linked = try XCTUnwrap(JSONSerialization.jsonObject(with: manifest) as? [String: Any])
        XCTAssertNotNil(linked.removeValue(forKey: "launch"))
        let entries = try XCTUnwrap(linked["entries"] as? [[String: Any]])
        linked["entries"] = entries.map { $0.filter { $0.key != "revision" } }
        let expected = try JSONSerialization.jsonObject(with: shipped) as? NSDictionary
        XCTAssertEqual(linked as NSDictionary, expected)
    }

    func testPlaceCapacity() {
        var settings = EmbedSettings()
        settings.client_bytes = 270_349
        XCTAssertThrowsError(try Runtime.start(grants: baseGrants, settings: settings)) {
            XCTAssertEqual($0 as? EmbedError, .setting("host.embed.client_bytes: supplied 270349, require 262144 + 14 + 8192 = 270350 bytes"))
        }
        settings.client_bytes = 270_350
        settings.start_timeout_ms = 0
        XCTAssertThrowsError(try Runtime.start(grants: baseGrants, settings: settings)) {
            XCTAssertEqual($0 as? EmbedError, .setting("host.embed.start_timeout_ms: must be positive"))
        }
        settings.start_timeout_ms = 1
        settings.changes_buffer = -1
        XCTAssertThrowsError(try Runtime.start(grants: baseGrants, settings: settings)) {
            XCTAssertEqual($0 as? EmbedError, .setting("host.embed.changes_buffer: must be nonnegative"))
        }
        XCTAssertThrowsError(try Runtime.start(grants: baseGrants, nPlace: 1)) {
            guard case EmbedError.status(let status, let reason) = $0 else {
                return XCTFail("Expected place registration refusal, got \($0)")
            }
            XCTAssertEqual(status, HIRSEL_REFUSED.rawValue)
            XCTAssertTrue(reason?.hasPrefix("PlaceCapacity(Room { requested: ") == true, reason ?? "missing reason")
        }
    }

    func testCallAndTwoSubscriptionChanges() async throws {
        try await withRuntime { runtime in
            let session = try runtime.open(credential: fixtureCredential)
            let answer = try await session.api.call.main.answer(35, deadline: 5_000)
            XCTAssertEqual(answer, .returned(42))

            let initial = try await session.api.call.main.write(512, deadline: 5_000)
            XCTAssertEqual(initial, .returned(512))
            let subscription = session.api.subscribe.main.rows(HirselUnit())
            var updates = subscription.makeAsyncIterator()
            let first = try await updates.next()
            XCTAssertNotNil(first)
            for (value, bytes) in [(UInt64(513), Data([1, 2, 0, 0, 0, 0, 0, 0])),
                                   (UInt64(514), Data([2, 2, 0, 0, 0, 0, 0, 0]))] {
                let written = try await session.api.call.main.write(value, deadline: 5_000)
                XCTAssertEqual(written, .returned(value))
                let event = try await updates.next()
                let change = try XCTUnwrap(event)
                XCTAssertEqual(change.rows.count, 1)
                XCTAssertEqual(change.rows.first?.new, bytes)
            }
            try await session.close()
        }
    }

    func testRoomPlayoutCorpus() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "client-room-playout", withExtension: "json"))
        let traces = try JSONDecoder().decode([PlayoutCase].self, from: Data(contentsOf: url))
        for test in traces {
            let buffer = EmbedRoomPlayback()
            try buffer.configure(rate: test.rate, minDelayUs: test.minDelayUs) { UInt32($0[0]) }
            func peers(joined: [Peer] = [], states: [PeerState] = [], left: [UInt64] = []) -> RoomEvent {
                .peers(PeersChange(incarnation: Data(repeating: 1, count: 16), revision: 1,
                                   renewed: !joined.isEmpty, me: 1, joined: joined, states: states, left: left))
            }
            try buffer.apply(peers(joined: [Peer(peer: 1, caller: Data(), state: nil)]), arrivalUs: 0)
            try test.replay(arrive: { tick, us in
                try buffer.apply(peers(states: [PeerState(peer: 1, state: Data([tick, 255 - tick]))]), arrivalUs: us)
            }, sample: { now in
                buffer.sample(1, nowUs: now).map { ($0.before, $0.after, $0.fraction) }
            }, depart: {
                try buffer.apply(peers(left: [1]), arrivalUs: 0)
            })
        }
    }

    func testRoomSetSendAndLeave() async throws {
        try await withRuntime { runtime in
            let a = try runtime.open(credential: fixtureCredential)
            let b = try runtime.open(credential: fixtureCredential)
            let roomA = try a.api.room.main.room(HirselUnit())
            var aEvents = roomA.events.makeAsyncIterator()
            guard case .peers(let selfA)? = try await nextLiveEvent(&aEvents) else {
                return XCTFail("Expected A to join")
            }
            let roomB = try b.api.room.main.room(HirselUnit())
            var bEvents = roomB.events.makeAsyncIterator()
            guard case .peers(let selfB)? = try await nextLiveEvent(&bEvents) else {
                return XCTFail("Expected B to join")
            }
            XCTAssertNotEqual(selfA.me, selfB.me)
            let joined = try await nextLiveEvent(&aEvents)
            guard case .peers(let join)? = joined else { return XCTFail("Expected B to join A") }
            XCTAssertEqual(join.joined.map(\.peer), [try XCTUnwrap(selfB.me)])

            let c = try runtime.open(credential: fixtureCredential)
            let fullRoom = try c.api.room.main.room(HirselUnit())
            var fullEvents = fullRoom.events.makeAsyncIterator()
            let first = try await nextLiveEvent(&fullEvents)
            XCTAssertEqual(first, .full(.roomSeats))
            try await c.close()

            try roomB.set(513)
            guard case .peers(let set)? = try await nextLiveEvent(&aEvents) else {
                return XCTFail("Expected B's state on A")
            }
            XCTAssertEqual(set.states, [PeerState(peer: try XCTUnwrap(selfB.me),
                                                 state: Data([1, 2, 0, 0, 0, 0, 0, 0]))])
            try roomB.send(514, to: selfA.me)
            try roomB.leave()
            guard case .message(let message)? = try await nextLiveEvent(&aEvents) else {
                return XCTFail("Expected B's direct message on A")
            }
            XCTAssertEqual(message.from, selfB.me)
            XCTAssertEqual(message.message, Data([2, 2, 0, 0, 0, 0, 0, 0]))
            XCTAssertTrue(message.direct)
            guard case .peers(let left)? = try await nextLiveEvent(&aEvents) else {
                return XCTFail("Expected B to leave A")
            }
            XCTAssertEqual(left.left, [try XCTUnwrap(selfB.me)])
            try roomA.leave()
            try await a.close()
            try await b.close()
        }
    }

    private func nextLiveEvent(_ events: inout AsyncThrowingStream<RoomEvent, Error>.Iterator) async throws -> RoomEvent? {
        // Live and Batch frames can deliver peer and admission events in either order.
        while let event = try await events.next() {
            if case .admission = event { continue }
            if case .ended(.server(let raw)) = event {
                XCTFail("Room ended with \(try WireOutcomeCodec.decode(raw))")
            }
            return event
        }
        return nil
    }

    func testStopThenStart() async throws {
        let old = try await withRuntime { runtime in
            let session = try runtime.open(credential: fixtureCredential)
            let result = try await session.api.call.main.answer(0, deadline: 5_000)
            XCTAssertEqual(result, .returned(7))
            return session
        }
        try await withRuntime { runtime in
            XCTAssertEqual(hirsel_embed_v1_call(old.handle, 99, 0, hirsel_bytes(), 5_000), HIRSEL_STOPPED)
            let fresh = try runtime.open(credential: fixtureCredential)
            let result = try await fresh.api.call.main.answer(1, deadline: 5_000)
            XCTAssertEqual(result, .returned(8))
            try await fresh.close()
        }
    }

    func testMeasurements() async throws {
        let clock = ContinuousClock()
        let start = clock.now
        try await withRuntime { runtime in
            let session = try runtime.open(credential: fixtureCredential)
            let first = try await session.api.call.main.answer(0, deadline: 5_000)
            let firstTime = start.duration(to: clock.now)
            let memoryAtStart = memory()
            XCTAssertEqual(first, .returned(7))
            var calls: [Duration] = []
            for index in 0..<1000 {
                let beforeCall = clock.now
                let result = try await session.api.call.main.answer(UInt64(index), deadline: 5_000)
                calls.append(beforeCall.duration(to: clock.now))
                XCTAssertEqual(result, .returned(UInt64(index + 7)))
            }
            calls.sort()
            print("HIRSEL_MEASUREMENT p50=\(calls[499]) p99=\(calls[989]) start_to_first=\(firstTime) \(memoryAtStart)")
            try await session.close()
        }
        let runtime = try Runtime.start(grants: baseGrants)
        let beforeStop = clock.now
        try await runtime.stop()
        try await withRuntime { _ in
            print("HIRSEL_MEASUREMENT stop_then_start=\(beforeStop.duration(to: clock.now))")
        }
    }

    func testWorkerAndFiberCounts() async throws {
        hirsel_embed_harness_measure_fibers(1)
        defer { hirsel_embed_harness_measure_fibers(0) }
        try await withRuntime { _ in
            let workerCount = hirsel_gate_workers()
            let workers = workerCount == UInt32.max ? "unavailable" : String(workerCount)
            print("HIRSEL_MEASUREMENT worker_threads=\(workers) live_fibers=\(hirsel_embed_harness_live_fibers())")
        }
    }

    private func memory() -> String {
        let memory = hirsel_gate_memory_sample()
        guard memory.status == 0 else { return "task_info_error=\(memory.status)" }
        return "resident_bytes=\(memory.resident) virtual_bytes=\(memory.virtual_size)"
    }
}
