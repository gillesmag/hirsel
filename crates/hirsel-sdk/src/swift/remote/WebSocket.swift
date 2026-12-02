import Foundation
import HirselCore

public enum SessionError: Error, Sendable {
    case refused(EndReason)
    case pullInProgress
    case unsupportedURL
    case credentialNotHeaderText
}

private final class SocketEvents: NSObject, URLSessionWebSocketDelegate, Sendable {
    let opened: @Sendable (String?) -> Void
    let completed: @Sendable (UInt32) -> Void

    init(opened: @escaping @Sendable (String?) -> Void, completed: @escaping @Sendable (UInt32) -> Void) {
        self.opened = opened
        self.completed = completed
    }

    func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask,
                    didOpenWithProtocol name: String?) {
        opened(name)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: (any Error)?) {
        if let socket = task as? URLSessionWebSocketTask { completed(closeCode(socket)) }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

/// Offered after `subprotocolName`. A server on another wire revision selects it and then sends
/// Close 4405 `WireRevision` (RUNNER-SPEC §3).
let neutralSubprotocolName = "hirsel"

private func closeCode(_ socket: URLSessionWebSocketTask) -> UInt32 {
    let code = socket.closeCode.rawValue
    return code == 0 ? 1006 : UInt32(code)
}

public struct RoomPlayout<State: WireValue>: Sendable {
    fileprivate let remote: RemoteSession
    fileprivate let handle: UInt32
    fileprivate let id: UUID
    fileprivate let codec: HirselCodec<State>

    public func sample(_ peer: UInt32, nowUs: UInt64) async throws -> RoomSample<State>? {
        guard let raw = await remote.roomSample(handle, id: id, peer: peer, nowUs: nowUs) else { return nil }
        return try RoomSample(before: codec.decode(raw.before), after: codec.decode(raw.after), fraction: raw.fraction,
                             pastUs: raw.pastUs)
    }
}

public enum TransportFailure: Error, Sendable { case closed(UInt32, fromPeer: Bool), terminalPending }

public protocol FrameTransport: Sendable {
    func start()
    func send(_ bytes: Data) async throws
    func receive(limit: Int) async throws -> Data
    func close()
}

private final class WebSocketTransport: FrameTransport {
    private let session: URLSession
    private let socket: URLSessionWebSocketTask
    private let events: SocketEvents

    init(url: URL, token: Data?, opened: @escaping @Sendable (String?) -> Void, failed: @escaping @Sendable (UInt32) -> Void) throws {
        var request = URLRequest(url: url)
        request.setValue(subprotocolName + ", " + neutralSubprotocolName, forHTTPHeaderField: "Sec-WebSocket-Protocol")
        // The credential rides the upgrade (RUNNER-SPEC "Upgrade credential"). A token that
        // is not header text has no spelling there, so the dial fails before any byte.
        if let token {
            guard let text = String(data: token, encoding: .utf8), !text.isEmpty,
                  text.unicodeScalars.allSatisfy({ $0.value > 0x20 && $0.value < 0x7f }) else {
                throw SessionError.credentialNotHeaderText
            }
            request.setValue("Bearer " + text, forHTTPHeaderField: "Authorization")
        }
        events = SocketEvents(opened: opened, completed: failed)
        session = URLSession(configuration: .ephemeral, delegate: events, delegateQueue: nil)
        socket = session.webSocketTask(with: request)
    }

    func start() {
        socket.resume()
    }

    func send(_ bytes: Data) async throws {
        do { try await socket.send(.data(bytes)) }
        catch { throw TransportFailure.closed(closeCode(socket), fromPeer: true) }
    }

    func receive(limit: Int) async throws -> Data {
        socket.maximumMessageSize = limit
        let message: URLSessionWebSocketTask.Message
        do { message = try await socket.receive() }
        catch { throw TransportFailure.closed(closeCode(socket), fromPeer: true) }
        if case let .data(bytes) = message { return bytes }
        throw TransportFailure.closed(1003, fromPeer: false)
    }

    func close() {
        socket.cancel(with: .normalClosure, reason: nil)
        session.invalidateAndCancel()
    }
}

public actor RemoteSession {
    /// The first argument is the bearer token this connection presents, nil for none.
    public typealias Dial = @Sendable (Data?, @escaping @Sendable (String?) -> Void, @escaping @Sendable (UInt32) -> Void) throws -> any FrameTransport
    private let connect: Dial
    private let credential: @Sendable () async throws -> Data?
    private var token: Data?
    private var state: ClientState
    private var attempt: UInt64?
    private var connected = false
    private var transport: (any FrameTransport)?
    private var receiver: Task<Void, Never>?
    private var sender: Task<Void, Never>?
    private var sends: [StepEffect] = []
    private var waiter: (UUID, CheckedContinuation<Void, Never>)?
    private var opening: CheckedContinuation<Void, any Error>?
    private var pulling = false
#if HIRSEL_TAP
    private var tapHook: (@Sendable (StepInput, StepOutput) -> Void)?
    /// The Tap product's only way in. A plain build has neither this method nor the field.
    package func installTap(_ hook: @escaping @Sendable (StepInput, StepOutput) -> Void) { tapHook = hook }
#endif

    public init(url: URL, place: PlaceConfiguration,
                credential: @escaping @Sendable () async throws -> Data? = { nil }) throws {
        guard url.scheme == "ws" || url.scheme == "wss" else { throw SessionError.unsupportedURL }
        self.init(place: place, credential: credential) { token, opened, failed in
            try WebSocketTransport(url: url, token: token, opened: opened, failed: failed)
        }
    }

    public init(place: PlaceConfiguration, credential: @escaping @Sendable () async throws -> Data? = { nil },
                connect: @escaping Dial) {
        self.connect = connect
        self.credential = credential
        self.state = ClientState(place: place, nonce: .random(in: .min ... .max))
    }

    deinit { transport?.close() }

    public var handshakeRefusal: HandshakeRefusal? { state.handshakeRefusal }
    public var isOffline: Bool { state.isOffline }
    public var lastCloseCode: UInt32? { state.lastCloseCode }

    public func pending() -> [PendingIntent] { state.pending }

    public func submit(_ command: HostCommand) async throws {
        let reconnecting: Bool
        switch command {
        case .reconnect: reconnecting = state.isOffline
        default: reconnecting = false
        }
        if let refusal = state.handshakeRefusal, !reconnecting {
            throw refusal
        }
        let output = apply(.host(command))
        if let refusal = output.refusal { throw SessionError.refused(refusal) }
        if case .open = command, state.awaitingWelcome {
            try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { opening = $0 }
            } onCancel: {
                Task { await self.cancelOpen() }
            }
        }
        if let refusal = state.handshakeRefusal { throw refusal }
    }

    public func playout<A, V, S, M>(_ handle: UInt32, _ binding: RoomBinding<A, V, S, M>,
                                    rate: UInt32, minDelayUs: UInt32,
                                    tick: @escaping @Sendable (S) -> UInt32) throws -> RoomPlayout<S> {
        let id = UUID()
        try state.playout(handle, want: binding.query.want, rate: rate, minDelayUs: minDelayUs, id: id) {
            tick(try binding.state.decode($0))
        }
        return RoomPlayout(remote: self, handle: handle, id: id, codec: binding.state)
    }

    fileprivate func roomSample(_ handle: UInt32, id: UUID, peer: UInt32, nowUs: UInt64) -> RoomSample<Data>? {
        state.roomSample(handle, id: id, peer: peer, nowUs: nowUs)
    }

    public func pull(_ budget: Budget) throws -> PullResult {
        if let refusal = state.handshakeRefusal { throw refusal }
        return apply(.host(.pull(budget))).pull ?? .empty
    }

    public func next(_ budget: Budget) async throws -> PullResult {
        try await nextWithPending(budget).result
    }

    public func nextWithPending(_ budget: Budget) async throws -> (result: PullResult, pending: [Data]) {
        guard !pulling else { throw SessionError.pullInProgress }
        pulling = true
        defer { pulling = false }
        while true {
            try Task.checkCancellation()
            let result = try pull(budget)
            if result != .empty || state.isEnded { return (result, state.pendingIDs) }
            let id = UUID()
            await withTaskCancellationHandler {
                await withCheckedContinuation { waiter = (id, $0) }
            } onCancel: {
                Task { await self.cancelPull(id) }
            }
        }
    }

    public func release(_ id: UInt64) {
        _ = apply(.host(.release(id)))
    }

    public func close() { _ = apply(.host(.close)) }

    @discardableResult
    private func apply(_ input: StepInput, arrivalUs: UInt64 = 0, fromPeer: Bool = true) -> StepOutput {
        let (next, output) = ClientState.step(state, input, arrivalUs: arrivalUs, fromPeer: fromPeer)
        state = next
#if HIRSEL_TAP
        tapHook?(input, output)
#endif
        if !state.awaitingWelcome, let opening {
            self.opening = nil
            if let refusal = state.handshakeRefusal { opening.resume(throwing: refusal) }
            else { opening.resume() }
        }
        for effect in output.effects { perform(effect) }
        readIfReady()
        if output.pull == nil { wake() }
        return output
    }

    private func perform(_ effect: StepEffect) {
        switch effect.request {
        case .credential:
            Task { [weak self, credential] in
                do { await self?.fetched(effect.operation, try await credential()) }
                catch { await self?.apply(.completed(effect.operation, .failed("CredentialUnavailable"))) }
            }
        case .connect:
            dial(effect.operation)
        case .send:
            sends.append(effect)
            sendIfReady()
        case .hangup:
            hangup()
            _ = apply(.completed(effect.operation, .done))
        case .clock:
            let milliseconds = Date().timeIntervalSince1970 * 1_000
            _ = apply(.completed(effect.operation, .time(UInt64(max(0, milliseconds)))))
        case .waitUntil, .storage:
            _ = apply(.completed(effect.operation, .failed("CapabilityUnavailable")))
        }
    }

    // The next connection presents `value`; the kernel learns only that a source answered.
    private func fetched(_ id: UInt64, _ value: Data?) {
        token = value
        _ = apply(.completed(id, .credential(value)))
    }

    private func dial(_ id: UInt64) {
        attempt = id
        do {
            let channel = try connect(token,
                { [weak self] name in Task { await self?.opened(id, name) } },
                { [weak self] code in Task { await self?.failedHandshake(id, code) } })
            transport = channel
            channel.start()
        } catch { lost(id, 1006) }
    }

    private func opened(_ id: UInt64, _ name: String?) {
        guard attempt == id else { return }
        // A server on another wire revision selects the neutral entry and closes 4405 at once;
        // that close completes the task and ends the session.
        if name == neutralSubprotocolName { return }
        guard name == subprotocolName else { lost(id, 1007, fromPeer: false); return }
        connected = true
        _ = apply(.completed(id, .done))
    }

    private func failedHandshake(_ id: UInt64, _ code: UInt32) {
        if !connected { lost(id, code) }
    }

    private func sendIfReady() {
        guard sender == nil, let id = attempt, let transport, let head = sends.first,
              case let .send(frame) = head.request else { return }
        sender = Task { [weak self] in
            do {
                try await transport.send(try FrameCodec.encode(frame))
                await self?.sent(id, head.operation)
            } catch TransportFailure.terminalPending {
                // The ordered receiver will deliver any earlier frames and the terminal code.
                return
            } catch TransportFailure.closed(let code, let fromPeer) {
                await self?.lost(id, code, fromPeer: fromPeer)
            } catch {
                await self?.lost(id, 1006, fromPeer: false)
            }
        }
    }

    private func sent(_ id: UInt64, _ operation: UInt64) {
        guard attempt == id else { return }
        sender = nil
        sends.removeFirst()
        _ = apply(.completed(operation, .done))
        sendIfReady()
    }

    private func readIfReady() {
        guard connected, receiver == nil, state.canReceive,
              let id = attempt, let transport else { return }
        let limit = state.receiveLimit
        receiver = Task { [weak self] in
            do {
                let bytes = try await transport.receive(limit: limit)
                try await self?.received(id, FrameCodec.decode(bytes))
            } catch TransportFailure.closed(let code, let fromPeer) {
                await self?.lost(id, code, fromPeer: fromPeer)
            } catch {
                await self?.lost(id, 1007, fromPeer: false)
            }
        }
    }

    private func received(_ id: UInt64, _ frame: Frame) {
        guard attempt == id else { return }
        receiver = nil
        _ = apply(.received(id, frame), arrivalUs: DispatchTime.now().uptimeNanoseconds / 1000)
    }

    private func lost(_ id: UInt64, _ code: UInt32, fromPeer: Bool = true) {
        guard attempt == id else { return }
        hangup()
        _ = apply(.lost(id, code), fromPeer: fromPeer)
    }

    private func hangup() {
        attempt = nil
        connected = false
        receiver?.cancel()
        receiver = nil
        sender?.cancel()
        sender = nil
        sends.removeAll()
        transport?.close()
        transport = nil
    }

    private func cancelPull(_ id: UUID) {
        if waiter?.0 == id { wake() }
    }

    private func cancelOpen() {
        guard let opening else { return }
        self.opening = nil
        opening.resume(throwing: CancellationError())
        close()
    }

    private func wake() {
        let current = waiter
        waiter = nil
        current?.1.resume()
    }
}
