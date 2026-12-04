import type {CallCredit, CallItem, Frame, LocalItem, WindowWant} from './protocol/frame.js';

export const callsMax = 256;
export const callHeader = 12;
export const callItemBytes = (arg: Uint8Array) => 40 + arg.byteLength;
export const localItemBytes = (arg: Uint8Array) => 24 + arg.byteLength;

export function callBytes(calls: readonly CallItem[], local: readonly LocalItem[]): number {
  let bytes = 0;
  for (const item of calls) bytes += callItemBytes(item.arg) + (item.trace.tag === 'Some' ? 25 : 0);
  for (const item of local) bytes += localItemBytes(item.arg) + (item.trace.tag === 'Some' ? 25 : 0);
  return bytes;
}

// The Call envelope has two counted lists, each with a fixed prefix per item.
export function encodeCall(calls: readonly CallItem[], local: readonly LocalItem[]): Uint8Array {
  const bytes = new Uint8Array(callHeader + callBytes(calls, local)), view = new DataView(bytes.buffer);
  view.setUint32(0, 1, true);
  view.setUint32(4, calls.length, true);
  function putTrace(at: number, trace: CallItem['trace']): number {
    if (trace.tag === 'None') return at + 4;
    view.setUint32(at, 1, true);
    bytes.set(trace.value, at + 4);
    return at + 29;
  }
  let at = 8;
  for (const {stream, p, slot, deadline_ms, arg, trace} of calls) {
    view.setBigUint64(at, stream.t, true);
    view.setBigUint64(at + 8, stream.n, true);
    view.setBigUint64(at + 16, p, true);
    view.setUint32(at + 24, slot, true);
    view.setUint32(at + 28, deadline_ms, true);
    view.setUint32(at + 32, arg.byteLength, true);
    bytes.set(arg, at + 36);
    at = putTrace(at + 36 + arg.byteLength, trace);
  }
  view.setUint32(at, local.length, true);
  at += 4;
  for (const {id, slot, deadline_ms, arg, trace} of local) {
    view.setBigUint64(at, id, true);
    view.setUint32(at + 8, slot, true);
    view.setUint32(at + 12, deadline_ms, true);
    view.setUint32(at + 16, arg.byteLength, true);
    bytes.set(arg, at + 20);
    at = putTrace(at + 20 + arg.byteLength, trace);
  }
  return bytes;
}

export class SendWindow {
  private spentCalls = 0n;
  private spentBytes = 0n;

  constructor(readonly epoch: bigint, private grant: CallCredit, readonly frameMax: number, private want: WindowWant | undefined) {}

  apply(epoch: bigint, grant: CallCredit): boolean {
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
