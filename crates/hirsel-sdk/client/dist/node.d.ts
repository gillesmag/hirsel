import { type Installation, type InstallationScope, type Lease, type QueueEdits, type Storage, type StreamEdits } from './persistence.js';
export declare class NodeStorage implements Storage {
    readonly version = 7;
    readonly durability: "crash";
    private readonly directory;
    private readonly walPath;
    private readonly imagesPath;
    private cached?;
    constructor(directory: string);
    lock(name: string, wait: boolean): Promise<Lease | null>;
    read(): Promise<Installation | null>;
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
