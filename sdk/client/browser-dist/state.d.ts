import type { Frame, StorePosition } from './protocol/frame.js';
type Welcome = Extract<Frame, {
    tag: 'Welcome';
}>;
type Update = Extract<Frame, {
    tag: 'Batch' | 'Reset' | 'Live' | 'Ended' | 'SendCredit' | 'LatestPosition';
}>;
type Credential = {
    bytes: Uint8Array;
    refused?: Uint8Array;
};
interface Epoch {
    readonly epoch: number;
}
interface Dormant extends Epoch {
    backoff: number;
    credential?: Credential;
}
type Attempt = {
    tag: 'Idle' | 'Preparing' | 'WebSocket' | 'Retry';
} | {
    tag: 'Http';
    p: bigint;
};
interface Lane {
    readonly attempt: Attempt;
    readonly backoff: number;
}
type Stopped = 'Fenced' | 'StorageUnavailable' | 'Closed';
type OpenRefusal = {
    tag: 'Behind';
    applied: StorePosition;
} | {
    tag: 'BookmarkReset';
};
type Reconnectable = (Dormant & ({
    tag: 'Backoff' | 'Incompatible' | 'ConnectDenied';
} | OpenRefusal)) | (Epoch & {
    tag: 'Unbound' | 'BindingRevoked';
    backoff: number;
});
type LostCall = 'LocallyUnknown';
type Connection = (Dormant & {
    tag: 'Opening' | 'AwaitWelcome' | 'Binding';
}) | (Dormant & {
    tag: 'Placing';
    remaining: number;
    welcomedAt: number;
}) | (Dormant & {
    tag: 'Ready';
    welcomedAt: number;
    version: bigint;
    attempts: Map<number, Lane>;
});
type Loss = ({
    tag: 'ConnectDenied';
} | {
    tag: 'BindingRevoked';
} | {
    tag: 'Transient';
} | {
    tag: 'Incompatible';
    code: number;
} | {
    tag: 'CredentialLost';
}) & {
    closeCode?: number;
};
export type Phase = Connection | Reconnectable | (Dormant & {
    tag: 'Starting';
}) | (Epoch & {
    tag: 'Initial';
    backoff: number;
}) | (Dormant & {
    tag: 'Acquiring';
    backoff: number;
    request: {
        tag: 'Initial';
    } | {
        tag: 'Refresh';
        refused?: Uint8Array;
    };
}) | (Dormant & {
    tag: 'Losing';
    loss: Loss;
}) | (Epoch & {
    tag: 'SubjectTooLong';
    limit: bigint;
    actual: bigint;
}) | (Epoch & {
    tag: Stopped;
});
export type Event = {
    tag: 'Start' | 'Reconnect';
} | (Epoch & {
    tag: 'Begin' | 'SocketOpen' | 'LossRecorded' | 'BackoffElapsed';
}) | (Epoch & {
    tag: 'RetryElapsed' | 'CallFinished' | 'RetryCall';
    lane: number;
}) | (Epoch & {
    tag: 'StableElapsed';
    at: number;
}) | (Epoch & {
    tag: 'CredentialResult';
    bytes?: Uint8Array;
}) | (Epoch & {
    tag: 'SocketLost';
    code?: number;
}) | (Epoch & {
    tag: 'Frame';
    frame: Frame;
}) | (Epoch & {
    tag: 'WelcomeBound';
    at: number;
}) | (Epoch & {
    tag: 'PublishedVersion';
    version: bigint;
}) | (Epoch & {
    tag: 'PrepareCall';
    lane: number;
}) | (Epoch & {
    tag: 'SendCall';
    lane: number;
    delivery: {
        tag: 'WebSocket';
    } | {
        tag: 'Http';
        p: bigint;
    };
}) | (Epoch & {
    tag: 'Transient';
}) | (Epoch & {
    tag: 'Incompatible';
    code: number;
}) | {
    tag: 'CredentialLost';
    cause: string;
} | {
    tag: 'Unbound';
    cause: string;
} | {
    tag: 'Stop';
    state: Stopped;
    outcome?: LostCall;
    cause?: unknown;
};
export type Action = {
    tag: 'CancelTimers' | 'ClearSubscriptions' | 'CloseSocket' | 'OpenSocket' | 'SendHello' | 'ResetReady' | 'ContinueFrame';
} | {
    tag: 'RecordLoss';
    closeCode?: number;
} | {
    tag: 'Begin' | 'SendPending';
} | {
    tag: 'State';
    state: 'Connecting' | 'Ready' | 'Backoff' | 'ConnectDenied' | 'BindingRevoked' | 'CredentialNeeded' | 'Incompatible' | 'Unbound' | 'SubjectTooLong' | OpenRefusal['tag'] | Stopped;
} | {
    tag: 'RefreshCredential';
} | {
    tag: 'BindWelcome';
    frame: Welcome;
} | {
    tag: 'Credit';
    frame: Extract<Frame, {
        tag: 'Credit';
    }>;
} | {
    tag: 'WindowRefused';
    frame: Extract<Frame, {
        tag: 'WindowRefused';
    }>;
} | {
    tag: 'Placed';
    index: number;
    entry: Extract<Frame, {
        tag: 'Placed';
    }>['value'];
} | {
    tag: 'Update';
    frame: Update;
} | {
    tag: 'ArmBackoff';
    maxMs: number;
} | {
    tag: 'ArmRetry';
    lane: number;
    maxMs: number;
} | {
    tag: 'BecomeReady';
    welcomedAt: number;
} | {
    tag: 'Finish';
    outcome: LostCall;
} | {
    tag: 'RejectReady';
    code: string;
} | {
    tag: 'RejectCalls';
    code: string;
};
export declare const initialPhase: Phase;
export declare const stableMs = 30000;
export interface StepContext {
    readonly wants: number;
    readonly hasCredentialSource: boolean;
}
interface Transition {
    readonly phase: Phase;
    readonly actions: readonly Action[];
}
export declare const current: (phase: Phase, { epoch }: Epoch) => boolean;
export declare const canReconnect: (phase: Phase) => phase is Reconnectable;
export declare const credential: (phase: Phase) => Uint8Array | undefined;
export declare const ownsHttp: (phase: Phase, id: number, p: bigint) => boolean;
export declare const laneOwed: (phase: Phase, id: number) => boolean;
export declare function transition(phase: Phase, event: Event, ctx: StepContext): Transition;
export {};
