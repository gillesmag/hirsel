// The seam between the board application and whatever serves it. The board and its law suite use only
// these interfaces. `synthetic.ts` implements them over a modelled kernel; `real-client.ts` implements
// them over the real `hirsel.16` TypeScript `Client`, fed encoded wire frames by an in-process Place,
// with `attachLocalFeed` already called on every subscription handle it hands out. A real client works
// asynchronously, so a law awaits `settle()` before it reads what an action caused.
//
// What the laws pin, which any transport must reproduce:
// - A query the Place answers `Denied` (`board.hirsel` `select`) publishes `Unavailable('Revoked')`, never
//   an empty `Ready`, and invalidates that query's pin for this caller.
// - An offline subscription with no usable pin publishes `Unavailable('Offline')`; with one, its saved image.
// - A refused call lands in `failures()` with its original args and `reason` = the `Refusal` tag
//   (`Conflict`, `Unauthorized`, ...); a send whose reply was lost stays in the outbox as `uncertain`
//   and is never resent. The call's promise may resolve or reject; the laws never read it.
// - Logs: an initial install records no `connects`; subscribing records its `out` frame under the phase
//   `subscribe`; intent labels are the installation name lowercased plus a per-installation counter (`a1`).
import type {Coverage} from '../../client/local.js';
import type {BoardApi, Card, Grant, Tally} from './board.ts';

export type Phase = string;
export interface ClientLogs {
  /** Frames this installation put on, or took off, the wire. */
  readonly frames: {readonly dir: 'out' | 'in'; readonly phase: Phase}[];
  readonly connects: {readonly phase: Phase}[];
  /** Every intent appended to the durable outbox. A what-if read must never add one. */
  readonly outbox_appends: {readonly intent: string; readonly phase: Phase}[];
  /** Every transmission of a stored intent, including any resend. */
  readonly sends: {readonly intent: string; readonly phase: Phase}[];
}

export type OutboxState = 'stored' | 'sent' | 'uncertain';
export interface OutboxEntry {
  readonly intent: string;
  readonly entry: string;
  readonly args: unknown;
  readonly state: OutboxState;
}
export interface Failure { readonly intent: string; readonly args: unknown; readonly reason: string }

/** Times, in microseconds on one clock, at which the last staged publication left the publisher and was decoded. */
export interface Stamps { readonly publisher: number; readonly decoder: number }

/** Everything this installation still owns. After cleanup only real pending or retained work may remain. */
export interface Resources {
  readonly subscriptions: number;
  readonly interests: number;
  readonly observers: number;
  readonly leases: number;
  readonly stagedBytes: number;
  readonly outbox: number;
}

/** What a released server round carries to the client. */
export type Release = 'content' | 'fate' | 'all';

export interface Installation {
  readonly name: string;
  readonly caller: string;
  readonly api: BoardApi;
  readonly logs: ClientLogs;
  /** Label the log entries that follow, so a run can derive facts per phase. */
  phase(label: Phase): void;
  outbox(): readonly OutboxEntry[];
  failures(): readonly Failure[];
  connect(): void;
  disconnect(): void;
  /** Hold server output (content, fates) until `release`, so a test can force each delivery order. */
  hold(on: boolean): void;
  /** Deliver the oldest held unit of that kind, or all held units in one staged frame. */
  release(what: Release): void;
  /** Lose the reply to every sent intent from now on, as a crash or a send-once timeout would. */
  dropReplies(on: boolean): void;
  stamps(): Stamps;
  /** The public interval the kernel last published for one subscription handle, as the adapter received it. */
  coverage(handle: object): Readonly<Record<string, Coverage>> | undefined;
  resources(): Promise<Resources>;
  /** Stop the process and start it again from this installation's durable state, offline. */
  restart(): Promise<Installation>;
  /** Switch the signed-in account. The previous account's state must disappear before any read. */
  switchAccount(caller: string): Promise<void>;
  /** Resolves once every frame and storage write the last action caused has been taken in. */
  settle(): Promise<void>;
}

/** A board's starting state. Every transport reaches it through `seeding`, as the owner, before any installation. */
export interface Seed {
  readonly project: bigint;
  readonly cards: readonly Card[];
  readonly comments?: readonly (readonly [card: bigint, n: bigint, body: string])[];
  readonly tallies?: readonly Tally[];
  readonly roster: Readonly<Record<string, Grant>>;
}
export const OWNER = 'owner';
type Calls = {[K in keyof BoardApi]: BoardApi[K] extends (args: infer A, ...rest: never[]) => unknown ? A : never};
export type SeedCall = {[K in 'claim' | 'setMember' | 'addCard' | 'addComment' | 'increment']: readonly [K, Calls[K]]}[
  'claim' | 'setMember' | 'addCard' | 'addComment' | 'increment'];
/** The owner's calls that build `seed` on an empty Place, in order. A transport clears its effect ledger afterwards. */
export function seeding(seed: Seed): readonly SeedCall[] {
  const {project} = seed;
  return [
    ['claim', {project}],
    ...Object.entries(seed.roster).map(([member, grant]): SeedCall => ['setMember', {member, grant}]),
    ...seed.cards.map((card): SeedCall => ['addCard', {project, card}]),
    ...(seed.comments ?? []).map(([card, n, body]): SeedCall => ['addComment', {project, n, comment: {card, body}}]),
    ...(seed.tallies ?? []).map(({counter, value}): SeedCall => ['increment', {counter, by: value}]),
  ];
}

export interface PlaceEffect { readonly intent: string; readonly op: number | string }

export interface BoardTransport {
  /** What produced the evidence: `synthetic` for the modelled kernel, `hirsel.16-loopback` for the real client
   * against the in-process Place, `hirsel.16` for the real client against a served `board.hirsel`. */
  readonly source: string;
  /** A new installation with its own storage, signed in as `caller`, connected. The Place already holds the seed. */
  install(name: string, caller: string): Promise<Installation>;
  /** The Place's own ledger of external effects, written by the Place and never by a client. */
  effects(): Promise<readonly PlaceEffect[]>;
  /** Stops every installation's process. */
  close(): Promise<void>;
}
