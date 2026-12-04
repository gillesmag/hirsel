import { type FindWant } from './bindings.js';
import { Frame, type StorePosition, type StreamId, type Want, type WindowWant } from './protocol/frame.js';
import type { Budget, Capability, Completion, DriverRequest, IntentPhase, Open, PendingIntent, Publication, RecoveryIdentity, Scope, StepEffect, StepInput, StepOutput, StreamState } from './protocol/step.js';
import { type Action, type Event, type Phase, type StepContext } from './state.js';
export { Frame } from './protocol/frame.js';
export { Fate, HostCommand, Publication, PullResult, StepEffect, StepInput, StepOutput, clientContractDigest } from './protocol/step.js';
export type { Budget, Capability, Completion, DriverRequest, EndReason, Open, PendingIntent, StoreRequest } from './protocol/step.js';
interface Head {
    readonly unit: Publication;
    readonly cost: Budget;
}
interface Operation {
    readonly request: DriverRequest;
    readonly epoch: number;
}
export interface KernelState {
    readonly bindings: StepContext;
    readonly identity: Pick<Scope, 'place' | 'history'>;
    readonly capabilities: readonly Capability['tag'][];
    readonly phase: Phase;
    readonly positionDomain?: Omit<StorePosition, 'version'>;
    readonly bookmark?: StorePosition;
    readonly queue: readonly Head[];
    readonly held: ReadonlyMap<bigint, Budget>;
    readonly charged: Budget;
    readonly page: bigint;
    readonly operation: bigint;
    readonly operations: ReadonlyMap<bigint, Operation>;
    readonly attempt?: bigint;
    readonly lease?: bigint;
    readonly scope?: Scope;
    readonly streams: readonly StreamState[];
    readonly open?: Open;
    readonly ended: boolean;
    readonly order: bigint;
    readonly wants: Want[];
    readonly findWant: FindWant;
    readonly demand: WindowWant;
    readonly handles: ReadonlyMap<number, {
        id?: number;
        slot: number;
        args: Uint8Array;
    }>;
    readonly nextWire: number;
    readonly pending: ReadonlyMap<bigint | string, PendingIntent>;
    readonly pendingBytes: bigint;
    readonly stored: Budget;
    readonly bounds: Budget;
    readonly latest?: StreamId;
}
export declare const defaultQueueBounds: Budget;
export declare function initialState(bindings: StepContext, capabilities: readonly Capability['tag'][], wants?: Want[], identity?: Pick<Scope, 'place' | 'history'>, bounds?: Budget): KernelState;
export type KernelEvent = StepInput | {
    tag: 'Phase';
    event: Event;
} | {
    tag: 'Request';
    request: DriverRequest;
} | {
    tag: 'Demand';
    value: WindowWant;
} | {
    tag: 'RetireInstances';
} | {
    tag: 'IntentPhases';
    updates: readonly {
        intent: bigint;
        phase: IntentPhase;
    }[];
} | {
    tag: 'Restore';
    intent: PendingIntent;
} | {
    tag: 'Forget';
    intents?: readonly bigint[];
} | {
    tag: 'Offer';
    unit: Publication;
    frame?: Frame;
    owed?: RecoveryIdentity[];
} | {
    tag: 'Overflow';
    required: Budget;
    owed?: RecoveryIdentity[];
};
export type SessionAction = (Action & {
    readonly effect?: StepEffect;
}) | {
    tag: 'ReadWelcomeClock';
    effect: StepEffect;
};
export interface Transition extends StepOutput {
    readonly state: KernelState;
    readonly actions: readonly SessionAction[];
    readonly completed?: Completion;
}
export declare function frameCost(frame: Frame): Budget;
export declare function frameFits(state: KernelState, frame: Frame): boolean;
export declare function pendingIntents(state: KernelState, includeArguments: boolean): ({
    intent: Uint8Array<ArrayBuffer>;
    queue: Uint8Array<ArrayBuffer>;
    order: bigint;
    entry: Want;
    phase: IntentPhase;
} | {
    arguments: Uint8Array<ArrayBuffer>;
    intent: Uint8Array<ArrayBuffer>;
    queue: Uint8Array<ArrayBuffer>;
    order: bigint;
    entry: Want;
    phase: IntentPhase;
})[];
/** Pure transition. Operations and held pages belong to one session. */
export declare function step(state: KernelState, input: KernelEvent): Transition;
