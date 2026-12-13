import Foundation

public typealias ByteValidation = @Sendable (Data) throws -> Void

public struct SlotValidation: Sendable {
    public let key: ByteValidation
    public let value: ByteValidation

    public init(key: @escaping ByteValidation, value: @escaping ByteValidation) {
        self.key = key
        self.value = value
    }
}

public struct EntryValidation: Sendable {
    public enum Kind: Sendable, Equatable {
        case call, granted, query, event, room

        var acceptsCall: Bool { self == .call || self == .granted }
    }

    public let want: Want
    let arguments: ByteValidation
    let result: ByteValidation
    let slots: [SlotValidation]
    let kind: Kind
    let event: ByteValidation?
    let state: ByteValidation?
    let message: ByteValidation?

    public init(
        want: Want, arguments: @escaping ByteValidation, result: @escaping ByteValidation,
        slots: [SlotValidation], kind: Kind = .call, event: ByteValidation? = nil,
        state: ByteValidation? = nil, message: ByteValidation? = nil
    ) {
        self.want = want
        self.arguments = arguments
        self.result = result
        self.slots = slots
        self.kind = kind
        self.event = event
        self.state = state
        self.message = message
    }

    func validate(_ row: Row) throws {
        guard slots.indices.contains(Int(row.slot)) else { throw HirselCodecError.invalidTag }
        let (_, consumed) = try RowKeyTableIDCodec.decodePrefix(row.key)
        let slot = slots[Int(row.slot)]
        try slot.key(Data(row.key.dropFirst(consumed)))
        if let value = row.value { try slot.value(value) }
    }
}

public struct PlaceConfiguration: Sendable {
    public let digest: Data
    public let target: String
    public let allowance: UInt64
    public let entries: [EntryValidation]

    public init(digest: Data, target: String, allowance: UInt64, entries: [EntryValidation]) {
        self.digest = digest
        self.target = target
        self.allowance = allowance
        self.entries = entries
    }
}

public struct CallBinding<Arguments: WireValue, Result: WireValue>: Sendable {
    public let want: Want
    public let arguments: HirselCodec<Arguments>
    public let result: HirselCodec<Result>

    public init(want: Want, arguments: HirselCodec<Arguments>, result: HirselCodec<Result>) {
        self.want = want
        self.arguments = arguments
        self.result = result
    }

    public func command(_ intent: Data, _ args: Arguments, deadline: UInt32) throws -> HostCommand {
        .call(intent, want, try arguments.encode(args), deadline, Data())
    }
}

public enum SlotKind: Sendable, Equatable {
    case table, cell, log, groups, seqTable
}

/// Whether the Place publishes a slot's key boundaries. An opaque slot answers only `rows`.
public enum SlotDisclosure: Sendable, Equatable {
    case opaque, disclosed
}

/// Whether a client may save a query's result. A host can restrict it further.
public enum QueryRetention: Sendable, Equatable {
    case volatile, cached
    case pinnable(maxBytes: UInt64)
}

public struct SlotDescriptor: Sendable, Equatable {
    public let name: String
    public let kind: SlotKind
    public let disclosure: SlotDisclosure

    public init(name: String, kind: SlotKind, disclosure: SlotDisclosure) {
        self.name = name
        self.kind = kind
        self.disclosure = disclosure
    }
}

/// Which scoped reads a slot answers, fixed by its kind and disclosure.
public protocol SlotAccess {}
/// `point` and `range` over a disclosed key space.
public protocol OrderedSlotAccess: SlotAccess {}
/// `tail` over a disclosed log suffix.
public protocol SuffixSlotAccess: OrderedSlotAccess {}
/// `cell` over a disclosed cell.
public protocol UnitSlotAccess: SlotAccess {}
public enum OpaqueSlot: SlotAccess {}
public enum KeyedSlot: OrderedSlotAccess {}
public enum LogSlot: SuffixSlotAccess {}
public enum CellSlot: UnitSlotAccess {}

/// A typed handle on one slot of one query. `Access` decides which scoped reads accept it.
public struct QuerySlot<Key: WireValue, Row: WireValue, Access: SlotAccess>: Sendable {
    public let index: UInt16
    public let name: String

    public init(index: UInt16, name: String) {
        self.index = index
        self.name = name
    }
}

/// An endpoint of a scoped range, in the slot's ordered key encoding.
public enum ScopeBound<Key: WireValue>: Sendable, Equatable {
    case unbounded
    case included(Key)
    case excluded(Key)
}

/// The public input a read lacks. It names only the published slot.
public struct ScopeDemand: Sendable, Equatable {
    public let slot: UInt16

    public init(slot: UInt16) {
        self.slot = slot
    }
}

/// A scoped read over one image: a value proved by that image, or the public data it lacks.
/// An authorized miss is `.known(nil)`.
public enum ScopedRead<T> {
    case known(T)
    case needsData(ScopeDemand)
}

/// Reads over one immutable query image, each answered only within the published domain.
public protocol QueryScope {
    associatedtype Arguments
    var arguments: Arguments { get }
    func rows<Key, Row, Access>(_ slot: QuerySlot<Key, Row, Access>) -> ScopedRead<[Row]>
    func point<Key, Row, Access: OrderedSlotAccess>(_ slot: QuerySlot<Key, Row, Access>, _ key: Key) -> ScopedRead<Row?>
    func range<Key, Row, Access: OrderedSlotAccess>(
        _ slot: QuerySlot<Key, Row, Access>, _ lo: ScopeBound<Key>, _ hi: ScopeBound<Key>
    ) -> ScopedRead<[Row]>
    func tail<Key, Row, Access: SuffixSlotAccess>(_ slot: QuerySlot<Key, Row, Access>, _ n: UInt64) -> ScopedRead<[Row]>
    func cell<Key, Row, Access: UnitSlotAccess>(_ slot: QuerySlot<Key, Row, Access>) -> ScopedRead<Row?>
}

/// What this client does with a local view of a query.
public struct LocalCapability: Sendable, Equatable {
    public let scopedReads: Bool
    public let offlineReopen: Bool
    public let execution: Bool
}

/// This client keeps no local view: it answers no scoped read, reopens nothing offline and
/// runs no local rule. A pin on it is unsupported.
public let localCapability = LocalCapability(scopedReads: false, offlineReopen: false, execution: false)

public struct QueryBinding<Arguments: WireValue, Value: WireValue>: Sendable {
    public let want: Want
    public let arguments: HirselCodec<Arguments>
    public let value: HirselCodec<Value>
    public let slots: [SlotDescriptor]
    public let retention: QueryRetention

    public init(
        want: Want, arguments: HirselCodec<Arguments>, value: HirselCodec<Value>,
        slots: [SlotDescriptor], retention: QueryRetention
    ) {
        self.want = want
        self.arguments = arguments
        self.value = value
        self.slots = slots
        self.retention = retention
    }

    public func command(_ handle: UInt32, _ args: Arguments) throws -> HostCommand {
        .subscribe(handle, want, try arguments.encode(args))
    }
}

public struct EventBinding<Arguments: WireValue, Value: WireValue, Payload: WireValue>: Sendable {
    public let query: QueryBinding<Arguments, Value>
    public let payload: HirselCodec<Payload>

    public init(query: QueryBinding<Arguments, Value>, payload: HirselCodec<Payload>) {
        self.query = query
        self.payload = payload
    }
}

public struct RoomBinding<Arguments: WireValue, Value: WireValue, State: WireValue, Message: WireValue>: Sendable {
    public let query: QueryBinding<Arguments, Value>
    public let state: HirselCodec<State>
    public let message: HirselCodec<Message>

    public init(query: QueryBinding<Arguments, Value>, state: HirselCodec<State>, message: HirselCodec<Message>) {
        self.query = query
        self.state = state
        self.message = message
    }
}
