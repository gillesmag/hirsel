import type {CallCredit, Frame, WindowWant} from './protocol/frame.js';

export const callsMax = 256;
export const callHeader = 12;
export const callItemBytes = (arg: Uint8Array) => 36 + arg.byteLength;
export const localItemBytes = (arg: Uint8Array) => 20 + arg.byteLength;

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
