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
export type Frame = { tag: "Hello"; values: [Array<Want>, WindowWant, Option<StorePosition>] } | { tag: "Call"; values: [Array<CallItem>, Array<LocalItem>] } | { tag: "Subscribe"; values: [number, number, Uint8Array, Option<Uint8Array>, Option<Freshness>, Option<Context>] } | { tag: "Unsubscribe"; value: number } | { tag: "Welcome"; values: [Caller, bigint, CallCredit, number, bigint, Uint8Array, string, bigint, bigint, bigint, StoreId, number] } | { tag: "Placed"; value: Entry } | { tag: "Batch"; values: [bigint, Server, bigint, Array<Group>, Array<Done>, Array<LocalDone>] } | { tag: "Ended"; values: [number, Outcome] } | { tag: "Reset"; values: [bigint, Server, bigint, Array<Done>, Array<LocalDone>] } | { tag: "Set"; values: [number, Option<Uint8Array>] } | { tag: "Send"; values: [number, Option<number>, Uint8Array] } | { tag: "Live"; value: Array<Part> } | { tag: "Window"; values: [bigint, WindowWant, bigint, bigint] } | { tag: "Credit"; values: [bigint, CallCredit] } | { tag: "WindowRefused"; values: [bigint, number, number] } | { tag: "SubjectTooLong"; values: [bigint, bigint] } | { tag: "SendCredit"; value: bigint } | { tag: "Ping"; value: bigint } | { tag: "Pong"; value: bigint } | { tag: "Latest"; value: StreamId } | { tag: "LatestPosition"; values: [StreamId, Option<[bigint, Uint8Array]>] } | { tag: "RefusedOpen"; value: Refusal };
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
export type CallItem = { "stream": StreamId; "p": bigint; "slot": number; "deadline_ms": number; "arg": Uint8Array; "trace": Option<Context> };
export const CallItem: Codec<CallItem>;
export type FrameDef6 = CallItem;
export type StreamId = { "t": bigint; "n": bigint };
export const StreamId: Codec<StreamId>;
export type FrameDef7 = StreamId;
export type Context = [number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number, number];
export const Context: Codec<Context>;
export type FrameDef8 = Context;
export type LocalItem = { "id": bigint; "slot": number; "deadline_ms": number; "arg": Uint8Array; "trace": Option<Context> };
export const LocalItem: Codec<LocalItem>;
export type FrameDef9 = LocalItem;
export type Freshness = { tag: "Primary" } | { tag: "AtLeast"; value: StorePosition } | { tag: "BoundedStale"; value: bigint };
export const Freshness: Codec<Freshness>;
export type FrameDef10 = Freshness;
export type Caller = { "issuer": number; "subject": Uint8Array };
export const Caller: Codec<Caller>;
export type FrameDef11 = Caller;
export type CallCredit = { "calls": bigint; "byte_count": bigint; "share_calls": number; "share_bytes": bigint };
export const CallCredit: Codec<CallCredit>;
export type FrameDef12 = CallCredit;
export type Entry = { tag: "Ready"; value: number } | { tag: "Resolve"; values: [number, Uint8Array] } | { tag: "Gone" };
export const Entry: Codec<Entry>;
export type FrameDef13 = Entry;
export type Server = { tag: "Holder" } | { tag: "Reader" };
export const Server: Codec<Server>;
export type FrameDef14 = Server;
export type Group = { tag: "Complete"; values: [number, Uint8Array, Array<Row>] } | { tag: "Delta"; values: [number, Option<Uint8Array>, Array<Row>, Array<GroupEvent>] };
export const Group: Codec<Group>;
export type FrameDef15 = Group;
export type Row = { "slot": number; "key": Uint8Array; "value": Option<Uint8Array> };
export const Row: Codec<Row>;
export type FrameDef16 = Row;
export type GroupEvent = { "order": number; "payload": Uint8Array };
export const GroupEvent: Codec<GroupEvent>;
export type FrameDef17 = GroupEvent;
export type Done = { "stream": StreamId; "p": bigint; "outcome": Outcome };
export const Done: Codec<Done>;
export type FrameDef18 = Done;
export type Outcome = { tag: "Returned"; value: Uint8Array } | { tag: "Failed"; value: Fault } | { tag: "Refused"; value: Refusal } | { tag: "Abandoned" } | { tag: "InDoubt" };
export const Outcome: Codec<Outcome>;
export type FrameDef19 = Outcome;
export type Fault = { tag: "Raised"; value: number } | { tag: "OutOfBytes"; value: Room } | { tag: "OutOfTime"; value: bigint } | { tag: "Gone" } | { tag: "Conflict"; value: string } | { tag: "ReplyMax"; value: ReplyOver };
export const Fault: Codec<Fault>;
export type FrameDef20 = Fault;
export type Room = { "requested": bigint; "available": bigint };
export const Room: Codec<Room>;
export type FrameDef21 = Room;
export type ReplyOver = { "reply_max": bigint; "size": bigint };
export const ReplyOver: Codec<ReplyOver>;
export type FrameDef22 = ReplyOver;
export type Refusal = { tag: "NoEntry" } | { tag: "Malformed"; value: Bad } | { tag: "Overloaded" } | { tag: "Deadline" } | { tag: "Budget"; value: Room } | { tag: "NotAllowed" } | { tag: "RequestMismatch" } | { tag: "HistoryUnavailable" } | { tag: "StreamFuture"; value: bigint } | { tag: "Behind"; value: StorePosition } | { tag: "RoomMembershipQuota"; value: number };
export const Refusal: Codec<Refusal>;
export type FrameDef23 = Refusal;
export type Bad = { "kind": number; "at": bigint };
export const Bad: Codec<Bad>;
export type FrameDef24 = Bad;
export type LocalDone = { "id": bigint; "outcome": Outcome };
export const LocalDone: Codec<LocalDone>;
export type FrameDef25 = LocalDone;
export type Part = { "sub": number; "kind": PartKind; "incarnation": [bigint, bigint]; "revision": bigint; "snapshot": boolean; "joined": Array<[number, Caller]>; "states": Array<[number, Option<Uint8Array>]>; "msgs": Array<[number, boolean, Uint8Array]>; "left": Array<number>; "gap": number; "lost": number };
export const Part: Codec<Part>;
export type FrameDef26 = Part;
export type PartKind = { tag: "Complete"; value: Option<number> } | { tag: "Delta" } | { tag: "Waiting"; value: RoomFullReason };
export const PartKind: Codec<PartKind>;
export type FrameDef27 = PartKind;
export type RoomFullReason = { tag: "RoomSeats" } | { tag: "RosterBytes" } | { tag: "PeerIds" } | { tag: "AdmissionIds" };
export const RoomFullReason: Codec<RoomFullReason>;
export type FrameDef28 = RoomFullReason;
