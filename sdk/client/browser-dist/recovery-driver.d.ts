import { type Installation, type Lease, type Storage } from './persistence.js';
import type { Caller } from './protocol/frame.js';
import type { Lane, Completion as LaneCompletion } from './lanes.js';
import type { Completion, DriverRequest, StepEffect, StreamState } from './protocol/step.js';
export declare class RecoveryDriver {
    private readonly storage;
    private readonly installation;
    private readonly generation;
    constructor(storage: Storage, installation: bigint, generation: bigint);
    acquire(wait: boolean): Promise<Lease | null>;
    current(streams: Iterable<string>, caller: Caller | null): Promise<Installation | undefined>;
    write(effect: StepEffect, transaction: Installation): Promise<Completion>;
    streams(lanes: Iterable<Lane>, records: Installation['streams'], caller: Caller | null): StreamState[];
    commit(input: {
        state: Installation;
        settlements?: readonly LaneCompletion[];
        lease: bigint;
        streams: StreamState[];
        issue(request: DriverRequest): StepEffect;
        complete(operation: bigint, completion: Completion): Promise<void>;
    }): Promise<void>;
}
