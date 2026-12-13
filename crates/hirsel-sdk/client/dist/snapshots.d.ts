import type { Sub } from './image.js';
import { KeptImages, type Authority } from './kept.js';
import { type Caller, type Snapshot, type Storage } from './persistence.js';
export declare class Snapshots {
    private readonly storage;
    private readonly bytesMax;
    private readonly caller;
    private readonly stored;
    private chain;
    private readonly dirty;
    private flushing;
    private deletions;
    private readonly keys;
    readonly kept: KeptImages;
    constructor(storage: Storage, bytesMax: number, caller: () => Caller | null, stored: (sub: Sub) => boolean, authority: () => Authority);
    private key;
    /** The snapshot of a new handle under the last bound Caller, and a check that it may still be shown. */
    read(sub: Sub): Promise<{
        snapshot: Snapshot;
        valid: () => boolean;
    } | undefined>;
    /** Called after a publication: each handle's image is written once, by the latest write to start. */
    published(subs: Iterable<Sub>): void;
    private flush;
    /** Deletes every snapshot of the installation once the writes already started are done. Kept
     * records become tombstones, and no pin staged before this call can commit after it. */
    clear(): Promise<void>;
}
