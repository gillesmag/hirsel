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

public struct QueryBinding<Arguments: WireValue, Value: WireValue>: Sendable {
    public let want: Want
    public let arguments: HirselCodec<Arguments>
    public let value: HirselCodec<Value>

    public init(want: Want, arguments: HirselCodec<Arguments>, value: HirselCodec<Value>) {
        self.want = want
        self.arguments = arguments
        self.value = value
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
