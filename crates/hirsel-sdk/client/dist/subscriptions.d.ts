import type { DecodePayload, Occurrence } from './event.js';
import { stageImageValue, type BatchFrame, type Proof, type Sub, type Subscription, type SubscriptionCodec } from './image.js';
import { type FindWant } from './bindings.js';
import type { Content } from './publication.js';
import type { Cover } from './cover.js';
import { RoomMember, SendCredit, type LiveLink, type LiveRoom, type RoomCodec, type RoomHandlers } from './room.js';
import type { Frame, Group, Part, Round, Want } from './protocol/frame.js';
import type { Snapshot } from './persistence.js';
import type { StepEffect } from './protocol/step.js';
export declare class Subscriptions {
    private readonly findWant;
    private readonly link;
    private readonly schedule;
    private readonly removed;
    readonly entries: Set<Sub>;
    readonly rooms: Map<Sub, RoomMember>;
    private readonly instances;
    private readonly holders;
    private readonly handleHolders;
    private readonly shared;
    private readonly sharedKey;
    private readonly codecs;
    private nextCodec;
    private nextHandle;
    private nextWire;
    readonly credit: SendCredit;
    constructor(findWant: FindWant, link: LiveLink, schedule: () => void, removed: (id: number) => void);
    stage(frame: BatchFrame): {
        edits: {
            sub: Sub;
            wire: number;
            edit: ReturnType<typeof stageImageValue>;
            replaced: boolean;
            covers: Map<number, Cover>;
        }[];
        groups: Group[];
        completes: Set<Sub>;
        events: {
            handle: number;
            occurrence: Occurrence<unknown>;
        }[];
    } | undefined;
    commit(batch: NonNullable<ReturnType<Subscriptions['stage']>>): {
        content: Content[];
        seatLosses: (() => void)[];
        subs: Sub[];
    };
    prove(completes: ReadonlySet<Sub>, round: Round | undefined, progress: Proof): void;
    undecided(queue: bigint): void;
    receiveLive(parts: readonly Part[]): {
        parts: Part[];
    } | {
        code: number;
    };
    find(id: number): Sub | undefined;
    /** The handle ids of the interest's live holders, which every unit about the interest names. */
    ids(sub: Sub): number[];
    restore(sub: Sub, snapshot: Snapshot, cover?: ReadonlyMap<number, Cover>): Content[] | undefined;
    subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array, decode?: SubscriptionCodec<V, Slots, Keys>, payload?: DecodePayload<unknown>): Subscription<V, Slots, Keys>;
    /** A handle on the interest in `want` with `args` and `decode`, opening the interest unless a live
     * one has them all. `fresh` is true for a new interest. */
    open<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array, decode?: SubscriptionCodec<V, Slots, Keys>, payload?: DecodePayload<unknown>): {
        handle: Subscription<V, Slots, Keys>;
        sub: Sub;
        fresh: boolean;
    };
    private mint;
    private add;
    private reader;
    /** The live interest a handle holds, or undefined once the handle is released. */
    held(handle: object): Sub | undefined;
    flushRooms(): void;
    room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array, handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys>;
    clear(): {
        handles: number[];
        events: number[];
    };
    remove(sub: Sub): void;
    sendPending(ready: () => boolean, plan: (sub: Sub) => StepEffect | undefined, send: (frame: Frame, operation: bigint) => Promise<void>, exhausted: () => Promise<void>): Promise<void>;
}
