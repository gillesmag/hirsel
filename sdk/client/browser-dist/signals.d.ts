import { type Change, type Frozen, type Subscription } from './image.js';
import type { PendingCall, Publications } from './publication.js';
export interface Projection {
    get<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): Frozen<Slots[S]> | undefined;
    put<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>, row: NoInfer<Slots[S]>): void;
    delete<V, Slots extends object, Keys extends Record<keyof Slots, unknown>, S extends keyof Slots>(sub: Subscription<V, Slots, Keys>, slot: S, key: NoInfer<Keys[S]>): void;
    value<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Subscription<V, Slots, Keys>, value: NoInfer<V>): void;
}
/** Session adapter. A tracked reader exposes projections while its source reader stays committed. */
export declare function signals(session: Publications, onError?: (error: unknown) => void): {
    track<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: Subscription<V, Slots, Keys>, receive: (signal: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void): Subscription<V, Slots, Keys>;
    preview<T>(call: PendingCall<T>, project: (projection: Projection) => void): PendingCall<T>;
    close(): void;
};
