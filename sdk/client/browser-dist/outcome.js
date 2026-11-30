/**
 * @import {Frame, Outcome as RunnerOutcome} from './protocol/frame.js'
 */
/**
 * @typedef {Extract<Frame, {tag: 'Ended'}>['values'][1]} SubscriptionEnd
 */
/**
 * @template R
 * @typedef {{tag: 'Returned'; value: R} | Exclude<RunnerOutcome, {tag: 'Returned'}>
  | {tag: 'LocallyUnknown'}} Outcome
 */
export {};
