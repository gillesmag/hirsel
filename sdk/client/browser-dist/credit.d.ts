import type { CallCredit, CallItem, Frame, LocalItem, WindowWant } from './protocol/frame.js';
export declare const callsMax = 256;
export declare const callHeader = 12;
export declare const callItemBytes: (arg: Uint8Array) => number;
export declare const localItemBytes: (arg: Uint8Array) => number;
export declare function callBytes(calls: readonly CallItem[], local: readonly LocalItem[]): number;
export declare function encodeCall(calls: readonly CallItem[], local: readonly LocalItem[]): Uint8Array;
export declare class SendWindow {
    readonly epoch: bigint;
    private grant;
    readonly frameMax: number;
    private want;
    private spentCalls;
    private spentBytes;
    constructor(epoch: bigint, grant: CallCredit, frameMax: number, want: WindowWant | undefined);
    apply(epoch: bigint, grant: CallCredit): boolean;
    refused(): void;
    available(): {
        calls: bigint;
        bytes: bigint;
    };
    spend(calls: number, bytes: number): void;
    request(want: WindowWant): Extract<Frame, {
        tag: 'Window';
    }> | undefined;
}
