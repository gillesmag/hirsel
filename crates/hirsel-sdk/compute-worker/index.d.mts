export interface ClockEpoch {
    readonly id: string;
    readonly timeOriginMs: number;
}

export function clockEpoch(id: string): ClockEpoch;
export function translateMonotonicMs(
    timestampMs: number,
    source: ClockEpoch | undefined,
    target: ClockEpoch | undefined,
): number | undefined;

export interface WorkerTime {
    readonly monotonicMs: number;
    readonly wallMs: number;
}

export interface WorkerWake extends WorkerTime {
    readonly packets: Uint8Array[];
    readonly deadlineMs: number | undefined;
    readonly lateByMs: number | undefined;
}

export interface ComputeWorker {
    readonly state: 'running' | 'suspended' | 'closed';
    receive(packet: Uint8Array): 'accepted' | 'oversize' | 'overrun' | 'suspended' | 'closed';
    suspend(): boolean;
    resume(): boolean;
    close(): void;
}

type Returned<T> = {tag: 'Returned'; value: T};

export function openComputeWorker<
    Machine extends {readonly retired: boolean; close(): void},
    Unreturned extends {tag: 'Failed' | 'Refused' | 'Stopped'},
>(options: {
    ingressCapacity: number;
    maxPacketBytes: number;
    entropyBytes: number;
    open(time: WorkerTime, entropy: Uint8Array): Returned<Machine> | Unreturned;
    step(machine: Machine, wake: WorkerWake): number | undefined;
    shutdown?(machine: Machine): void;
}): Returned<ComputeWorker> | Unreturned;
