import { SubjectTooLong, type State } from './client-api.js';
import { type Caller, type HttpRequest, type StreamId, type StreamRecord } from './persistence.js';
import type { Refusal } from './protocol/frame.js';
export interface HttpReply {
    status: number;
    body: string;
    applicationError: boolean;
    committed: boolean;
    replayed: boolean;
    position?: string;
}
export interface HttpAttempt extends HttpReply {
    refusal?: string;
    at?: bigint;
    retention?: bigint;
}
export interface HttpOptions {
    url: string;
    fetch?: typeof fetch;
}
export declare function placeHttpPrefix(place: URL): string;
export declare function assertPlaceHttpDestination(place: URL, destination: URL): void;
export declare function resolvePlaceHttpUrl(endpoint: string, path: string): URL;
export declare function bootedRelease(socket: string, http?: HttpOptions): Promise<string | undefined>;
export declare class ReleaseObserver {
    private booted?;
    private serving?;
    deployment?: Uint8Array;
    observe(digest: Uint8Array, options: {
        url: string;
        http?: HttpOptions;
        onRelease?: (booted: string, serving: string) => void;
    }, live: () => boolean): void;
}
export declare const authorization: (credential: Uint8Array | undefined) => string | undefined;
export declare function setHttpContentType(headers: Headers, request: HttpRequest): void;
export declare function sendHttp(options: HttpOptions, credential: Uint8Array | undefined, request: HttpRequest, id: StreamId, p: bigint, caller: Caller, signal: AbortSignal): Promise<HttpAttempt>;
export type HttpVerdict = {
    tag: 'Committed' | 'CredentialLost' | 'ConnectDenied' | 'Fenced' | 'RequestMismatch' | 'HistoryUnavailable';
} | {
    tag: 'SubjectTooLong';
    error: SubjectTooLong;
} | {
    tag: 'Retry';
    proven: boolean;
} | {
    tag: 'Refused';
    refusal: Refusal;
};
export declare function httpVerdict(reply: HttpReply, refusal: string | undefined): HttpVerdict;
export declare function recordHttpRefusal(record: StreamRecord, terminal: boolean): void;
export declare function subjectLengthError(body: string): SubjectTooLong | undefined;
export declare const credentialUsable: (state: State) => state is "Ready" | "Connecting" | "Backoff";
export declare class HttpAuthority {
    private readonly state;
    private readonly bytes;
    private readonly hasCredential;
    private readonly reject;
    private readonly schedule;
    private authority;
    private issued?;
    private readonly waiters;
    constructor(state: () => State, bytes: () => Uint8Array | undefined, hasCredential: boolean, reject: (cause: string, retried: boolean) => Promise<void>, schedule: (work: () => Promise<void>) => Promise<void>);
    stateChanged(state: State): void;
    credential(signal: AbortSignal): Promise<{
        authorization: string | undefined;
        signal: AbortSignal;
        refused: (cause: string, retried: boolean) => Promise<void>;
    }>;
}
