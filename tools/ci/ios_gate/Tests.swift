import CryptoKit
import Foundation
import XCTest
import HirselCore
import HirselLive
import SimGateCore
@testable import SimGate

let fixtureCredential = Data(repeating: 0x42, count: 16)
let baseGrants = "Clock\nRandom\nTelemetry\nTasks\nStderr\nNet=Connect 127.0.0.1/32 1-1"

func withRuntime<Value>(_ grants: String = baseGrants,
                        _ body: (EmbeddedPlace) async throws -> Value) async throws -> Value {
    let runtime = try EmbeddedPlace.start(grants: grants)
    let result: Value
    do {
        result = try await body(runtime)
    } catch {
        do { try runtime.stop() }
        catch let stopError { throw GateFailure("\(error); stop also failed: \(stopError)") }
        throw error
    }
    try runtime.stop()
    return result
}

let pullBudget = Budget(bytes: 1_000_000, work: 10_000)
let openConfig = Open(required: [.sessionMemory, .live], hard: pullBudget, reserve: Budget(bytes: 1024, work: 32))

func open(_ runtime: EmbeddedPlace) async throws -> RemoteSession {
    let session = runtime.session { fixtureCredential }
    try await session.submit(.open(openConfig))
    return session
}

func nextUnit(_ session: RemoteSession) async throws -> Publication {
    guard case let .page(page) = try await session.next(pullBudget) else {
        throw GateFailure("expected a publication")
    }
    await session.release(page.id)
    return page.unit
}

struct GateFailure: Error { let message: String; init(_ message: String) { self.message = message } }

func call<A, R>(_ session: RemoteSession, _ binding: CallBinding<A, R>, _ args: A,
                deadline: UInt32 = 5_000) async throws -> R {
    let intent = Data(UUID().uuidString.utf8)
    try await session.submit(binding.command(intent, args, deadline: deadline))
    let unit = try await nextUnit(session)
    guard case let .batch(batch) = unit,
          let fate = batch.fates.first, fate.intent == intent,
          case let .runner(.returned(bytes), _) = fate.outcome else {
        throw GateFailure("call expected a returned Fate for \(intent), received \(unit)")
    }
    return try binding.result.decode(bytes)
}

final class RuntimeTests: XCTestCase {
    @MainActor func testLocalCorpus() async throws {
        let runtime = try EmbeddedPlace.start(grants: baseGrants)
        defer { _ = try? runtime.stop() }
        try await liveFeature(event: Place.Modules.main.Entries.swift_events, write: Place.Modules.main.Entries.swift_emit) { credential in
            runtime.session { credential }
        }
    }

    func testProjection() throws {
        let resource = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "projection", withExtension: "json"))
        let shipped = try Data(contentsOf: resource)
        XCTAssertEqual(Data(SHA256.hash(data: shipped)), manifest_fp)
        let bytes = hirsel_embed_v4_manifest()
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
        settings.client_bytes = 1
        XCTAssertThrowsError(try EmbeddedPlace.start(grants: baseGrants, settings: settings)) {
            guard case EmbedError.status(let status, let detail) = $0 else { return XCTFail("\($0)") }
            XCTAssertEqual(status, HIRSEL_REFUSED.rawValue)
            XCTAssertEqual(detail, "ClientBytesTooSmall")
        }
        settings = EmbedSettings()
        settings.start_timeout_ms = 0
        XCTAssertThrowsError(try EmbeddedPlace.start(grants: baseGrants, settings: settings)) {
            guard case EmbedError.status(let status, _) = $0 else { return XCTFail("\($0)") }
            XCTAssertEqual(status, HIRSEL_ABI_MISMATCH.rawValue)
        }
        XCTAssertThrowsError(try EmbeddedPlace.start(grants: baseGrants, nPlace: 1)) {
            guard case EmbedError.status(let status, let reason) = $0 else {
                return XCTFail("Expected place registration refusal, got \($0)")
            }
            XCTAssertEqual(status, HIRSEL_REFUSED.rawValue)
            XCTAssertTrue(reason.hasPrefix("PlaceCapacity(Room { requested: "), reason)
        }
    }

    func testCallAndTwoSubscriptionChanges() async throws {
        try await withRuntime { runtime in
            let session = try await open(runtime)
            let answer = try await call(session, Place.Modules.main.Entries.answer, 35)
            XCTAssertEqual(answer, 42)
            let initial = try await call(session, Place.Modules.main.Entries.write, 512)
            XCTAssertEqual(initial, .ok(512))
            try await session.submit(Place.Modules.main.Entries.rows.command(42, HirselUnit()))
            guard case let .batch(image) = try await nextUnit(session),
                  case .complete(42, _, _, _)? = image.groups.first else { return XCTFail("missing initial rows") }
            for value: UInt64 in [513, 514] {
                let intent = Data([UInt8(truncatingIfNeeded: value)])
                try await session.submit(Place.Modules.main.Entries.write.command(intent, value, deadline: 5_000))
                guard case let .batch(batch) = try await nextUnit(session),
                      case let .delta(42, _, rows, _, _)? = batch.groups.first,
                      let fate = batch.fates.first, fate.intent == intent,
                      case let .runner(.returned(bytes), _) = fate.outcome else {
                    return XCTFail("write did not publish its rows and fate")
                }
                XCTAssertEqual(try Place.Modules.main.Entries.write.result.decode(bytes), .ok(value))
                XCTAssertEqual(rows.count, 1)
                XCTAssertEqual(rows.first?.value, try HirselCodec(UInt64.self).encode(value))
            }
            await session.close()
        }
    }

    func testRoomPlayoutCorpus() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "client-room-playout", withExtension: "json"))
        try roomPlayout(JSONDecoder().decode([PlayoutCase].self, from: Data(contentsOf: url)))
    }

    @MainActor func testRoomSetSendAndLeave() async throws {
        let runtime = try EmbeddedPlace.start(grants: baseGrants)
        defer { _ = try? runtime.stop() }
        try await roomFeature(Place.Modules.main.Entries.room) { try await open(runtime) }
    }

    func testStopThenStart() async throws {
        let old = try await withRuntime { runtime in
            var handle = hirsel_session(), maximum: UInt64 = 0
            XCTAssertEqual(hirsel_embed_v4_dial(runtime.handle, hirsel_bytes(), &maximum, &handle), HIRSEL_OK)
            return handle
        }
        try await withRuntime { runtime in
            XCTAssertEqual(hirsel_embed_v4_send(old, hirsel_bytes()), HIRSEL_STOPPED)
            let fresh = try await open(runtime)
            let result = try await call(fresh, Place.Modules.main.Entries.answer, 1)
            XCTAssertEqual(result, 8)
            await fresh.close()
        }
    }

    func testMeasurements() async throws {
        let clock = ContinuousClock()
        let start = clock.now
        try await withRuntime { runtime in
            let session = try await open(runtime)
            let first = try await call(session, Place.Modules.main.Entries.answer, 0, deadline: 5_000)
            let firstTime = start.duration(to: clock.now)
            let memoryAtStart = memory()
            XCTAssertEqual(first, 7)
            var calls: [Duration] = []
            for index in 0..<1000 {
                let beforeCall = clock.now
                let result = try await call(session, Place.Modules.main.Entries.answer, UInt64(index), deadline: 5_000)
                calls.append(beforeCall.duration(to: clock.now))
                XCTAssertEqual(result, UInt64(index + 7))
            }
            calls.sort()
            print("HIRSEL_MEASUREMENT p50=\(calls[499]) p99=\(calls[989]) start_to_first=\(firstTime) \(memoryAtStart)")
            await session.close()
        }
        let runtime = try EmbeddedPlace.start(grants: baseGrants)
        let beforeStop = clock.now
        try runtime.stop()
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
