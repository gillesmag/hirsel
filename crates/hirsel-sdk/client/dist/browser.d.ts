export interface Socket {
    binaryType: string;
    readonly bufferedAmount?: number;
    onopen: ((event?: unknown) => void) | null;
    onmessage: ((event: {
        data: unknown;
    }) => void) | null;
    onclose: ((event: {
        code: number;
        reason?: string;
    }) => void) | null;
    onerror: ((event?: unknown) => void) | null;
    send(data: Uint8Array): void;
    close(code?: number, reason?: string): void;
}
export declare function openBrowserSocket(url: string, protocols: string[]): Socket;
export interface Clock {
    monotonicUs?(): number;
    now(): number;
    random(): number;
    set(fn: () => void, ms: number): unknown;
    clear(id: unknown): void;
}
export declare const defaultClock: Clock;
export declare function afterTurn(fn: () => void): void;
export declare function listenForBrowserWake(wake: () => void): (() => void) | undefined;
