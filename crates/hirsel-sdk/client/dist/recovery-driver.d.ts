import { type Installation, type InstallationScope, type Lease, type QueueEdits, type Storage, type StreamEdits } from './persistence.js';
import type { Caller } from './protocol/frame.js';
import type { Lane } from './lanes.js';
import type { Completion, DriverRequest, StepEffect, StreamState } from './protocol/step.js';
export declare class RecoveryDriver {
    private readonly storage;
    private readonly scope;
    constructor(storage: Storage, scope: InstallationScope);
    acquire(wait: boolean): Promise<Lease | null>;
    current(streams: Iterable<string>, caller: Caller | null): Promise<Installation | undefined>;
    streams(lanes: Iterable<Lane>, records: StreamEdits, caller: Caller | null): StreamState[];
    commit(input: {
        state: Installation;
        lease: bigint;
        streams: StreamState[];
        issue(request: DriverRequest): StepEffect;
        complete(operation: bigint, completion: Completion): Promise<void>;
    }): Promise<void>;
    patch(streams: StreamEdits, queue?: QueueEdits): Promise<boolean>;
}
