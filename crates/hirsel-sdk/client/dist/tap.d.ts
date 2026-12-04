import type { Options, State } from './client-api.js';
import type { KernelEvent, Transition } from './kernel.js';
import { Client } from './live.js';
import { type Want } from './protocol/frame.js';
import { type Publication } from './protocol/step.js';
export declare const recordingFormat = "hirsel.tap.v1";
export declare const reproFormat = "hirsel.repro.v1";
/** `payload` records codec bytes of step inputs and outputs. Only the host that opens the Tap can choose it. */
export type Capture = 'metadata' | 'payload';
export interface TapOptions {
    capture?: Capture;
    /** Entries kept. Older ones fold into the checkpoint (payload) or become a lost range (metadata). */
    ring?: number;
}
export interface Image {
    value: string;
    rows: Record<string, string>;
}
/** The client projection: what the session has published, by handle, and the intents still pending. */
export interface Projection {
    version?: string;
    images: Record<string, Image>;
    pending: string[];
    ended?: string;
}
export interface PageSummary {
    id: string;
    unit: Publication['tag'];
    version?: string;
    handles: number[];
    fates: {
        intent: string;
        outcome: string;
        deliveryVersion?: string;
    }[];
}
export interface Entry {
    sequence: number;
    /** Milliseconds on the client clock. */
    at: number;
    /** The step input, as `Tag.Variant`. Inputs outside `StepInput` are the driver's bookkeeping and carry no bytes. */
    input: string;
    detail?: Record<string, string | number>;
    /** Each effect as `operation:Request.Variant`. */
    effects: string[];
    phase?: string;
    state?: State;
    page?: PageSummary;
    refusal?: string;
    /** Hex of the `StepInput` and `StepOutput` codec bytes. Present only at payload capture. */
    payload?: {
        input?: string;
        output: string;
    };
}
export interface LostRange {
    from: number;
    to: number;
    reason: 'Evicted' | 'Unencodable';
}
export interface Redaction {
    sequence: number;
    field: 'Completed.Credential';
}
export interface Recording {
    format: typeof recordingFormat;
    build: {
        package: 'Hirsel SDK';
        contract: string | null;
        subprotocol: string;
    };
    scope: {
        place: string;
        history?: string;
        principal?: {
            issuer: number;
            subject: string;
        };
    };
    capture: Capture;
    /** The projection after every entry below `sequence`. Absent at metadata capture. */
    checkpoint: {
        sequence: number;
        projection?: Projection;
    };
    /** The next sequence number the Tap would assign. */
    next: number;
    entries: Entry[];
    redactions: Redaction[];
    lost: LostRange[];
}
export interface Diagnostic {
    sequence: number;
    kind: 'IdentityUnknown' | 'IdentityMismatch' | 'Unbound' | 'BindingRevoked' | 'CredentialNeeded' | 'Incompatible' | 'Stopped' | 'WindowRefused';
    message: string;
}
/** Milliseconds on the client clock. A call can end while still waiting for a lane. */
export interface CallTiming {
    intent: string;
    enqueuedAt: number;
    admittedAt?: number;
    outcomeAt: number;
}
/** Applies one published unit. CLIENT-SPEC §2: Complete replaces from empty, Delta edits, Gap and Ended drop. */
export declare function fold(projection: Projection, unit: Publication): void;
/** The recorder behind one tapped client. The host that opened it holds the only reference. */
export declare class Tap {
    private readonly options;
    readonly capture: Capture;
    private readonly ring;
    private readonly clock;
    private readonly entries;
    private readonly folds;
    private readonly checkpoint;
    private readonly current;
    private readonly lost;
    private readonly redactions;
    private readonly noted;
    private readonly timings;
    private readonly open;
    private readonly intents;
    private readonly handles;
    private readonly listeners;
    private next;
    private prior?;
    private state;
    private closeCode?;
    /** @internal */
    constructor(options: Options, { capture, ring }?: TapOptions);
    /** @internal Called by the tapped client after each kernel step. It never changes the result. */
    record(input: KernelEvent, result: Transition): void;
    private encode;
    private lose;
    private evict;
    private note;
    private diagnoseIdentity;
    private diagnoseState;
    /** A copy of the recording as plain JSON values. */
    recording(): Recording;
    diagnostics(): Diagnostic[];
    /** Reports each later diagnostic. */
    watch(listener: (diagnostic: Diagnostic) => void): () => void;
    callTimings(): CallTiming[];
    exportRepro(evidence?: Evidence): Repro;
    /** A read-only handle for a local reader, limited to `grant`. The grant never widens. */
    observe(grant: ObserveGrant): Observe;
    private answer;
}
export type ObserveField = 'state' | 'timeline' | 'pending' | 'arguments' | 'images';
export interface ObserveGrant {
    entries: readonly Want[];
    fields: readonly ObserveField[];
}
export type Denial = 'PrivateEntry' | 'PrivateField' | 'Credential' | 'StorageArguments' | 'CaptureEscalation' | 'Mutation';
export type ObserveResult = {
    tag: 'Ok';
    value: unknown;
} | {
    tag: 'Denied';
    reason: Denial;
};
export type ObserveQuery = {
    read: 'state';
} | {
    read: 'timeline';
    after?: number;
} | {
    read: 'pending';
    arguments?: boolean;
} | {
    read: 'image';
    handle: number;
};
/** Observe reads and nothing else: it holds no client, command or credential, so it has no way to call. */
export declare class Observe {
    #private;
    /** The whole tool surface a local server may list for this handle. */
    static readonly tools: readonly ["read"];
    /** @internal */
    constructor(answer: (query: unknown) => ObserveResult);
    read(query: ObserveQuery): ObserveResult;
}
export interface Hole {
    from: number;
    to: number;
    reason: LostRange['reason'] | 'MissingStart' | 'CaptureLevel' | 'Malformed';
}
export type ProjectionVerdict = {
    tag: 'Complete';
    projection: Projection;
} | {
    tag: 'Partial';
    holes: Hole[];
    timeline: {
        sequence: number;
        input: string;
    }[];
};
/** Grade 1. Folds the checkpoint and every recorded page into a projection, or names what is missing. */
export declare function replay(recording: Recording): ProjectionVerdict;
/** What only another party can supply. A client capture never produces either. */
export interface Evidence {
    /** Grade 2: the scenario verdict of a `sim.world` run of this capture over a starting Store fixture. */
    world?: {
        fixture: string;
        driver: string;
        verdict: string;
        concurrentWriters: 'Recorded' | 'Missing';
    };
    /** Grade 3: an operator-sealed serving tape and the verdict of its own replay. */
    serving?: {
        tape: string;
        verdict: string;
    };
}
export type GradeVerdict<T> = ({
    tag: 'Established';
} & T) | {
    tag: 'Unsupported';
    reason: string;
};
export interface Repro {
    format: typeof reproFormat;
    /** The highest grade the attached evidence establishes. 0 is a partial timeline. */
    grade: 0 | 1 | 2 | 3;
    recording: Recording;
    projection: ProjectionVerdict;
    world: GradeVerdict<NonNullable<Evidence['world']>>;
    serving: GradeVerdict<NonNullable<Evidence['serving']>>;
}
export declare function exportRepro(recording: Recording, evidence?: Evidence): Repro;
/** Opens a live client whose kernel step is recorded. The client behaves as `Client.open` makes it. */
export declare function open(options: Options, tap?: TapOptions): Promise<{
    client: Client;
    tap: Tap;
}>;
