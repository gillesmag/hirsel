import type { BatchFrame, Sub } from './image.js';
import { type KernelEvent, type KernelState, type Transition } from './kernel.js';
import type { Completion, Lane, Waiter } from './lanes.js';
import type { Outcome } from './outcome.js';
import type { Done, Frame, LocalDone } from './protocol/frame.js';
import type { Fate as CodecFate, Publication as CodecPublication, RecoveryIdentity } from './protocol/step.js';
import type { Fate, Publication } from './publication.js';
import { type Event, type Phase } from './state.js';
import type { Subscriptions } from './subscriptions.js';
type Update = Extract<Frame, {
    tag: 'Batch' | 'Reset' | 'Live' | 'Ended' | 'SendCredit' | 'LatestPosition';
}>;
export declare function intentBytes(intent: bigint): Uint8Array;
export declare function codecFate({ intent, deliveryVersion, outcome, localRefusal }: Fate): CodecFate;
interface Delivery {
    readonly fate: Fate;
    readonly call?: Waiter;
}
interface Session {
    phase(): Phase;
    state(): KernelState;
    owed(): RecoveryIdentity[];
    run(event: Event): Promise<void>;
    reduce(event: KernelEvent): Transition;
    inspectOutcomes(done: readonly Done[], local: readonly LocalDone[]): ReadonlyMap<bigint, number> | undefined;
    storedAnswers(rows: readonly Done[], version: bigint, seen: Set<Lane>): Completion[];
    complete(done: readonly Completion[]): Promise<void>;
    outcomes(rows: readonly Done[], version: bigint): Promise<void>;
    finishLocal(id: bigint, outcome: Outcome<Uint8Array>, version?: bigint): Promise<void>;
    incompatible(code: number, epoch: number): Promise<void>;
    resubscribe(): Promise<void>;
    pump(): void;
    published(subs: readonly Sub[]): void;
}
export declare class PublicationDriver {
    private readonly subscriptions;
    private readonly session;
    private readonly observers;
    private deliveries?;
    private version?;
    private terminal;
    private cleared;
    constructor(subscriptions: Subscriptions, session: Session);
    observe(listener: (unit: Publication) => void): () => void;
    emit(unit: Publication, frame?: Frame, groups?: Extract<CodecPublication, {
        tag: 'Batch';
    }>['value']['groups'], owed?: RecoveryIdentity[]): void;
    private publishPage;
    end(phase: Phase): void;
    invalidate(): void;
    private capacity;
    rawCapacity(bytes: bigint, epoch: number): Promise<void>;
    receiveAdjacent(frames: readonly BatchFrame[], epoch: number): Promise<void>;
    receive(frame: Update, epoch: number): Promise<void>;
    record(delivery: Delivery): void;
    reject(call: Waiter, error: unknown): void;
    private localOutcomes;
    private takeDeliveries;
    private publishBatch;
    private deliver;
}
export {};
