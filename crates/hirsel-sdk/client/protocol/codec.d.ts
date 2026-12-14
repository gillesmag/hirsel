export interface Codec<T> { encode(value: T): Uint8Array; decode(bytes: Uint8Array): T }
export type Option<T> = {tag: 'None'} | {tag: 'Some'; value: T};
export type Result<T, E> = {tag: 'Ok'; value: T} | {tag: 'Error'; value: E};
export class Malformed extends Error {}
export function makeCodec<T>(root: unknown[], definitions?: unknown[], key?: boolean): Codec<T>;
export function planValue(root: unknown[], definitions: unknown[], value: unknown, limits: CodecLimits): WirePlan;
/** @internal */
export interface CodecDescriptor {root: unknown[]; definitions: unknown[]}
/** @internal */
export interface CodecLimits {maxBytes: number; maxNodes: number; maxDepth: number}
/** @internal */
export interface WirePlan {readonly size: number; writeInto(bytes: Uint8Array): void}
/** @internal */
export function boundedDecoder(descriptor: CodecDescriptor, limits: Pick<CodecLimits, 'maxNodes' | 'maxDepth'>,
  borrow?: boolean): (bytes: Uint8Array) => unknown;
/** @internal */
export function planArguments(parameters: CodecDescriptor[], values: unknown[], limits: CodecLimits): WirePlan;
/** @internal */
export function stableSpan(bytes: Uint8Array): Uint8Array<ArrayBuffer>;
type Scalars = {unit: undefined; bool: boolean; char: string; u8: number; u16: number; u32: number; u64: bigint; i8: number; i16: number; i32: number; i64: bigint; f32: number; f64: number; string: string; bytes: Uint8Array};
export const values: {readonly [K in keyof Scalars]: Codec<Scalars[K]>};
export const keys: {readonly [K in 'bool' | 'u8' | 'u16' | 'u32' | 'u64' | 'i8' | 'i16' | 'i32' | 'i64' | 'string' | 'bytes']: Codec<Scalars[K]>};
/** @internal Descriptor nodes produced by the checked codec witness. */
export type CodecShape = [0|1|2|3|4|5|6|7|8|9|10|11|12|13|20] | [14|16, CodecShape]
  | [15|17, CodecShape, CodecShape] | [18, CodecShape[]] | [19, number] | [21, number|CodecShape];
/** @internal Nominal definition rows produced by the checked codec witness. */
export type CodecDefinition =
  | {kind: 0; body: {name: string; type: CodecShape; removed?: boolean}[]}
  | {kind: 1; body: {name: string; fields: CodecShape[]; removed?: boolean}[]}
  | {kind: 2; body: CodecShape};
export const frameDefinitions: unknown[];
export type Frame = { tag: "Hello"; values: [Array<Want>, WindowWant, Option<StorePosition>] } | { tag: "Call"; values: [Array<CallStart>, Array<SettledCursor>] } | { tag: "Subscribe"; values: [number, number, Uint8Array, Option<Uint8Array>, Option<Freshness>, Option<Context>] } | { tag: "Unsubscribe"; value: number } | { tag: "Welcome"; values: [Caller, bigint, CallCredit, number, bigint, Uint8Array, string, bigint, bigint, bigint, StoreId, number, QueueLimits] } | { tag: "Placed"; value: Entry } | { tag: "Batch"; values: [bigint, Server, bigint, Array<Group>, Array<Done>, Array<LocalDone>, Array<QueueReply>, Option<CallCredit>, Option<Round>] } | { tag: "Ended"; values: [number, Outcome] } | { tag: "Reset"; values: [bigint, Server, bigint, Array<Done>, Array<LocalDone>, Array<QueueReply>] } | { tag: "Set"; values: [number, Option<Uint8Array>] } | { tag: "Send"; values: [number, Option<number>, Uint8Array] } | { tag: "Live"; value: Array<Part> } | { tag: "Window"; values: [bigint, WindowWant, bigint, bigint, Array<SettledCursor>] } | { tag: "Credit"; values: [bigint, CallCredit] } | { tag: "WindowRefused"; values: [bigint, number, number] } | { tag: "SubjectTooLong"; values: [bigint, bigint] } | { tag: "SendCredit"; value: bigint } | { tag: "Ping"; value: bigint } | { tag: "Pong"; value: bigint } | { tag: "Latest"; value: StreamId } | { tag: "LatestPosition"; values: [StreamId, Option<[bigint, Uint8Array]>] } | { tag: "RefusedOpen"; value: Refusal } | { tag: "QueueResume"; value: ResumeQueue } | { tag: "QueueReady"; values: [StreamId, bigint, QueuePlacementStatus] } | { tag: "CallPiece"; values: [bigint, number, Uint8Array] } | { tag: "Revoked"; value: bigint };
export const Frame: Codec<Frame>;
export type FrameDef0 = Frame;
export type Want = { "identity": Uint8Array; "args_fp": bigint; "result_fp": bigint; "recovery": Option<Recovery> };
export const Want: Codec<Want>;
export type FrameDef1 = Want;
export type Recovery = { tag: "Recovered" } | { tag: "Unrecovered" } | { tag: "Participating" };
export const Recovery: Codec<Recovery>;
export type FrameDef2 = Recovery;
export type WindowWant = { "calls": number; "byte_count": bigint; "head_bytes": number };
export const WindowWant: Codec<WindowWant>;
export type FrameDef3 = WindowWant;
export type StorePosition = { "store": StoreId; "branch": number; "version": bigint };
export const StorePosition: Codec<StorePosition>;
export type FrameDef4 = StorePosition;
export type StoreId = { "hi": bigint; "lo": bigint };
export const StoreId: Codec<StoreId>;
export type FrameDef5 = StoreId;
export type CallStart = { tag: "StreamStart"; values: [number, CallItem] } | { tag: "LocalStart"; values: [number, LocalItem] } | { tag: "NumberedStart"; values: [number, QueueCallItem] } | { tag: "OnceStart"; values: [number, QueueCallItem] };
export const CallStart: Codec<CallStart>;
export type FrameDef6 = CallStart;
export type CallItem = { "stream": StreamId; "p": bigint; "slot": number; "deadline_ms": number; "arg": Uint8Array; "trace": Option<Context> };
export const CallItem: Codec<CallItem>;
export type FrameDef7 = CallItem;
export type StreamId = { "t": bigint; "n": bigint };
export const StreamId: Codec<StreamId>;
export type FrameDef8 = StreamId;
export type Context = [number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number];
export const Context: Codec<Context>;
export type FrameDef9 = Context;
export type LocalItem = { "id": bigint; "slot": number; "deadline_ms": number; "arg": Uint8Array; "trace": Option<Context> };
export const LocalItem: Codec<LocalItem>;
export type FrameDef10 = LocalItem;
export type QueueCallItem = { "handle": bigint; "epoch": bigint; "key": Uint8Array; "position": bigint; "slot": number; "deadline_ms": number; "arg": Uint8Array; "trace": Option<Context> };
export const QueueCallItem: Codec<QueueCallItem>;
export type FrameDef11 = QueueCallItem;
export type SettledCursor = { "handle": bigint; "epoch": bigint; "through": bigint };
export const SettledCursor: Codec<SettledCursor>;
export type FrameDef12 = SettledCursor;
export type Freshness = { tag: "Primary" } | { tag: "AtLeast"; value: StorePosition } | { tag: "BoundedStale"; value: bigint };
export const Freshness: Codec<Freshness>;
export type FrameDef13 = Freshness;
export type Caller = { "issuer": number; "subject": Uint8Array };
export const Caller: Codec<Caller>;
export type FrameDef14 = Caller;
export type CallCredit = { "calls": bigint; "byte_count": bigint; "share_calls": number; "share_bytes": bigint };
export const CallCredit: Codec<CallCredit>;
export type FrameDef15 = CallCredit;
export type QueueLimits = { "item_bytes": number; "positions": number; "retained_bytes": bigint };
export const QueueLimits: Codec<QueueLimits>;
export type FrameDef16 = QueueLimits;
export type Entry = { tag: "Ready"; value: number } | { tag: "Resolve"; values: [number, Uint8Array] } | { tag: "Gone" };
export const Entry: Codec<Entry>;
export type FrameDef17 = Entry;
export type Server = { tag: "Holder" } | { tag: "Reader" };
export const Server: Codec<Server>;
export type FrameDef18 = Server;
export type Group = { tag: "Complete"; values: [number, Uint8Array, Array<Row>, Array<SlotCover>] } | { tag: "Delta"; values: [number, Option<Uint8Array>, Array<Row>, Array<GroupEvent>, Array<SlotCover>] };
export const Group: Codec<Group>;
export type FrameDef19 = Group;
export type Row = { "slot": number; "key": Uint8Array; "value": Option<Uint8Array> };
export const Row: Codec<Row>;
export type FrameDef20 = Row;
export type SlotCover = { "slot": number; "cover": Coverage };
export const SlotCover: Codec<SlotCover>;
export type FrameDef21 = SlotCover;
export type Coverage = { tag: "Opaque" } | { tag: "Covered"; values: [Array<KeySpan>, Option<bigint>] };
export const Coverage: Codec<Coverage>;
export type FrameDef22 = Coverage;
export type KeySpan = { "lo": Option<Uint8Array>; "hi": Option<Uint8Array> };
export const KeySpan: Codec<KeySpan>;
export type FrameDef23 = KeySpan;
export type GroupEvent = { "order": number; "payload": Uint8Array };
export const GroupEvent: Codec<GroupEvent>;
export type FrameDef24 = GroupEvent;
export type Done = { "stream": StreamId; "p": bigint; "outcome": Outcome };
export const Done: Codec<Done>;
export type FrameDef25 = Done;
export type Outcome = { tag: "Returned"; value: Uint8Array } | { tag: "Failed"; value: Fault } | { tag: "Refused"; value: Refusal } | { tag: "Abandoned" } | { tag: "InDoubt" };
export const Outcome: Codec<Outcome>;
export type FrameDef26 = Outcome;
export type Fault = { tag: "Raised"; value: number } | { tag: "OutOfBytes"; value: Room } | { tag: "OutOfTime"; value: bigint } | { tag: "Gone" } | { tag: "Conflict"; value: string } | { tag: "ReplyMax"; value: ReplyOver };
export const Fault: Codec<Fault>;
export type FrameDef27 = Fault;
export type Room = { "requested": bigint; "available": bigint };
export const Room: Codec<Room>;
export type FrameDef28 = Room;
export type ReplyOver = { "reply_max": bigint; "size": bigint };
export const ReplyOver: Codec<ReplyOver>;
export type FrameDef29 = ReplyOver;
export type Refusal = { tag: "NoEntry" } | { tag: "Malformed"; value: Bad } | { tag: "Overloaded" } | { tag: "Deadline" } | { tag: "Budget"; value: Room } | { tag: "NotAllowed" } | { tag: "RequestMismatch" } | { tag: "HistoryUnavailable" } | { tag: "StreamFuture"; value: bigint } | { tag: "Behind"; value: StorePosition } | { tag: "RoomMembershipQuota"; value: number };
export const Refusal: Codec<Refusal>;
export type FrameDef30 = Refusal;
export type Bad = { "kind": number; "at": bigint };
export const Bad: Codec<Bad>;
export type FrameDef31 = Bad;
export type LocalDone = { "id": bigint; "outcome": Outcome };
export const LocalDone: Codec<LocalDone>;
export type FrameDef32 = LocalDone;
export type QueueReply = { "send_id": bigint; "handle": bigint; "epoch": bigint; "position": bigint; "result": QueueResult };
export const QueueReply: Codec<QueueReply>;
export type FrameDef33 = QueueReply;
export type QueueResult = { tag: "Decided"; value: Outcome } | { tag: "OnceDecided"; value: Outcome } | { tag: "RetryNumbered"; value: Outcome } | { tag: "RetryOnce"; value: Outcome } | { tag: "Settled"; value: bigint };
export const QueueResult: Codec<QueueResult>;
export type FrameDef34 = QueueResult;
export type Round = { "advances": Array<[bigint, Option<bigint>]>; "due": Array<number> };
export const Round: Codec<Round>;
export type FrameDef35 = Round;
export type Part = { tag: "Waiting"; values: [number, RoomFullReason] } | { tag: "Complete"; values: [number, Option<number>, RoomUpdate] } | { tag: "Delta"; values: [number, RoomUpdate] };
export const Part: Codec<Part>;
export type FrameDef36 = Part;
export type RoomFullReason = { tag: "RoomSeats" } | { tag: "RosterBytes" } | { tag: "PeerIds" } | { tag: "AdmissionIds" };
export const RoomFullReason: Codec<RoomFullReason>;
export type FrameDef37 = RoomFullReason;
export type RoomUpdate = { "incarnation": [bigint, bigint]; "revision": bigint; "snapshot": boolean; "joined": Array<[number, Caller]>; "states": Array<[number, Option<Uint8Array>]>; "msgs": Array<[number, boolean, Uint8Array]>; "left": Array<number>; "gap": number; "lost": number };
export const RoomUpdate: Codec<RoomUpdate>;
export type FrameDef38 = RoomUpdate;
export type ResumeQueue = { "history": StoreId; "branch": number; "stream": StreamId; "binding": QueueBinding; "epoch": bigint; "settled": Option<bigint>; "allocated": Option<bigint>; "genesis": boolean; "pending": Array<QueuePendingSize> };
export const ResumeQueue: Codec<ResumeQueue>;
export type FrameDef39 = ResumeQueue;
export type QueueBinding = { "generation": [number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number]; "token": [number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number] };
export const QueueBinding: Codec<QueueBinding>;
export type FrameDef40 = QueueBinding;
export type QueuePendingSize = { "slot": number; "argument_bytes": number; "request_bytes": bigint };
export const QueuePendingSize: Codec<QueuePendingSize>;
export type FrameDef41 = QueuePendingSize;
export type QueuePlacementStatus = { tag: "Owned"; values: [bigint, Option<bigint>, Option<bigint>] } | { tag: "OwnershipLost" } | { tag: "HistoryMissing" } | { tag: "InvalidCursor" } | { tag: "QueueFull" } | { tag: "TooEarly"; value: bigint } | { tag: "QueueCapacity"; values: [bigint, bigint, bigint] };
export const QueuePlacementStatus: Codec<QueuePlacementStatus>;
export type FrameDef42 = QueuePlacementStatus;
