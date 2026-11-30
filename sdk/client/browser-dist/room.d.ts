import type { Clock } from './browser.js';
import type { Caller } from './persistence.js';
import type { Subscription } from './image.js';
import type { Frame, Part, RoomFullReason, Row as SlotRow } from './protocol/frame.js';
export type { RoomFullReason } from './protocol/frame.js';
export type PeerId = number;
export interface ValueCodec<T> {
    encode(value: T): Uint8Array;
    decode(bytes: Uint8Array): T;
}
export interface RoomCodec<S, M> {
    state: ValueCodec<S>;
    message: ValueCodec<M>;
    peers: number;
    spokes: number;
    stateMax: number;
    messageMax: number;
}
export interface RoomPeer<S> {
    readonly caller: Caller;
    readonly state: S | undefined;
}
export interface RoomPlayout<S> {
    tick(state: S): number | bigint;
    rate: number;
    minDelayUs: number;
}
export interface RoomSample<S> {
    readonly before: S;
    readonly after: S;
    readonly fraction: number;
    readonly pastUs: number;
    readonly stale: boolean;
}
export interface RoomPeersChange {
    readonly incarnation: string;
    readonly revision: bigint | undefined;
    readonly renewed: boolean;
    readonly selfChanged: boolean;
    readonly joined: readonly PeerId[];
    readonly left: readonly PeerId[];
    readonly set: readonly PeerId[];
}
export interface RoomHandlers<S, M> {
    onPeers?: (peers: ReadonlyMap<PeerId, RoomPeer<S>>, change: RoomPeersChange) => void;
    onSeat?: (self: PeerId | undefined, previous: PeerId | undefined) => void;
    onMessage?: (from: PeerId, message: M, direct: boolean) => void;
    /** Runs before any onMessage callback for the same Part. */
    onGap?: (dropped: number) => void;
    onLost?: (dropped: number) => void;
    onFull?: (reason: RoomFullReason) => void;
}
export interface LiveRoom<S, M, V = Uint8Array, Slots extends object = Record<number, SlotRow>, Keys extends Record<keyof Slots, unknown> = Record<keyof Slots, Uint8Array>> extends Subscription<V, Slots, Keys> {
    readonly self: PeerId | undefined;
    readonly full: boolean;
    readonly incarnation: string | undefined;
    readonly revision: bigint | undefined;
    playout(options: RoomPlayout<S>): void;
    sample(peer: PeerId, nowUs: number): RoomSample<S> | undefined;
    peers(): ReadonlyMap<PeerId, RoomPeer<S>>;
    set(state: S | undefined): void;
    send(message: M, to?: PeerId): void;
    leave(): void;
}
export declare class SendCredit {
    private total;
    private sent;
    raise(total: bigint): void;
    take(): boolean;
    reset(): void;
}
export interface LiveLink {
    ready(): boolean;
    backlog(): number;
    pacing: RoomPacing;
    write(frame: Frame): void;
    clock: Pick<Clock, 'set' | 'clear' | 'monotonicUs'>;
}
export type Decoded = [states: [number, unknown, number | undefined][], msgs: [number, unknown, boolean][]];
export declare function incarnationHex([low, high]: [bigint, bigint]): string;
export interface RoomPacing {
    readonly checkMs: number;
    readonly threshold: number;
}
export declare class RoomMember {
    private readonly codec;
    private readonly handlers;
    private readonly link;
    private readonly sub;
    private readonly credit;
    self?: number;
    full: boolean;
    incarnation?: string;
    revision?: bigint;
    readonly peers: Map<number, RoomPeer<unknown>>;
    private options?;
    private readonly tracks;
    private unconfirmed?;
    private stored?;
    private owed;
    private join;
    private timer?;
    constructor(codec: RoomCodec<unknown, unknown>, handlers: RoomHandlers<unknown, unknown>, link: LiveLink, sub: {
        readonly wireId?: number;
        readonly handle: number;
        readonly active: boolean;
    }, credit: SendCredit);
    decode(part: Part): Decoded;
    apply(part: Part, [states, msgs]: Decoded): void;
    end(): void;
    regrant(join: boolean): void;
    clearMembership(): (() => void) | undefined;
    playout(options: RoomPlayout<unknown>): void;
    drop(): void;
    flush(): void;
    set(state: unknown): void;
    send(message: unknown, to?: PeerId): void;
    handle<T extends {
        unsubscribe(): void;
    }>(base: T): T;
}
