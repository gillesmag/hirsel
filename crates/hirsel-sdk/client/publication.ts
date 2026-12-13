import type {Occurrence} from './event.js';
import type {ImageChange} from './image.js';
import type {Outcome, SubscriptionEnd} from './outcome.js';
import type {Part, StreamId} from './protocol/frame.js';
import type {CapacityEnd} from './protocol/step.js';

export interface Fate {
  readonly intent: bigint;
  readonly outcome: Outcome<Uint8Array>;
  readonly deliveryVersion?: bigint;
  // Set when the client ended a stored intent itself: `Deadline`, `QueueAge`, `WindowRefused`
  // or `NoEntry`. `outcome` is then the wire refusal nearest to it.
  readonly localRefusal?: string;
}

// The position of an ordered intent on its queue's stream, keyed by the Fate the reply delivered.
export const fatePositions = new WeakMap<Fate, bigint>();

export interface Content {
  readonly handle: number;
  readonly change: ImageChange;
}

export type Publication =
  | {readonly tag: 'Batch'; readonly version?: bigint; readonly content: readonly Content[];
      readonly events: readonly {readonly handle: number; readonly occurrence: Occurrence<unknown>}[];
      readonly fates: readonly Fate[]}
  | {readonly tag: 'Gap'; readonly after?: bigint; readonly scopeChanged?: true; readonly handles: readonly number[];
      readonly events: readonly number[]; readonly fates: readonly Fate[]}
  | {readonly tag: 'Ended'; readonly handle?: number; readonly reason: SubscriptionEnd | string; readonly capacity?: CapacityEnd; readonly fates: readonly Fate[]}
  | {readonly tag: 'Room'; readonly parts: readonly Part[]}
  // The answer to `Client.latest`: the latest completed position of the Caller's stream and its
  // request digest, absent while the Store holds no row for the stream.
  | {readonly tag: 'Latest'; readonly stream: StreamId; readonly latest?: {readonly position: bigint; readonly digest: Uint8Array}};

export interface Publications {
  observe(listener: (unit: Publication) => void): () => void;
}

// `stored` settles when a transact call's intent is durable in the client's storage.
export type PendingCall<T> = Promise<T> & {readonly intent: bigint; readonly domainError?: () => boolean;
  readonly stored?: Promise<void>};
