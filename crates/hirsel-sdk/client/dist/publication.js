/**
 * @import {Occurrence} from './event.js'
 */
/**
 * @import {ImageChange} from './image.js'
 */
/**
 * @import {Outcome, SubscriptionEnd} from './outcome.js'
 */
/**
 * @import {Part, StreamId} from './protocol/frame.js'
 */
/**
 * @import {CapacityEnd} from './protocol/step.js'
 */
/**
 * @typedef {{ readonly intent: bigint; readonly outcome: Outcome<Uint8Array>; readonly deliveryVersion?: bigint; readonly localRefusal?: string }} Fate
 */
// The position of an ordered intent on its queue's stream, keyed by the Fate the reply delivered.
export const fatePositions = (/**
 * @type {WeakMap<Fate, bigint>}
 */
(new WeakMap()));
/**
 * @typedef {{ readonly handle: number; readonly change: ImageChange }} Content
 */
/**
 * @typedef {| {readonly tag: 'Batch'; readonly version?: bigint; readonly content: readonly Content[];
      readonly events: readonly {readonly handle: number; readonly occurrence: Occurrence<unknown>}[];
      readonly fates: readonly Fate[]}
  | {readonly tag: 'Gap'; readonly after?: bigint; readonly scopeChanged?: true; readonly handles: readonly number[];
      readonly events: readonly number[]; readonly fates: readonly Fate[]}
  | {readonly tag: 'Ended'; readonly handle?: number; readonly reason: SubscriptionEnd | string; readonly capacity?: CapacityEnd; readonly fates: readonly Fate[]}
  | {readonly tag: 'Room'; readonly parts: readonly Part[]}
  // The answer to `Client.latest`: the latest completed position of the Caller's stream and its
  // request digest, absent while the Store holds no row for the stream.
  | {readonly tag: 'Latest'; readonly stream: StreamId; readonly latest?: {readonly position: bigint; readonly digest: Uint8Array}}} Publication
 */
/**
 * @typedef {{ observe(listener: (unit: Publication) => void): () => void }} Publications
 */
/**
 * @template T
 * @typedef {Promise<T> & {readonly intent: bigint; readonly domainError?: () => boolean;
  readonly stored?: Promise<void>}} PendingCall
 */
