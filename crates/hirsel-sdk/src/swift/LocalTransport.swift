import Dispatch
import Foundation
import HirselCore
import HirselLive
import os

final class LocalTransport: FrameTransport {
    private let handle: hirsel_session
    private let reader = DispatchQueue(label: "Hirsel.FramePipe.receive")
    private let writer = DispatchQueue(label: "Hirsel.FramePipe.send")
    private let opened: @Sendable (String?) -> Void
    private let failed: @Sendable (UInt32) -> Void
    private let readers = OSAllocatedUnfairLock(initialState: Readers())

    init(_ runtime: hirsel_runtime, token: Data?, opened: @escaping @Sendable (String?) -> Void, failed: @escaping @Sendable (UInt32) -> Void) throws {
        var session = hirsel_session(), maximum: UInt64 = 0
        let presented = token ?? Data()
        let status = presented.withUnsafeBytes { raw in
            hirsel_embed_v3_dial(runtime, hirsel_bytes(ptr: raw.bindMemory(to: UInt8.self).baseAddress, len: raw.count),
                                 &maximum, &session)
        }
        guard status == HIRSEL_OK else { throw EmbedError.status(status.rawValue, "dial") }
        self.handle = session
        self.opened = opened
        self.failed = failed
    }

    func start() {
        reader.async { [self] in
            var seq: UInt64 = 0
            do {
                while true {
                    let flags = try wait(UInt32(HIRSEL_READY_OPEN), &seq)
                    if flags & UInt32(HIRSEL_READY_OPEN) != 0 { opened(subprotocolName); return }
                    if flags & UInt32(HIRSEL_READY_END) != 0 { break }
                }
            } catch {}
            failed(1006)
        }
    }
    func close() { _ = hirsel_embed_v3_hangup(handle) }
    deinit { close() }

    @discardableResult private func wait(_ interest: UInt32, _ seq: inout UInt64) throws -> UInt32 {
        try Self.wait(handle, interest, &seq)
    }

    @discardableResult private static func wait(_ handle: hirsel_session, _ interest: UInt32, _ seq: inout UInt64) throws -> UInt32 {
        var next: UInt64 = 0, flags: UInt32 = 0
        let status = hirsel_embed_v3_wait(handle, interest, seq, UInt32.max, &next, &flags)
        seq = next
        guard status == HIRSEL_OK || status == HIRSEL_TIMEOUT || status == HIRSEL_ENDED
        else { throw TransportFailure.closed(1006, fromPeer: false) }
        return flags
    }

    func send(_ data: Data) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, any Error>) in
            writer.async { [self] in
                continuation.resume(with: Result {
                    var seq: UInt64 = 0
                    while true {
                        let status = data.withUnsafeBytes {
                            hirsel_embed_v3_send(handle, hirsel_bytes(ptr: $0.bindMemory(to: UInt8.self).baseAddress, len: $0.count))
                        }
                        if status == HIRSEL_OK { return }
                        if status == HIRSEL_ENDED { throw TransportFailure.terminalPending }
                        guard status == HIRSEL_AGAIN else { throw TransportFailure.closed(status == HIRSEL_TOO_LARGE ? 1009 : 1006, fromPeer: false) }
                        try wait(UInt32(HIRSEL_READY_SEND), &seq)
                    }
                })
            }
        }
    }

    /// Receives queue here in call order. One pump on `reader` serves them; a cancelled
    /// receive leaves the queue at once and never consumes a frame.
    func receive(limit: Int) async throws -> Data {
        let id = self.readers.withLock { state in
            state.next += 1
            state.queue.append(Reader(id: state.next, limit: limit))
            return state.next
        }
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Data, any Error>) in
                let pump = self.readers.withLock { state -> Bool? in
                    guard let index = state.queue.firstIndex(where: { $0.id == id }) else { return nil }
                    state.queue[index].continuation = continuation
                    defer { state.pumping = true }
                    return !state.pumping
                }
                switch pump {
                case nil: continuation.resume(throwing: CancellationError())
                case true?: self.reader.async { [handle = self.handle, readers = self.readers] in Self.pump(handle, readers) }
                case false?: break
                }
            }
        } onCancel: {
            let cancelled = self.readers.withLock { state -> CheckedContinuation<Data, any Error>?? in
                guard let index = state.queue.firstIndex(where: { $0.id == id }) else { return nil }
                return state.queue.remove(at: index).continuation
            }
            if case let waiting?? = cancelled { waiting.resume(throwing: CancellationError()) }
        }
    }

    private enum Step {
        case deliver(CheckedContinuation<Data, any Error>, Result<Data, any Error>)
        case grow(Int)
        case park
        case idle
    }

    /// Serves queued receives in order and parks in `wait` while the pipe is empty. It holds
    /// the session handle, not the transport, so releasing the transport hangs up and ends it.
    private static func pump(_ handle: hirsel_session, _ readers: OSAllocatedUnfairLock<Readers>) {
        var seq: UInt64 = 0, data = Data(count: 8)
        while true {
            // The frame is taken under the lock, so a cancellation either removes its receive
            // first and leaves the frame staged, or finds it already answered.
            let step = readers.withLockUnchecked { state -> Step in
                guard let index = state.queue.firstIndex(where: { $0.continuation != nil }) else {
                    state.pumping = false
                    return .idle
                }
                let limit = state.queue[index].limit
                var count = 0
                let status = data.withUnsafeMutableBytes { (bytes: UnsafeMutableRawBufferPointer) in
                    var out = hirsel_buffer(ptr: bytes.bindMemory(to: UInt8.self).baseAddress, cap: bytes.count, len: 0)
                    let status = hirsel_embed_v3_recv(handle, &out)
                    count = out.len
                    return status
                }
                let result: Result<Data, any Error>
                switch status {
                case HIRSEL_AGAIN: return .park
                case HIRSEL_TOO_SMALL where count <= limit: return .grow(count)
                case HIRSEL_OK where count <= limit: result = .success(data.prefix(count))
                case HIRSEL_OK, HIRSEL_TOO_SMALL: result = .failure(TransportFailure.closed(1009, fromPeer: false))
                case HIRSEL_ENDED: result = .failure(ended(data))
                default: result = .failure(TransportFailure.closed(1006, fromPeer: false))
                }
                return .deliver(state.queue.remove(at: index).continuation!, result)
            }
            switch step {
            case let .deliver(continuation, result):
                data = Data(count: 8)
                continuation.resume(with: result)
            case let .grow(count): data = Data(count: count)
            case .park: _ = try? wait(handle, UInt32(HIRSEL_READY_RECV), &seq)
            case .idle: return
            }
        }
    }

    private static func ended(_ record: Data) -> TransportFailure {
        let code = record.withUnsafeBytes { UInt32(littleEndian: $0.loadUnaligned(fromByteOffset: 4, as: UInt32.self)) }
        let cause = record.withUnsafeBytes { UInt32(littleEndian: $0.loadUnaligned(as: UInt32.self)) }
        switch cause {
        case HIRSEL_END_PEER.rawValue: return .closed(code, fromPeer: true)
        case HIRSEL_END_PROTOCOL.rawValue: return .closed(code, fromPeer: false)
        default: return .closed(1006, fromPeer: false)
        }
    }
}

private struct Reader {
    let id: UInt64
    let limit: Int
    var continuation: CheckedContinuation<Data, any Error>? = nil
}

private struct Readers {
    var next: UInt64 = 0
    var queue: [Reader] = []
    var pumping = false
}
