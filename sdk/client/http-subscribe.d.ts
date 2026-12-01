import type {Client} from './live.js';
import type {Clock} from './browser.js';
import type {HttpOptions as FetchOptions} from './delivery.js';
import type {Codec, Option} from './protocol/codec.js';
import type {Change, Subscription, SubscriptionCodec} from './image.js';
import type {Occurrence, EventGap} from './event.js';
import type {HttpRequest} from './persistence.js';
import type {SubscriptionEnd} from './outcome.js';

export type Descriptor = [root: unknown[], definitions: unknown[]];
export type Projection = {slot: string; key: Descriptor; value: Descriptor};
export interface HttpOptions extends FetchOptions {
  clock?: Clock;
  credential?: string;
}
export interface WireRow {
  slot: string;
  table: string;
  present: boolean;
  key: unknown;
  value?: unknown;
}
export interface WireGroup {
  kind: string;
  sub: number;
  rows: WireRow[];
  value?: unknown;
  events?: unknown;
}
export interface WireBatch {
  version: unknown;
  groups: WireGroup[];
  outcomes: unknown[];
}
type Slots = Record<PropertyKey, unknown>;
type ProjectionRows = Record<string, {slot: string; key: unknown; value: Option<unknown>}>;
export interface SseBinding {
  method: string;
  result: Descriptor;
  okStatus: number;
  projections: Projection[];
  slotIndex: Map<string, number>;
  keys: Codec<unknown>[];
  rows: Codec<unknown>[];
  value: Codec<unknown>;
  codec: SubscriptionCodec<unknown, ProjectionRows, Record<string, unknown>>;
  event?: Descriptor;
  payload?: Codec<unknown>;
}
export interface SseCodecs {
  httpVersion(value: unknown): bigint;
  batchGroups(envelope: WireBatch): WireGroup[];
  completeGroup(group: WireGroup): boolean;
  readGroup(binding: Pick<SseBinding, 'projections'> & {result: Descriptor}, group: WireGroup, slots: Map<string, Projection>): WireGroup;
  convert(root: unknown[], definitions: unknown[], value: unknown, encode: boolean): unknown;
  outcomeSchema: Descriptor;
}
export type End =
  | {tag: 'Ended'; reason: SubscriptionEnd}
  | {tag: 'Refused'; status: number; body: string}
  | {tag: 'ConnectDenied' | 'Aborted'};
export type SseSubscription = Subscription<unknown, Slots, Slots> & {done: Promise<End>};
/** HTTP B-13 bookmark: opaque positions this client has not yet seen covered. */
export interface Bookmark {
  sent(): string[];
  advance(sent: string[], position: string): void;
}
export interface SseOptions {
  signal?: AbortSignal;
  onChange?: (sub: SseSubscription, change: Change<unknown, Slots>) => void;
  onEnd?: (reason: SubscriptionEnd) => void;
  onGap?: (sub: SseSubscription, gap: EventGap) => void;
  onEvent?: (sub: SseSubscription, event: Occurrence<unknown>) => void;
}

export function subscribeHttp(client: Pick<Client, 'httpSubscribeCredential'>, options: HttpOptions,
  binding: SseBinding, request: HttpRequest, codecs: SseCodecs, bookmark: Bookmark, subscription?: SseOptions): SseSubscription;
