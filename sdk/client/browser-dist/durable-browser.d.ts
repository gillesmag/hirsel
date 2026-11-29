import { type Storage, type Installation, type Lease } from './persistence.js';
export declare class BrowserStorage implements Storage {
    private name;
    readonly durability: "crash";
    private db?;
    constructor(name?: string);
    lock(name: string, wait: boolean): Promise<Lease | null>;
    private database;
    read(): Promise<Installation | null>;
    write(state: Installation): Promise<void>;
    close(): void;
}
