import type { Sub } from './image.js';
import { KeptImages, type Artifact, type Authority, type Basis, type PinResult } from './kept.js';
import type { Cover } from './cover.js';
import { type Caller, type Snapshot, type Storage } from './persistence.js';
export interface Offline {
    readonly release: readonly Artifact[];
    basis(): Basis | undefined;
}
export interface Found {
    snapshot: Snapshot;
    cover?: ReadonlyMap<number, Cover>;
    valid: () => boolean;
}
export declare class Snapshots {
    private readonly storage;
    private readonly bytesMax;
    private readonly caller;
    private readonly stored;
    private readonly offline;
    private chain;
    private readonly dirty;
    private flushing;
    private deletions;
    private readonly keys;
    private pins;
    readonly kept: KeptImages;
    constructor(storage: Storage, bytesMax: number, caller: () => Caller | null, stored: (sub: Sub) => boolean, authority: () => Authority, offline: Offline);
    private key;
    /** The image a handle reopens with under the last bound Caller, and a check that it may still be
     * shown. Only a pinned interest's kept record answers when `kept` is set. */
    read(sub: Sub, kept?: boolean): Promise<Found | undefined>;
    /** Pins the interest's current image: a stored record of the same key keeps its pin identity.
     * It runs in the snapshot chain and takes the image it finds there, so a refresh of the same
     * record neither races it nor follows it with an older image. */
    pin(sub: Sub, maxBytes: number | null): Promise<PinResult>;
    private commit;
    private stage;
    private progress;
    /** Called after a publication: each handle's image is written once, by the latest write to start. */
    published(subs: Iterable<Sub>): void;
    private flush;
    /** Deletes every snapshot of the installation once the writes already started are done. Kept
     * records become tombstones, and no pin staged before this call can commit after it. */
    clear(): Promise<void>;
}
