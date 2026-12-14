import { type Change, type Frozen, type Proof, type Subscription } from './image.js';
import type { PendingIntent } from './protocol/step.js';
import { type Publications } from './publication.js';
export interface Projection {
    get<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): Frozen<Slots[S]> | undefined;
    put<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>, row: NoInfer<Slots[S]>): void;
    delete<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): void;
    value<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Subscription<V, Slots, Keys>, value: NoInfer<V>): void;
}
export type Standing = 'open' | 'decided' | 'withheld';
export interface Folded {
    readonly id: bigint;
    readonly order: bigint;
    readonly queue: bigint;
    position?: bigint;
    sent: boolean;
    decided: boolean;
}
export declare function standing(intent: Folded, proof: Proof | undefined, current: boolean, blocked: boolean): Standing | undefined;
/** A tracked handle with the same entry and arguments as `handle`, or `handle` tracked. */
export type Live = <V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(handle: Subscription<V, Slots, Keys>) => Subscription<V, Slots, Keys>;
export type PreviewFn = (args: any, projection: Projection, live: Live) => void;
export interface SignalOptions {
    readonly previews?: Readonly<Record<string, PreviewFn>>;
    readonly onError?: (error: unknown) => void;
}
export interface PreviewSession extends Publications {
    pending(access: 'arguments'): PendingIntent[];
    decodeIntent(intent: PendingIntent): {
        key: string;
        args: unknown;
    } | undefined;
    observeIntents(listener: () => void): () => void;
}
/** Session adapter. A tracked reader exposes projections while its source reader stays committed.
 * Every unsettled stored intent of an entry in `options.previews`, submitted here or restored from
 * storage, is projected in submission order; any other intent shows only as pending. */
export declare function signals(session: PreviewSession, { previews: registry, onError }?: SignalOptions): {
    track<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Subscription<V, Slots, Keys>, receive: (signal: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void): Subscription<V, Slots, Keys>;
    close(): void;
};
