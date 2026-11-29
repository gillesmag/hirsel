import { type replaceRecords, type Installation, type Lease, type Storage } from './persistence.js';
export declare class MemoryStorage implements Storage {
    private installation;
    private readonly locks;
    lock(name: string, wait: boolean): Promise<Lease | null>;
    private lease;
    read(records?: typeof replaceRecords): Promise<Installation | null>;
    write(state: Installation, records?: typeof replaceRecords): Promise<void>;
}
