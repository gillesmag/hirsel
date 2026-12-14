import type { State } from './client-api.js';
import type { PinResult } from './kept.js';
import { type SubscriptionControl } from './image.js';
import { type LocalCodec, type LocalFeed, type Pin, type QueryDescriptor } from './local.js';
import { type PreviewSession } from './signals.js';
/** The client surface a feed reads: the session's intents, Fates and connection state. `Client` is one. */
export interface FeedSession extends PreviewSession {
    readonly state: State;
    observeState(listener: () => void): () => void;
    /** Pins a handle's committed image durably; without it a feed's `pin()` answers `Unsupported`. */
    pin?(handle: object, maxBytes: number | null): Promise<PinResult>;
}
export interface FeedOptions {
    /** A stored intent's arguments as the view's rules take them, from the entry key and the stub's decoding. */
    readonly intentArgs?: (key: string, args: unknown) => unknown;
    /** Prefixes every basis id, to tell installations apart. */
    readonly label?: string;
    readonly onError?: (error: unknown) => void;
}
/** What the generated SDK knows about one subscription: its query, decoded arguments and key and row codecs. */
export interface FeedSpec {
    readonly query: QueryDescriptor;
    readonly args: unknown;
    readonly codec: LocalCodec;
    /** Why a committed value withholds its image (a Place's denial answers `Revoked`), or undefined to publish it. */
    readonly unavailable?: (value: unknown) => string | undefined;
    /** Replaces the session's pin of this handle. */
    readonly pin?: () => Promise<Pin>;
}
export interface LocalFeeds {
    /** Builds the handle's feed and attaches it, so `local(handle)` reads this session's state. Attaching a
     * handle that already has a feed returns that feed unchanged. */
    attach(handle: SubscriptionControl, spec: FeedSpec): LocalFeed;
    feed(handle: SubscriptionControl): LocalFeed | undefined;
    /** Feeds not yet released, and the listeners observing them. */
    readonly open: number;
    readonly observers: number;
    handles(): SubscriptionControl[];
    /** Stops reading the session; every feed then publishes `Ended`. */
    close(): void;
}
/** The kernel side of `local()`: one `LocalFeed` per subscription handle, folded from the session's committed
 * image, cover and Round proof and its stored intents and Fates with the `signals.ts` standing rule. */
export declare function localFeeds(session: FeedSession, { intentArgs, label, onError }?: FeedOptions): LocalFeeds;
