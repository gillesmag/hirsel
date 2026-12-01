import { type Installation, type InstallationScope, type Lease, type QueueEdits, type Storage, type StreamEdits } from './persistence.js';
export declare class MemoryStorage implements Storage {
    readonly version = 7;
    private installation;
    private readonly locks;
    lock(name: string, wait: boolean): Promise<Lease | null>;
    private lease;
    read(): Promise<Installation | null>;
    write(state: Installation): Promise<void>;
    patch(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits): Promise<boolean>;
}
