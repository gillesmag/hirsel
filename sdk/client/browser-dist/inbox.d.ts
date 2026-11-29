import type { Codec } from './protocol/codec.js';
import type { Frame } from './protocol/frame.js';
type Batch = Extract<Frame, {
    tag: 'Batch';
}>;
interface Receive {
    schedule: (drain: () => Promise<void>) => void;
    frame: (frame: Frame) => Promise<void>;
    settle: (frames: readonly Batch[]) => Promise<void>;
    invalid: () => Promise<void>;
    capacity: (bytes: bigint) => void;
}
export declare class Inbox {
    private tail?;
    private buffered;
    private endedAttempt?;
    seal(): void;
    receiver(attempt: number, codec: Codec<Frame>, limit: bigint, receive: Receive): ({ data }: {
        data: unknown;
    }) => void;
    private drain;
}
export {};
