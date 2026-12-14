import Foundation
import HirselCore
import HirselLive
import Observation

public struct HandleImage: Sendable {
    public private(set) var version: UInt64
    public private(set) var value: Data
    public private(set) var rows: [UInt16: [Data: Data]] = [:]

    fileprivate mutating func apply(_ version: UInt64, _ value: Data?, _ rows: [Row]) {
        self.version = version
        if let value { self.value = value }
        for row in rows {
            self.rows[row.slot, default: [:]][row.key] = row.value
        }
    }

    fileprivate init(version: UInt64, value: Data) {
        self.version = version
        self.value = value
    }
}

public struct ExactEvent: Sendable {
    public let handle: UInt32
    public let version: UInt64
    public let event: GroupEvent
}

public struct SessionPublication: Sendable {
    public fileprivate(set) var unit: Publication?
    public fileprivate(set) var images: [UInt32: HandleImage] = [:]
    public fileprivate(set) var events: [ExactEvent] = []
    public fileprivate(set) var pending: [Data] = []
}

public enum ObservablePull: Sendable {
    case empty
    case needBudget(Budget)
    case published(SessionPublication)
}

@MainActor @Observable
public final class ObservableSession {
    public private(set) var publication = SessionPublication()
    public let remote: RemoteSession
    @ObservationIgnored private var pulling = false

    public init(_ remote: RemoteSession) { self.remote = remote }

    /// Apply one whole publication. Images and Fates become observable in one assignment.
    public func next(_ budget: Budget) async throws -> ObservablePull {
        guard !pulling else { throw SessionError.pullInProgress }
        pulling = true
        defer { pulling = false }
        let (result, pending) = try await remote.nextWithPending(budget)
        let page: Page
        switch result {
        case .empty: return .empty
        case let .needBudget(required): return .needBudget(required)
        case let .page(value): page = value
        }
        var next = publication
        next.unit = page.unit
        next.events.removeAll()
        switch page.unit {
        case let .batch(batch):
            guard let version = batch.version else { break }
            for group in batch.groups {
                switch group {
                case let .complete(handle, value, rows, _):
                    var image = HandleImage(version: version, value: value)
                    image.apply(version, nil, rows)
                    next.images[handle] = image
                case let .delta(handle, value, rows, events, _):
                    next.images[handle]?.apply(version, value, rows)
                    next.events += events.map { ExactEvent(handle: handle, version: version, event: $0) }
                }
            }
            next.events = next.events.enumerated().sorted {
                ($0.element.event.order, $0.offset) < ($1.element.event.order, $1.offset)
            }.map(\.element)
        case .gap:
            next.images.removeAll()
        case let .ended(end):
            if case let .subscription(handle, _) = end.reason { next.images.removeValue(forKey: handle) }
            else { next.images.removeAll() }
        case .room, .latest:
            break
        }
        next.pending = pending
        publication = next
        await remote.release(page.id)
        return .published(next)
    }

    public func view<Arguments: WireValue, Value: WireValue>(_ handle: UInt32, _ binding: QueryBinding<Arguments, Value>) -> HandleView<Value> {
        HandleView(session: self, handle: handle, codec: binding.value)
    }
}

@MainActor
public struct HandleView<Value: WireValue> {
    fileprivate let session: ObservableSession
    public let handle: UInt32
    fileprivate let codec: HirselCodec<Value>

    public var roomParts: [Part] {
        guard case let .room(parts)? = session.publication.unit else { return [] }
        return parts.filter {
            switch $0 {
            case let .waiting(sub, _), let .complete(sub, _, _), let .delta(sub, _):
                return sub == handle
            }
        }
    }

    public func image() throws -> (version: UInt64, value: Value, rows: [UInt16: [Data: Data]])? {
        try session.publication.images[handle].map { image in
            (image.version, try codec.decode(image.value), image.rows)
        }
    }

    public func events<Payload: WireValue>(_ codec: HirselCodec<Payload>) throws -> [Payload] {
        try session.publication.events.filter { $0.handle == handle }.map {
            try codec.decode($0.event.payload)
        }
    }
}
