import type {Caller, StreamId} from './persistence.js';

// The wire frames and the values they carry (hirsel.7).
export type Option<T> = {tag: 'None'} | {tag: 'Some'; value: T};
export type Recovery = {tag: 'Recovered' | 'Unrecovered' | 'Participating'};
export interface Want {
  readonly identity: Uint8Array; readonly args_fp: bigint; readonly result_fp: bigint; readonly recovery: Option<Recovery>;
}
export interface WindowWant {calls: number; byte_count: bigint; head_bytes: number}
export interface Grant {calls: bigint; byte_count: bigint; share_calls: number; share_bytes: bigint}
export interface CallItem {stream: StreamId; p: bigint; slot: number; deadline_ms: number; arg: Uint8Array}
export interface LocalItem {id: bigint; slot: number; deadline_ms: number; arg: Uint8Array}
export interface Room { requested: bigint; available: bigint }
export type Fault = {tag: 'Raised'; value: number} | {tag: 'OutOfBytes'; value: Room}
  | {tag: 'OutOfTime'; value: bigint} | {tag: 'Gone'} | {tag: 'Conflict'; value: string};
export type Refusal = {tag: 'NoEntry' | 'Overloaded' | 'Deadline' | 'NotAllowed' | 'RequestMismatch' | 'HistoryUnavailable'}
  | {tag: 'Malformed'; value: {kind: number; at: bigint}} | {tag: 'Budget'; value: Room}
  | {tag: 'StreamFuture'; value: bigint};
export type WireOutcome<R> = {tag: 'Returned'; value: R} | {tag: 'Failed'; value: Fault}
  | {tag: 'Refused'; value: Refusal} | {tag: 'Abandoned' | 'InDoubt'};
export type Outcome<R> = WireOutcome<R> | {tag: 'LocallyUnknown' | 'RequestMismatch'};
export interface SlotRow { slot: number; key: Uint8Array; value: Option<Uint8Array> }
export interface GroupEvent { order: number; payload: Uint8Array }
// One subscription's content in a Batch. A Complete replaces the image from empty. A Delta
// changes it, carries the value only when it changed, and alone carries events.
export type Group = {tag: 'Complete'; values: [number, Uint8Array, SlotRow[]]}
  | {tag: 'Delta'; values: [number, Option<Uint8Array>, SlotRow[], GroupEvent[]]};
export interface Done {stream: StreamId; p: bigint; outcome: Outcome<Uint8Array>}
export interface LocalDone {id: bigint; outcome: Outcome<Uint8Array>}
export type Entry = {tag: 'Ready'; value: number} | {tag: 'Resolve'; values: [number, Uint8Array]} | {tag: 'Gone'};
export type PartKind = {tag: 'Complete'; value: Option<number>} | {tag: 'Delta'; value: boolean};
export interface Part {
  sub: number; kind: PartKind;
  incarnation: [bigint, bigint]; revision: bigint; snapshot: boolean;
  joined: [number, Caller][];
  states: [number, Option<Uint8Array>][]; msgs: [number, boolean, Uint8Array][];
  left: number[]; gap: number; lost: number;
}
export type Frame = {tag: 'Hello'; values: [Option<Uint8Array>, Want[], WindowWant]}
  | {tag: 'Call'; values: [CallItem[], LocalItem[]]}
  | {tag: 'Subscribe'; values: [number, number, Uint8Array, Option<Uint8Array>]}
  | {tag: 'Unsubscribe'; value: number}
  | {tag: 'Welcome'; values: [Caller, bigint, Grant, number, bigint, Uint8Array, string, bigint, bigint, bigint]}
  | {tag: 'Placed'; value: Entry}
  | {tag: 'Batch'; values: [bigint, Group[], Done[], LocalDone[]]}
  | {tag: 'Ended'; values: [number, WireOutcome<Uint8Array>]}
  | {tag: 'Reset'; values: [bigint, Done[], LocalDone[]]}
  | {tag: 'Set'; values: [number, Option<Uint8Array>]}
  | {tag: 'Send'; values: [number, Option<number>, Uint8Array]}
  | {tag: 'Live'; value: Part[]}
  | {tag: 'Window'; values: [bigint, WindowWant, bigint, bigint]}
  | {tag: 'Credit'; values: [bigint, Grant]}
  | {tag: 'WindowRefused'; values: [bigint, number, number]};
export interface Codec { encode(frame: Frame): Uint8Array; decode(bytes: Uint8Array): Frame }
export type SubscriptionEnd = Extract<Frame, {tag: 'Ended'}>['values'][1];

export const callsMax = 256;
export const callHeader = 12;
export const callItemBytes = (arg: Uint8Array) => 36 + arg.byteLength;
export const localItemBytes = (arg: Uint8Array) => 20 + arg.byteLength;

export class SendWindow {
  private spentCalls = 0n;
  private spentBytes = 0n;

  constructor(readonly epoch: bigint, private grant: Grant, readonly frameMax: number, private want: WindowWant | undefined) {}

  apply(epoch: bigint, grant: Grant): boolean {
    if (epoch !== this.epoch || grant.calls < this.grant.calls || grant.byte_count < this.grant.byte_count) return false;
    this.grant = grant;
    return true;
  }

  refused(): void { this.want = undefined; }

  available(): {calls: bigint; bytes: bigint} {
    return {calls: this.grant.calls - this.spentCalls, bytes: this.grant.byte_count - this.spentBytes};
  }

  spend(calls: number, bytes: number): void {
    const room = this.available();
    if (BigInt(calls) > room.calls || BigInt(bytes) > room.bytes || bytes + callHeader > this.frameMax)
      throw new RangeError('Call credit exceeded');
    this.spentCalls += BigInt(calls);
    this.spentBytes += BigInt(bytes);
  }

  request(want: WindowWant): Extract<Frame, {tag: 'Window'}> | undefined {
    const changed = want.calls !== this.want?.calls || want.byte_count !== this.want?.byte_count || want.head_bytes !== this.want?.head_bytes;
    const room = this.available();
    const keepCalls = BigInt(Math.min(want.calls, this.grant.share_calls));
    const keepBytes = want.byte_count < this.grant.share_bytes ? want.byte_count : this.grant.share_bytes;
    const calls = room.calls > keepCalls ? room.calls - keepCalls : 0n;
    const bytes = room.bytes > keepBytes ? room.bytes - keepBytes : 0n;
    if (!changed && calls === 0n && bytes === 0n) return;
    this.spentCalls += calls;
    this.spentBytes += bytes;
    this.want = want;
    return {tag: 'Window', values: [this.epoch, want, this.spentCalls, this.spentBytes]};
  }
}

type Incoming = {epoch: number; data: unknown[]};
interface Receive {
  schedule: (run: () => Promise<void>) => void;
  frame: (frame: Frame) => Promise<void>;
  invalid: () => Promise<void>;
  unobserved: () => boolean;
}

// Neighboring socket messages can share a completion write while they wait for
// the client queue. An intervening client job closes the group.
export class Inbox {
  private tail?: Incoming;

  seal(): void { this.tail = undefined; }

  receiver(epoch: number, codec: Codec, receive: Receive): ({data}: {data: unknown}) => void {
    return ({data}) => {
      if (this.tail?.epoch === epoch) { this.tail.data.push(data); return; }
      const batch = {epoch, data: [data]};
      receive.schedule(async () => {
        if (this.tail === batch) this.seal();
        await this.drain(batch.data, codec, receive);
      });
      this.tail = batch;
    };
  }

  private async drain(messages: unknown[], codec: Codec, receive: Receive): Promise<void> {
    let version: bigint | undefined, done: Done[] = [];
    const flush = async () => {
      if (version !== undefined) await receive.frame({tag: 'Batch', values: [version, [], done, []]});
      version = undefined; done = [];
    };
    for (const message of messages) {
      let frame: Frame;
      try {
        if (!(message instanceof ArrayBuffer) && !(message instanceof Uint8Array)) throw new Error('binary Frame required');
        frame = codec.decode(message instanceof Uint8Array ? message : new Uint8Array(message));
      } catch { await flush(); await receive.invalid(); return; }
      // Preserve every boundary where an image, a refusal or a callback can
      // observe the version between these calls.
      if (frame.tag === 'Batch' && receive.unobserved() && frame.values[1].length === 0 &&
          frame.values[3].length === 0 && frame.values[2].every(({outcome}) =>
            outcome.tag === 'Returned' || outcome.tag === 'Failed')) {
        version = frame.values[0];
        for (const row of frame.values[2]) done.push(row);
      } else {
        await flush();
        await receive.frame(frame);
      }
    }
    await flush();
  }
}
