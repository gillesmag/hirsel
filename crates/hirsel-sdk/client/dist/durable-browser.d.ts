import { type Storage, type Installation, type InstallationScope, type Lease, type QueueEdits, type StreamEdits } from './persistence.js';
export declare const BROWSER_STORAGE_VERSION = 3;
export declare function eraseBrowserStorage(name?: string): Promise<void>;
export declare class BrowserStorage implements Storage {
    private name;
    readonly version = 8;
    readonly durability: "crash";
    private db?;
    constructor(name?: string);
    lock(name: string, wait: boolean): Promise<Lease | null>;
    private database;
    read(): Promise<Installation | null>;
    write(state: Installation): Promise<void>;
    patch(scope: InstallationScope, streams: StreamEdits, intents: QueueEdits): Promise<boolean>;
    image(key: string): Promise<Uint8Array | null>;
    putImage(key: string, snapshot: Uint8Array, bytesMax: number): Promise<void>;
    clearImages(): Promise<void>;
    close(): void;
}
