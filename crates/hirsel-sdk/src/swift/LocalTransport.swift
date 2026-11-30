import Dispatch
import Foundation
import HirselCore
import HirselLive

final class LocalTransport: FrameTransport {
    private let handle: hirsel_session
    private let reader = DispatchQueue(label: "Hirsel.FramePipe.receive")
    private let writer = DispatchQueue(label: "Hirsel.FramePipe.send")
    private let opened: @Sendable (String?) -> Void
    private let failed: @Sendable (UInt32) -> Void

    init(_ runtime: hirsel_runtime, opened: @escaping @Sendable (String?) -> Void, failed: @escaping @Sendable (UInt32) -> Void) throws {
        var session = hirsel_session(), maximum: UInt64 = 0
        let status = hirsel_embed_v2_dial(runtime, &maximum, &session)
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
    func close() { _ = hirsel_embed_v2_hangup(handle) }
    deinit { close() }

    @discardableResult private func wait(_ interest: UInt32, _ seq: inout UInt64) throws -> UInt32 {
        var next: UInt64 = 0, flags: UInt32 = 0
        let status = hirsel_embed_v2_wait(handle, interest, seq, UInt32.max, &next, &flags)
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
                            hirsel_embed_v2_send(handle, hirsel_bytes(ptr: $0.bindMemory(to: UInt8.self).baseAddress, len: $0.count))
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

    func receive(limit: Int) async throws -> Data {
        try await withCheckedThrowingContinuation { continuation in
            reader.async { [self] in
                continuation.resume(with: Result {
                    var seq: UInt64 = 0, data = Data(count: 8)
                    while true {
                        var count = 0
                        let status = data.withUnsafeMutableBytes { (bytes: UnsafeMutableRawBufferPointer) in
                            var out = hirsel_buffer(ptr: bytes.bindMemory(to: UInt8.self).baseAddress, cap: bytes.count, len: 0)
                            let status = hirsel_embed_v2_recv(handle, &out)
                            count = out.len
                            return status
                        }
                        switch status {
                        case HIRSEL_OK:
                            guard count <= limit else { throw TransportFailure.closed(1009, fromPeer: false) }
                            return data.prefix(count)
                        case HIRSEL_TOO_SMALL:
                            guard count <= limit else { throw TransportFailure.closed(1009, fromPeer: false) }
                            data = Data(count: count)
                        case HIRSEL_AGAIN: try wait(UInt32(HIRSEL_READY_RECV), &seq)
                        case HIRSEL_ENDED:
                            let code = data.withUnsafeBytes { UInt32(littleEndian: $0.loadUnaligned(fromByteOffset: 4, as: UInt32.self)) }
                            let cause = data.withUnsafeBytes { UInt32(littleEndian: $0.loadUnaligned(as: UInt32.self)) }
                            switch cause {
                            case HIRSEL_END_PEER.rawValue: throw TransportFailure.closed(code, fromPeer: true)
                            case HIRSEL_END_PROTOCOL.rawValue: throw TransportFailure.closed(code, fromPeer: false)
                            default: throw TransportFailure.closed(1006, fromPeer: false)
                            }
                        default: throw TransportFailure.closed(1006, fromPeer: false)
                        }
                    }
                })
            }
        }
    }
}
