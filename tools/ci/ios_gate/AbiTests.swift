import Dispatch
import Foundation
import HirselCore
import os
import SimGateCore
@testable import SimGate
import XCTest

private func pipeHello() throws -> Data {
    try FrameCodec.encode(.hello([],
        WindowWant(calls: 1, byte_count: 131_072, head_bytes: 0), nil))
}

private struct PipeHandle: @unchecked Sendable {
    let raw: hirsel_session

    func wait(_ interest: UInt32, after: UInt64, milliseconds: UInt32)
        -> (status: hirsel_status, sequence: UInt64, ready: UInt32) {
        var sequence: UInt64 = 0
        var ready: UInt32 = 0
        let status = hirsel_embed_v3_wait(raw, interest, after, milliseconds, &sequence, &ready)
        return (status, sequence, ready)
    }

    func ready(_ interest: UInt32) throws -> UInt64 {
        var sequence: UInt64 = 0
        repeat {
            let observation = wait(interest, after: sequence, milliseconds: 5_000)
            guard observation.status == HIRSEL_OK else {
                throw GateFailure("wait for \(interest) returned \(observation.status)")
            }
            if observation.ready & interest != 0 { return observation.sequence }
            sequence = observation.sequence
        } while true
    }

    func receive(_ data: inout Data) -> (hirsel_status, Int) {
        data.withUnsafeMutableBytes { (bytes: UnsafeMutableRawBufferPointer) in
            var buffer = hirsel_buffer(ptr: bytes.bindMemory(to: UInt8.self).baseAddress,
                                       cap: bytes.count, len: 0)
            let status = hirsel_embed_v3_recv(raw, &buffer)
            return (status, buffer.len)
        }
    }

    func send(_ data: Data) throws {
        let status = data.withUnsafeBytes { (bytes: UnsafeRawBufferPointer) in
            hirsel_embed_v3_send(raw, hirsel_bytes(ptr: bytes.bindMemory(to: UInt8.self).baseAddress,
                                                  len: bytes.count))
        }
        guard status == HIRSEL_OK else { throw GateFailure("send returned \(status)") }
    }

    func stageWelcome() throws {
        try send(pipeHello())
        _ = try ready(UInt32(HIRSEL_READY_RECV))
    }
}

final class AbiTests: XCTestCase {
    private func dial(_ runtime: EmbeddedPlace, token: Data = fixtureCredential) throws -> PipeHandle {
        var session = hirsel_session()
        var maximum: UInt64 = 0
        let status = token.withUnsafeBytes { raw in
            hirsel_embed_v3_dial(runtime.handle,
                                 hirsel_bytes(ptr: raw.bindMemory(to: UInt8.self).baseAddress, len: raw.count),
                                 &maximum, &session)
        }
        guard status == HIRSEL_OK else { throw GateFailure("dial returned \(status)") }
        let pipe = PipeHandle(raw: session)
        _ = try pipe.ready(UInt32(HIRSEL_READY_OPEN))
        return pipe
    }

    private func takeWelcome(_ pipe: PipeHandle, count: Int) throws -> Data {
        var data = Data(count: count)
        let (status, used) = pipe.receive(&data)
        guard status == HIRSEL_OK else { throw GateFailure("receive Welcome returned \(status)") }
        data.count = used
        guard case .welcome = try FrameCodec.decode(data) else {
            throw GateFailure("expected a complete Welcome frame")
        }
        return data
    }

    func testWelcomeTarget() async throws {
        try await withRuntime { runtime in
            let session = try await open(runtime)
            // The kernel validates the Welcome against this slice before placing a call.
            let answer = try await call(session, Place.Modules.main.Entries.answer, 0)
            XCTAssertEqual(answer, 7)
            #if targetEnvironment(simulator)
            XCTAssertEqual(placeConfiguration.target, "aarch64-apple-ios-sim")
            #else
            XCTAssertEqual(placeConfiguration.target, "aarch64-apple-darwin")
            #endif
            await session.close()
        }
    }

    func testHostClose() async throws {
        try await withRuntime { runtime in
            var session = hirsel_session(), maximum: UInt64 = 0
            XCTAssertEqual(hirsel_embed_v3_dial(runtime.handle, hirsel_bytes(), &maximum, &session), HIRSEL_OK)
            XCTAssertGreaterThan(maximum, 0)
            XCTAssertEqual(hirsel_embed_v3_hangup(session), HIRSEL_OK)
            XCTAssertEqual(hirsel_embed_v3_hangup(session), HIRSEL_STOPPED)
        }
    }

    // 2.7.1: wait must be level-triggered by sequence. A frame staged after the empty
    // receive but before wait registers must wake it at once, not after the timeout.
    // The host forces that gap: a zero-interest, zero-timeout wait only reads the sequence,
    // and the blocking wait starts after it has seen the frame staged.
    func testPipe01StagedBeforeWaitRegistersWakesAtOnce() throws {
        let runtime = try EmbeddedPlace.start(grants: baseGrants)
        defer { _ = try? runtime.stop() }
        let hello = try pipeHello()
        // Each iteration takes the edge deterministically, so 1,000 sessions suffice where
        // an unforced race would need about 10^5 attempts.
        for iteration in 0..<1_000 {
            // This Place has session hooks. Runner refills their admission bucket every
            // 15.625 ms, so pace new dials before starting the wait law.
            if iteration > 0 { Thread.sleep(forTimeInterval: 0.016) }
            let pipe = try dial(runtime)
            var empty = Data(count: 8)
            XCTAssertEqual(pipe.receive(&empty).0, HIRSEL_AGAIN)
            let before = pipe.wait(0, after: 0, milliseconds: 0).sequence
            try pipe.send(hello)
            var seen = before
            let deadline = ContinuousClock.now + .seconds(10)
            while ContinuousClock.now < deadline {
                let peek = pipe.wait(0, after: seen, milliseconds: 0)
                if peek.ready & UInt32(HIRSEL_READY_RECV) != 0 { break }
                guard peek.status == HIRSEL_OK || peek.status == HIRSEL_TIMEOUT else {
                    throw GateFailure("iteration \(iteration): peek returned \(peek.status)")
                }
                seen = peek.sequence
            }
            guard ContinuousClock.now < deadline else {
                throw GateFailure("iteration \(iteration): Welcome was never staged")
            }
            let start = ContinuousClock.now
            let woke = pipe.wait(UInt32(HIRSEL_READY_RECV), after: before, milliseconds: 30_000)
            let elapsed = start.duration(to: .now)
            guard woke.status == HIRSEL_OK, woke.ready & UInt32(HIRSEL_READY_RECV) != 0,
                  woke.sequence > before, elapsed < .seconds(1) else {
                return XCTFail("iteration \(iteration): wait after staging returned \(woke) in \(elapsed)")
            }
            XCTAssertEqual(hirsel_embed_v3_hangup(pipe.raw), HIRSEL_OK)
        }
    }

    // 2.7.2: a parked waiter must release generation admission so stop can drain.
    func testPipe02StopWithParkedWaiters() throws {
        let runtime = try EmbeddedPlace.start(grants: baseGrants)
        defer { _ = try? runtime.stop() }
        let pipe = try dial(runtime)
        let sequence = try pipe.ready(UInt32(HIRSEL_READY_OPEN))
        let entered = DispatchSemaphore(value: 0)
        let results = OSAllocatedUnfairLock(initialState: [hirsel_status]())
        let threads = DispatchGroup()
        for _ in 0..<4 {
            DispatchQueue.global().async(group: threads) {
                entered.signal()
                let observation = pipe.wait(UInt32(HIRSEL_READY_END), after: sequence, milliseconds: 30_000)
                results.withLock { $0.append(observation.status) }
            }
        }
        for _ in 0..<4 { XCTAssertEqual(entered.wait(timeout: .now() + 5), .success) }
        XCTAssertEqual(threads.wait(timeout: .now() + .milliseconds(50)), .timedOut)
        let start = ContinuousClock.now
        try runtime.stop()
        XCTAssertLessThan(start.duration(to: .now), .seconds(5))
        XCTAssertEqual(threads.wait(timeout: .now() + 5), .success)
        let statuses = results.withLock { $0 }
        XCTAssertEqual(statuses.count, 4)
        XCTAssertTrue(statuses.allSatisfy { $0 == HIRSEL_ENDED || $0 == HIRSEL_STOPPED }, "\(statuses)")
        XCTAssertTrue(statuses.contains(HIRSEL_ENDED), "no wait entered before stop revoked admission")
    }

    // 2.7.3: hangup racing a receive may never publish a torn frame.
    func testPipe03HangupAgainstReceive() async throws {
        try await withRuntime { runtime in
            let pipe = try dial(runtime)
            try pipe.stageWelcome()
            let entered = DispatchSemaphore(value: 0)
            let race = DispatchSemaphore(value: 0)
            let done = DispatchGroup()
            let copied = OSAllocatedUnfairLock(initialState: Optional<(hirsel_status, Int, Data)>.none)
            DispatchQueue.global().async(group: done) {
                var data = Data(repeating: 0xa5, count: 131_072)
                entered.signal()
                race.wait()
                let (status, count) = pipe.receive(&data)
                let result = (status, count, data)
                copied.withLock { $0 = result }
            }
            XCTAssertEqual(entered.wait(timeout: .now() + 5), .success)
            race.signal()
            XCTAssertEqual(hirsel_embed_v3_hangup(pipe.raw), HIRSEL_OK)
            XCTAssertEqual(done.wait(timeout: .now() + 5), .success)
            let (status, count, data) = try XCTUnwrap(copied.withLock { $0 })
            if status == HIRSEL_OK {
                guard case .welcome = try FrameCodec.decode(data.prefix(count)) else {
                    return XCTFail("receive returned a torn or wrong frame")
                }
            } else if status == HIRSEL_ENDED {
                expectEnd(status, data.prefix(count), cause: HIRSEL_END_HANGUP.rawValue)
            } else { // The receive raced admission and saw the revoked handle.
                XCTAssertEqual(status, HIRSEL_STOPPED)
                XCTAssertEqual(count, 0)
                XCTAssertEqual(data, Data(repeating: 0xa5, count: data.count))
            }
            var bytes = Data(repeating: 0xa5, count: 8)
            let (stale, used) = pipe.receive(&bytes)
            XCTAssertEqual(stale, HIRSEL_STOPPED)
            XCTAssertEqual(used, 0)
            XCTAssertEqual(bytes, Data(repeating: 0xa5, count: 8))
        }
    }

    private func expectEnd(_ status: hirsel_status, _ bytes: Data, cause: UInt32,
                           file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertEqual(status, HIRSEL_ENDED, file: file, line: line)
        XCTAssertEqual(bytes, Data([UInt8(cause), 0, 0, 0, 232, 3, 0, 0]), file: file, line: line)
    }

    // 2.7.4: a short copy must neither modify its output nor dequeue its head.
    func testPipe04UndersizedReceiveRetainsHead() async throws {
        try await withRuntime { runtime in
            let pipe = try dial(runtime)
            try pipe.stageWelcome()
            var short = Data([0xa5])
            let (status, count) = pipe.receive(&short)
            XCTAssertEqual(status, HIRSEL_TOO_SMALL)
            XCTAssertEqual(short, Data([0xa5]))
            XCTAssertGreaterThan(count, short.count)
            var shorter = Data()
            let (again, sameCount) = pipe.receive(&shorter)
            XCTAssertEqual(again, HIRSEL_TOO_SMALL)
            XCTAssertEqual(sameCount, count)
            let welcome = try takeWelcome(pipe, count: count)
            XCTAssertEqual(welcome.count, count)
            var next = Data()
            XCTAssertEqual(pipe.receive(&next).0, HIRSEL_AGAIN)
        }
    }

    // 2.7.5: fresh generations must be immune to every call through a stale handle.
    func testPipe05StaleHandlesAfterRestart() async throws {
        let (oldRuntime, oldPipe) = try await withRuntime { runtime in
            (runtime.handle, try dial(runtime))
        }
        try await withRuntime { runtime in
            var new = hirsel_session()
            var maximum: UInt64 = 0
            var stop = hirsel_buffer()
            var data = Data()
            XCTAssertEqual(hirsel_embed_v3_dial(oldRuntime, hirsel_bytes(), &maximum, &new), HIRSEL_STOPPED)
            XCTAssertEqual(hirsel_embed_v3_stop(oldRuntime, &stop), HIRSEL_STOPPED)
            XCTAssertEqual(hirsel_embed_v3_hangup(oldPipe.raw), HIRSEL_STOPPED)
            XCTAssertEqual(hirsel_embed_v3_send(oldPipe.raw, hirsel_bytes()), HIRSEL_STOPPED)
            XCTAssertEqual(oldPipe.receive(&data).0, HIRSEL_STOPPED)
            XCTAssertEqual(oldPipe.wait(UInt32(HIRSEL_READY_RECV), after: 0, milliseconds: 0).status,
                           HIRSEL_STOPPED)
            let fresh = try dial(runtime)
            try fresh.stageWelcome()
            _ = try takeWelcome(fresh, count: 131_072)
        }
    }

    // 2.7.8 and 2.6 edge 7: the terminal record carries the Place's exact Close code;
    // a Close frame that precedes the peer drop is never reported as 1006.
    func testPipe08CloseCausesKeepPeerCode() throws {
        let runtime = try EmbeddedPlace.start(grants: baseGrants)
        defer { _ = try? runtime.stop() }
        let cases: [(String, Data, Data, Set<UInt32>)] = [
            ("connect refusal", Data("deny".utf8), try pipeHello(), [4403]),
            ("malformed Hello", fixtureCredential, Data([0xff, 0xff, 0xff, 0xff]), [1002, 1007, 1008]),
        ]
        for (name, token, frame, codes) in cases {
            let pipe = try dial(runtime, token: token)
            try pipe.send(frame)
            var after: UInt64 = 0
            while true {
                let end = pipe.wait(UInt32(HIRSEL_READY_END), after: after, milliseconds: 5_000)
                if end.status == HIRSEL_ENDED { break }
                guard end.status == HIRSEL_OK else { throw GateFailure("\(name): wait returned \(end)") }
                after = end.sequence
            }
            var record = Data(repeating: 0xa5, count: 64)
            let (status, count) = pipe.receive(&record)
            XCTAssertEqual(status, HIRSEL_ENDED, name)
            XCTAssertGreaterThanOrEqual(count, 8, name)
            guard count >= 8 else { continue }
            let cause = record.withUnsafeBytes { UInt32(littleEndian: $0.loadUnaligned(as: UInt32.self)) }
            let code = record.withUnsafeBytes {
                UInt32(littleEndian: $0.loadUnaligned(fromByteOffset: 4, as: UInt32.self))
            }
            XCTAssertEqual(cause, HIRSEL_END_PEER.rawValue, name)
            XCTAssertTrue(codes.contains(code), "\(name): Close code \(code), expected \(codes)")
            XCTAssertEqual(hirsel_embed_v3_hangup(pipe.raw), HIRSEL_OK)
        }
    }

    // 2.7.9: a full receive slot must never prevent hangup or stop waking a waiter.
    func testPipe09TerminalProgressAtCapacity() throws {
        for hangup in [true, false] {
            let runtime = try EmbeddedPlace.start(grants: baseGrants)
            defer { _ = try? runtime.stop() }
            let pipe = try dial(runtime)
            try pipe.stageWelcome()
            let staged = try pipe.ready(UInt32(HIRSEL_READY_RECV))
            let results = OSAllocatedUnfairLock(initialState: Optional<(hirsel_status, UInt32)>.none)
            let entered = DispatchSemaphore(value: 0)
            let done = DispatchGroup()
            DispatchQueue.global().async(group: done) {
                entered.signal()
                let wake = pipe.wait(UInt32(HIRSEL_READY_END), after: staged, milliseconds: 30_000)
                results.withLock { $0 = (wake.status, wake.ready) }
            }
            XCTAssertEqual(entered.wait(timeout: .now() + 5), .success)
            XCTAssertEqual(done.wait(timeout: .now() + .milliseconds(50)), .timedOut)
            if hangup {
                XCTAssertEqual(hirsel_embed_v3_hangup(pipe.raw), HIRSEL_OK)
            } else {
                try runtime.stop()
            }
            XCTAssertEqual(done.wait(timeout: .now() + 5), .success)
            let (status, ready) = try XCTUnwrap(results.withLock { $0 })
            XCTAssertEqual(status, HIRSEL_ENDED)
            XCTAssertEqual(ready & UInt32(HIRSEL_READY_RECV | HIRSEL_READY_END), UInt32(HIRSEL_READY_END))
        }
    }

    // 2.7.10: suspension must neither lose a staged frame nor stretch a parked wait. EMB-4
    // waits are relative monotonic, so time spent stopped counts: a 3 s waiter parked across
    // a 6 s SIGSTOP from test.py returns TIMEOUT at once on resume, not 3 s later.
    func testPipe10SuspendedHostKeepsFrameAndCountsTimeout() throws {
        guard let directory = ProcessInfo.processInfo.environment["HIRSEL_SUSPEND_DIR"] else {
            throw GateFailure("HIRSEL_SUSPEND_DIR is unset; test.py suspends this process")
        }
        let folder = URL(fileURLWithPath: directory, isDirectory: true)
        let resumed = folder.appendingPathComponent("resumed")
        try? FileManager.default.removeItem(at: resumed)
        let runtime = try EmbeddedPlace.start(grants: baseGrants)
        defer { _ = try? runtime.stop() }
        let pipe = try dial(runtime)
        try pipe.stageWelcome()
        let staged = try pipe.ready(UInt32(HIRSEL_READY_RECV))
        let results = OSAllocatedUnfairLock(initialState: Optional<(hirsel_status, UInt32)>.none)
        let entered = DispatchSemaphore(value: 0)
        let done = DispatchGroup()
        DispatchQueue.global().async(group: done) {
            entered.signal()
            let wake = pipe.wait(UInt32(HIRSEL_READY_END), after: staged, milliseconds: 3_000)
            results.withLock { $0 = (wake.status, wake.ready) }
        }
        XCTAssertEqual(entered.wait(timeout: .now() + 5), .success)
        XCTAssertEqual(done.wait(timeout: .now() + .milliseconds(50)), .timedOut)
        try Data("\(getpid())\n".utf8).write(to: folder.appendingPathComponent("request"), options: .atomic)
        let deadline = ContinuousClock.now + .seconds(60)
        while !FileManager.default.fileExists(atPath: resumed.path) {
            guard ContinuousClock.now < deadline else { throw GateFailure("test.py never resumed the host") }
            Thread.sleep(forTimeInterval: 0.01)
        }
        XCTAssertEqual(done.wait(timeout: .now() + 1), .success, "parked wait did not count suspended time")
        let (status, ready) = try XCTUnwrap(results.withLock { $0 })
        XCTAssertEqual(status, HIRSEL_TIMEOUT)
        XCTAssertEqual(ready & UInt32(HIRSEL_READY_RECV | HIRSEL_READY_END), UInt32(HIRSEL_READY_RECV))
        _ = try takeWelcome(pipe, count: 131_072)
        XCTAssertEqual(hirsel_embed_v3_hangup(pipe.raw), HIRSEL_OK)
    }

    // 2.7.11: the caller's saved frame must survive both handle and runtime reclamation.
    func testPipe11CopiedBufferOutlivesHangupAndStop() throws {
        let runtime = try EmbeddedPlace.start(grants: baseGrants)
        defer { _ = try? runtime.stop() }
        let pipe = try dial(runtime)
        try pipe.stageWelcome()
        let frame = try takeWelcome(pipe, count: 131_072)
        let expected = Array(frame)
        XCTAssertEqual(hirsel_embed_v3_hangup(pipe.raw), HIRSEL_OK)
        XCTAssertEqual(Array(frame), expected)
        try runtime.stop()
        XCTAssertEqual(Array(frame), expected)
    }

    // 2.7.13: blocking receives must leave cooperative workers available and cancel
    // without closing the connection to release the reader's ownership.
    func testPipe13IdleReadersReleaseOnCancellation() throws {
        let runtime = try EmbeddedPlace.start(grants: baseGrants)
        defer { _ = try? runtime.stop() }
        let opened = expectation(description: "local pipe opens without a wire Hello")
        var transport: LocalTransport? = try LocalTransport(runtime.handle, token: fixtureCredential, opened: { _ in
            opened.fulfill()
        }, failed: { _ in })
        weak var owner = transport
        transport?.start()
        wait(for: [opened], timeout: 5)

        let welcomed = expectation(description: "read Welcome before testing an idle reader")
        let established = OSAllocatedUnfairLock(initialState: false)
        do {
            let connection = try XCTUnwrap(transport)
            let hello = try pipeHello()
            Task.detached {
                defer { welcomed.fulfill() }
                try await connection.send(hello)
                let bytes = try await connection.receive(limit: 131_072)
                if case .welcome = try FrameCodec.decode(bytes) {
                    established.withLock { $0 = true }
                }
            }
        }
        wait(for: [welcomed], timeout: 5)
        guard established.withLock({ $0 }) else { throw GateFailure("transport failed to read Welcome") }

        let count = ProcessInfo.processInfo.activeProcessorCount + 1
        let entering = expectation(description: "cooperative tasks reach receive")
        entering.expectedFulfillmentCount = count
        let tasks = try (0..<count).map { _ in
            let transport = try XCTUnwrap(transport)
            return Task.detached {
                entering.fulfill()
                _ = try? await transport.receive(limit: 131_072)
            }
        }
        wait(for: [entering], timeout: 5)
        let ran = expectation(description: "another cooperative task runs with the reader idle")
        Task.detached { ran.fulfill() }
        wait(for: [ran], timeout: 5)

        let settled = DispatchSemaphore(value: 0)
        Task.detached {
            for task in tasks { await task.value }
            settled.signal()
        }
        for task in tasks { task.cancel() }
        let completed = settled.wait(timeout: .now() + 5)
        XCTAssertEqual(completed, .success, "cancelling tasks did not release idle receives")
        if completed != .success {
            transport?.close()
            XCTAssertEqual(settled.wait(timeout: .now() + 5), .success)
        }
        transport = nil
        XCTAssertNil(owner, "the receive worker retained the transport after cancellation")
    }
}
