import type {Codec} from './protocol/codec.js';
import type {Frame} from './protocol/frame.js';

type Incoming = {attempt: number; data: unknown[]; bytes: bigint};
type Batch = Extract<Frame, {tag: 'Batch'}>;
interface Receive {
  schedule: (drain: () => Promise<void>) => void;
  frame: (frame: Frame) => Promise<void>;
  settle: (frames: readonly Batch[]) => Promise<void>;
  invalid: () => Promise<void>;
  capacity: (bytes: bigint) => void;
}

// A host command seals the current read-ahead group.
export class Inbox {
  private tail?: Incoming;
  private buffered = 0n;
  private endedAttempt?: number;

  seal(): void { this.tail = undefined; }

  receiver(attempt: number, codec: Codec<Frame>, limit: bigint, receive: Receive): ({data}: {data: unknown}) => void {
    return ({data}) => {
      if (this.endedAttempt === attempt) return;
      const length = data instanceof ArrayBuffer || data instanceof Uint8Array ? data.byteLength : 0;
      const bytes = BigInt(Math.max(1, length));
      const required = this.buffered + bytes;
      if (required > limit) {
        this.endedAttempt = attempt;
        this.seal();
        receive.capacity(required);
        return;
      }
      this.buffered = required;
      if (this.tail?.attempt === attempt) {
        this.tail.data.push(data);
        this.tail.bytes += bytes;
        return;
      }
      const batch: Incoming = {attempt, data: [data], bytes};
      receive.schedule(async () => {
        if (this.tail === batch) this.seal();
        try {
          if (this.endedAttempt !== attempt) await this.drain(batch.data, codec, receive);
        } finally {
          this.buffered -= batch.bytes;
        }
      });
      this.tail = batch;
    };
  }

  private async drain(messages: unknown[], codec: Codec<Frame>, receive: Receive): Promise<void> {
    let adjacent: Batch[] = [];
    const flush = async () => {
      if (adjacent.length > 0) await receive.settle(adjacent);
      adjacent = [];
    };
    for (const message of messages) {
      let frame: Frame;
      try {
        if (!(message instanceof ArrayBuffer) && !(message instanceof Uint8Array)) throw new Error('binary Frame required');
        frame = codec.decode(message instanceof Uint8Array ? message : new Uint8Array(message));
      } catch { await flush(); await receive.invalid(); return; }
      if (frame.tag === 'Batch' && frame.values[1].length === 0 && frame.values[3].length === 0 &&
          frame.values[2].length > 0 && frame.values[2].every(({outcome}) =>
            outcome.tag === 'Returned' || outcome.tag === 'Failed')) {
        adjacent.push(frame);
      } else {
        await flush();
        await receive.frame(frame);
      }
    }
    await flush();
  }
}
