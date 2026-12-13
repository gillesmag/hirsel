import { readInstallationRows, type Installation, type InstallationRows, type InstallationScope, type Lease, type QueueEdits, type Storage, type StreamEdits } from './persistence.js';
import { NodeKept } from './node-kept.js';
export { KeptImages } from './kept.js';
export { NodeKept } from './node-kept.js';
export declare class NodeStorage implements Storage {
    readonly version = 8;
    readonly durability: "crash";
    private readonly directory;
    private readonly walPath;
    private readonly imagesPath;
    private cached?;
    readonly kept?: NodeKept;
    constructor(directory: string, options?: {
        codeBytesMax?: number;
    });
    lock(name: string, wait: boolean): Promise<Lease | null>;
    read(): Promise<Installation | null>;
    [readInstallationRows](scope: InstallationScope): Promise<InstallationRows | undefined>;
    private load;
    write(state: Installation): Promise<void>;
    patch(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits): Promise<boolean>;
    image(key: string): Promise<Uint8Array | null>;
    putImage(key: string, snapshot: Uint8Array, bytesMax: number): Promise<void>;
    clearImages(): Promise<void>;
    private append;
    private checkpoint;
    private syncDirectory;
}
