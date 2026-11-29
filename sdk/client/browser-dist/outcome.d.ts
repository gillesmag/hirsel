import type { Frame, Outcome as RunnerOutcome } from './protocol/frame.js';
export type SubscriptionEnd = Extract<Frame, {
    tag: 'Ended';
}>['values'][1];
export type Outcome<R> = {
    tag: 'Returned';
    value: R;
} | Exclude<RunnerOutcome, {
    tag: 'Returned';
}> | {
    tag: 'LocallyUnknown';
};
