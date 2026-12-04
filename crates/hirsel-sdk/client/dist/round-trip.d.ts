import type { Clock } from './browser.js';
import type { Codec } from './protocol/codec.js';
import type { Frame } from './protocol/frame.js';
export interface RoundTrip {
    readonly srttUs: number;
    readonly rttvarUs: number;
    readonly minUs: number;
    readonly samples: number;
}
export declare function observeRoundTrip(previous: RoundTrip | undefined, sampleUs: number): RoundTrip;
export declare class LinkProbe {
    private readonly clock;
    private readonly codec;
    private readonly write;
    estimate?: RoundTrip;
    private nonce;
    private sentUs?;
    private timer?;
    constructor(clock: Clock, codec: Codec<Frame>, write: (bytes: Uint8Array) => void);
    private nowUs;
    start(): void;
    stop(): void;
    private send;
    receive(data: unknown): boolean;
}
