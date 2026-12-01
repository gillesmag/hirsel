import { type Installation, type InstallationScope, type Lease, type QueueEdits, type Storage, type StreamEdits } from './persistence.js';
export declare class MemoryStorage implements Storage {
    readonly version = 7;
    private installation;
    private readonly locks;
    private readonly images;
    private index;
    lock(name: string, wait: boolean): Promise<Lease | null>;
    private lease;
    read(): Promise<Installation | null>;
    write(state: Installation): Promise<void>;
    patch(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits): Promise<boolean>;
    image(key: string): Promise<Uint8Array | null>;
    putImage(key: string, snapshot: Uint8Array, bytesMax: number): Promise<void>;
    clearImages(): Promise<void>;
}
