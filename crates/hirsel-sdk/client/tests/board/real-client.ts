// A `BoardTransport` over the real `hirsel.16` TypeScript client. Every installation is a real `Client`
// (`live.js`). `Loopback` serves the shared `place.ts` Place in process: its socket decodes the client's
// frames and answers with frames it encodes, both with the real `protocol/frame.js` codec. `hirsel16.ts`
// connects the same installations to a served `board.hirsel` Place instead. The client's own kernel,
// queues, ordered streams, Batch publication, cover and Round proof decide what each installation holds.
//
// What is test glue, not client code:
// - `Binding`: the board's argument, result, row and query-value codecs. `Loopback` uses bigint-aware JSON
//   and `place.ts` `encodeKey`; `hirsel16.ts` uses the generated bindings.
// - The feed spec each subscription hands `Client.subscribe`, which attaches it to the client's own `feeds`: the query descriptor,
//   key and row codecs, and the Place's `Denied` value read as `Revoked`. The fold itself is client code.
// - The release a durable `Net` names as the verified code its installations boot offline, and the device
//   policy that lets them reopen a pin offline. The pin itself is the client's own (`Client.feeds`).
// - The logs. `frames` records the client's `Call` and `Subscribe` frames and each `Batch` delivered to it;
//   handshake, credit, resume and ping frames are left out, as the laws count application traffic only.
//   `sends` records every call start the Place receives, a resend of a decided position included.
import {mkdtempSync} from 'node:fs';
import {join} from 'node:path';
import {Client, type Fate, type Options, type Publication} from '../../client/live.js';
import {MemoryStorage} from '../../client/memory.js';
import type {Storage} from '../../client/persistence.js';
import {NodeStorage} from '../../client/node.js';
import type {Artifact} from '../../client/kept.js';
import {Frame, Group, QueueReply, type Caller, type Coverage as WireCoverage, type Outcome as WireOutcome,
  type Round, type Want} from '../../client/protocol/frame.js';
import {subscriptionReader, type Sub, type SubscriptionCodec, type SubscriptionControl} from '../../client/image.js';
import type {Clock, Socket} from '../../client/browser.js';
import type {EntryDescriptor, LocalCodec, QueryDescriptor} from '../../client/local.js';
import type {BoardApi} from './board.ts';
import {COMMANDS, ENTRIES, LAST, Place, QUERIES, codec as localCodec, encodeKey, print, tuple, u64, type Answer,
  type CommandName, type Query} from './place.ts';
import {OWNER, seeding, type BoardTransport, type ClientLogs, type Failure, type Installation, type OutboxEntry,
  type PlaceEffect, type Release, type Resources, type Seed, type Stamps} from './transport.ts';

// --- Byte codecs (generated-binding stand-ins) -----------------------------------------------------------

const utf8 = new TextEncoder(), text = new TextDecoder();
const encodeJson = (v: unknown) => utf8.encode(JSON.stringify(v, (_, x) => typeof x === 'bigint' ? {$n: `${x}`} : x));
const decodeJson = (bytes: Uint8Array): unknown => JSON.parse(text.decode(bytes),
  (_, x) => x !== null && typeof x === 'object' && typeof x.$n === 'string' && Object.keys(x).length === 1 ? BigInt(x.$n) : x);

const NAMES = Object.keys(ENTRIES) as (keyof typeof ENTRIES)[];
export type QueryName = 'board_window' | 'board_all' | 'board_tally';
export const QUERY_KIND = {board_window: 'window', board_all: 'all', board_tally: 'tally'} as const;
const SLOT_NAMES: Record<Query['kind'], readonly string[]> = {window: ['cards', 'comments'], all: ['cards', 'comments'],
  tally: ['tallies']};
const slotIndex = (kind: Query['kind'], name: string) => SLOT_NAMES[kind].indexOf(name);
// As in the Runner, a row key and a cover bound are data-tree keys: the table's id as a big-endian u32,
// then the slot's key codec bytes. The ids are `board.hirsel`'s, numbered in declaration order.
const TABLE_ID: Record<string, number> = {cards: 1, comments: 2, tallies: 4};
const TABLE_KEY = 4;
const treeKey = (slot: string, key: Uint8Array) => {
  const out = new Uint8Array(TABLE_KEY + key.length);
  new DataView(out.buffer).setUint32(0, TABLE_ID[slot]!);
  out.set(key, TABLE_KEY);
  return out;
};

// A query's value: one byte, 1 for a selection and 0 for the Place's `Denied` answer.
const DENIED = 0, SELECTED = 1;
type Decision = {tag: 'Ok'; value: unknown} | {tag: 'Error'; reason: {tag: string}};

export type BoardCodec = SubscriptionCodec<unknown, Record<string, unknown>, Record<string, unknown>>;
/** The codecs and descriptors of one Place's entries, as the installation's glue uses them. */
export interface Binding {
  readonly identity: NonNullable<Options['identity']>;
  readonly names: readonly string[];
  readonly wants: Want[];
  readonly kinds: Options['kinds'];
  readonly stubs: NonNullable<Options['stubs']>;
  readonly entries: Readonly<Record<CommandName | QueryName, EntryDescriptor>>;
  readonly queries: Readonly<Record<Query['kind'], QueryDescriptor>>;
  readonly codec: LocalCodec;
  args(name: string, args: unknown): Uint8Array;
  /** A stored intent's decoded arguments, in the board's shapes. */
  board(name: string, args: unknown): unknown;
  result(name: string, bytes: Uint8Array): unknown;
  /** The `Refusal` tag of an entry's returned bytes, or undefined for a success. */
  refusal(name: string, bytes: Uint8Array): string | undefined;
  subscription(kind: Query['kind']): BoardCodec;
  denied(value: unknown): boolean;
  caller(name: string): Caller;
}

const callerOf = (name: string): Caller => {
  const subject = new Uint8Array(16);
  subject.set(utf8.encode(name).subarray(0, 16));
  return {issuer: 2, subject};
};

// One codec object per kind, so handles on equal arguments share one interest (keyed by entry, args, codec).
const SUBSCRIPTION_CODECS = new Map<Query['kind'], BoardCodec>();
function subscriptionCodec(kind: Query['kind']): BoardCodec {
  let c = SUBSCRIPTION_CODECS.get(kind);
  if (!c) SUBSCRIPTION_CODECS.set(kind, c = buildSubscriptionCodec(kind));
  return c;
}

function buildSubscriptionCodec(kind: Query['kind']): BoardCodec {
  const names = SLOT_NAMES[kind];
  return {
    value: bytes => { if (bytes.length !== 1 || bytes[0]! > 1) throw new TypeError('BadValue'); return bytes[0]!; },
    slot: position => { const name = names[position]; if (name === undefined) throw new TypeError('BadSlot'); return name; },
    row: row => { if (row.value.tag !== 'Some') throw new TypeError('NoRow'); return Object.freeze(decodeJson(row.value.value)); },
    key: (slot, key) => encodeKey(String(slot), key),
    keyPrefixBytes: TABLE_KEY,
  } as BoardCodec;
}

const LOOPBACK: Binding = {
  identity: {digest: new Uint8Array(32).fill(0xb0), target: 'local-board', n_place: 1n},
  names: NAMES,
  wants: NAMES.map(n => ENTRIES[n].want),
  kinds: NAMES.map(n => ENTRIES[n].kind),
  stubs: NAMES.map(n => ({key: ENTRIES[n].key, args: {decode: decodeJson}})),
  entries: ENTRIES, queries: QUERIES, codec: localCodec,
  args: (_, args) => encodeJson(args),
  board: (_, args) => args,
  result: (_, bytes) => decodeJson(bytes),
  refusal: (_, bytes) => { const d = decodeJson(bytes) as Decision; return d.tag === 'Error' ? d.reason.tag : undefined; },
  subscription: subscriptionCodec,
  denied: value => value === DENIED,
  caller: callerOf,
};

const now = () => Number(process.hrtime.bigint() / 1000n);
const intentKey = (bytes: Uint8Array) => bytes.reduce((n, byte) => n << 8n | BigInt(byte), 0n);
const equalBytes = (a: Uint8Array, b: Uint8Array) => a.length === b.length && a.every((byte, i) => byte === b[i]);

// --- The Place's side of the wire ------------------------------------------------------------------------

interface Stream { through: bigint | undefined; readonly replies: Map<bigint, WireOutcome> }
type Unit = {readonly kind: 'content'; readonly publisher: number; readonly group: Group; readonly round: Round}
  | {readonly kind: 'fate'; readonly publisher: number; readonly reply: QueueReply};
interface ServedSub { readonly id: number; readonly query: Query; last?: string }
const GRANT = {calls: 0n, byte_count: 0n, share_calls: 16, share_bytes: 262144n};
const STORE = {hi: 0x169n, lo: 1n};

/** One connection as an installation holds it: its socket and the delivery controls the laws drive. */
export interface Wire {
  readonly socket: Socket;
  readonly stagedBytes: number;
  /** Subscriptions the in-process Place is serving on this connection; a relay to a served Place does not know. */
  readonly serving?: number;
  /** The Place went away under this connection, as a network loss would take it. */
  hangUp(code?: number): void;
  /** Deliver the oldest held unit of a kind, or every held unit in one Batch; answers its publisher stamp. */
  release(what: Release): number | undefined;
  /** Deliver each held unit as its own Batch, in order. */
  drain(): number | undefined;
}

/** A Place the installations connect to. */
export interface Net {
  readonly binding: Binding;
  readonly url: string;
  readonly crashDurable: boolean;
  /** The verified code an installation boots offline; without it no pin is kept. */
  readonly release?: readonly Artifact[];
  /** One installation's durable storage; `reopen` opens it again as a restarted process would. */
  storage(id: string, reopen: boolean): Storage;
  connect(install: RealInstallation, caller: string, protocols: string[]): Wire;
  credential?(caller: string): Promise<Uint8Array>;
  /** Resolves once the Place has answered everything sent to it and gone quiet. */
  quiet?(): Promise<void>;
  adopt(install: RealInstallation): void;
  drop(install: RealInstallation): void;
}

/** One connection, as the Place serves it. Handshake and credit frames go out at once; Batches queue as units. */
class Conn implements Wire {
  private readonly subs = new Map<number, ServedSub>();
  private readonly claims = new Map<bigint, {readonly stream: string; readonly epoch: bigint}>();
  private units: Unit[] = [];
  private version = 0n;
  private nextSend = 0n;
  private credit = GRANT;
  closed = false;
  readonly socket: Socket;

  private readonly net: Loopback;
  private readonly install: RealInstallation;
  private readonly caller: string;

  constructor(net: Loopback, install: RealInstallation, caller: string) {
    this.net = net; this.install = install; this.caller = caller;
    const self = this;
    this.socket = {
      binaryType: '', onopen: null, onmessage: null, onclose: null, onerror: null,
      send(data) { if (!self.closed) self.receive(Frame.decode(data)); },
      close() { self.drop(); },
    };
    queueMicrotask(() => { if (!this.closed) this.socket.onopen?.(); });
  }

get serving() { return this.subs.size; }
  get stagedBytes() {
    return this.units.reduce((n, u) => n + (u.kind === 'content' ? Group.encode(u.group).length : QueueReply.encode(u.reply).length), 0);
  }

  hangUp(code = 1006) {
    if (this.closed) return;
    this.drop();
    queueMicrotask(() => this.socket.onclose?.({code}));
  }

  private drop() {
    this.closed = true;
    this.units = [];
    this.net.forget(this);
  }

  private emit(frame: Frame) {
    const data = Frame.encode(frame);
    queueMicrotask(() => { if (!this.closed) this.socket.onmessage?.({data}); });
  }

  private receive(frame: Frame) {
    switch (frame.tag) {
      case 'Hello':
        this.emit({tag: 'Welcome', values: [callerOf(this.caller), 1n, GRANT, 262144, 262144n, LOOPBACK.identity.digest,
          LOOPBACK.identity.target, LOOPBACK.identity.n_place, 14000000n, 5184000000n, STORE, 0,
          {item_bytes: 262132, positions: 64, retained_bytes: 262144n}]});
        frame.values[0].forEach((_, i) => this.emit({tag: 'Placed', value: {tag: 'Ready', value: i}}));
        return;
      case 'Ping': this.emit({tag: 'Pong', value: frame.value}); return;
      case 'Window': {
        const [epoch, requested, usedCalls, usedBytes] = frame.values;
        this.nextSend = usedCalls;
        const calls = usedCalls + BigInt(requested.calls), bytes = usedBytes + requested.byte_count;
        if (calls > this.credit.calls || bytes > this.credit.byte_count) {
          this.credit = {...GRANT, calls: calls > this.credit.calls ? calls : this.credit.calls,
            byte_count: bytes > this.credit.byte_count ? bytes : this.credit.byte_count};
          this.emit({tag: 'Credit', values: [epoch, this.credit]});
        }
        return;
      }
      case 'QueueResume': {
        const {stream, epoch, settled, allocated} = frame.value;
        const key = `${stream.t}:${stream.n}`, handle = BigInt(this.claims.size + 1);
        this.claims.set(handle, {stream: key, epoch});
        this.net.stream(key);
        this.emit({tag: 'QueueReady', values: [stream, epoch, {tag: 'Owned', values: [handle, settled, allocated]}]});
        return;
      }
      case 'Subscribe': {
        const [id, slot, args] = frame.values;
        const name = NAMES[slot] as keyof typeof QUERY_KIND;
        const kind = QUERY_KIND[name];
        if (!kind) throw new Error(`Subscribe to non-query slot ${slot}`);
        const sub = {id, query: {kind, args: decodeJson(args)} as Query};
        this.subs.set(id, sub);
        this.install.log('out', 'subscribe');
        this.refresh(sub);
        this.install.flush(this);
        return;
      }
      case 'Unsubscribe': this.subs.delete(frame.value); return;
      case 'Call': {
        const [starts] = frame.values;
        for (const start of starts) {
          if (start.tag !== 'NumberedStart' && start.tag !== 'OnceStart') throw new Error(`unexpected call start ${start.tag}`);
          const [length, item] = start.values;
          if (length !== item.arg.length) throw new Error('CallPiece is not served');
          this.call(this.nextSend++, item.handle, item.epoch, item.position, item.slot, item.arg, start.tag === 'OnceStart');
        }
        this.install.log('out', undefined);
        this.net.round(this);
        this.install.flush(this);
        return;
      }
      default:
        throw new Error(`frame ${frame.tag} is not served`);
    }
  }

  private call(sendId: bigint, handle: bigint, epoch: bigint, position: bigint, slot: number, arg: Uint8Array, once: boolean) {
    const claim = this.claims.get(handle);
    if (!claim || claim.epoch !== epoch) throw new Error('call on an unclaimed queue');
    const stream = this.net.stream(claim.stream);
    const label = this.install.labelAt(position, once ? arg : undefined);
    this.install.sent(label);
    let outcome = stream.replies.get(position);
    if (!outcome) {
      const name = NAMES[slot] as CommandName;
      const {outcome: decided} = this.net.place.execute(this.caller, claim.stream, name, decodeJson(arg), label);
      outcome = {tag: 'Returned', value: encodeJson(decided.ok ? {tag: 'Ok', value: decided.value} : {tag: 'Error', reason: {tag: decided.reason}})};
      stream.replies.set(position, outcome);
      if (!once) stream.through = position;
    }
    if (this.install.lossy) return;
    this.units.push({kind: 'fate', publisher: now(), reply: {send_id: sendId, handle, epoch, position,
      result: once ? {tag: 'OnceDecided', value: outcome} : {tag: 'Decided', value: outcome}}});
  }

  /** The Place finished a round: queue a Complete for every served query whose answer or proof moved. */
  round() { for (const sub of this.subs.values()) this.refresh(sub); }

  private refresh(sub: ServedSub) {
    const answer = this.net.place.answer(this.caller, sub.query);
    const round: Round = {advances: [...this.claims].map(([handle, {stream}]) => {
      const through = this.net.stream(stream).through;
      return [handle, through === undefined ? {tag: 'None'} : {tag: 'Some', value: through}];
    }), due: []};
    const mark = `${answer.print}@${print(round.advances)}`;
    if (mark === sub.last) return;
    sub.last = mark;
    this.units.push({kind: 'content', publisher: now(), group: complete(sub, answer), round});
  }

  release(what: Release): number | undefined {
    const units = what === 'all' ? this.units.splice(0) : (() => {
      const i = this.units.findIndex(u => u.kind === what);
      return i < 0 ? [] : this.units.splice(i, 1);
    })();
    if (units.length === 0) return;
    const groups: Group[] = [], replies: QueueReply[] = [];
    let round: Round | undefined;
    for (const u of units) {
      if (u.kind === 'content') { groups.push(u.group); round = u.round; } else replies.push(u.reply);
    }
    this.emit({tag: 'Batch', values: [++this.version, {tag: 'Holder'}, 0n, groups, [], [], replies, {tag: 'None'},
      round ? {tag: 'Some', value: round} : {tag: 'None'}]});
    this.install.log('in', undefined);
    return Math.max(...units.map(u => u.publisher));
  }

  drain(): number | undefined {
    let publisher: number | undefined;
    while (this.units.length) publisher = this.release(this.units[0]!.kind);
    return publisher;
  }
}

function complete(sub: ServedSub, answer: Answer): Group {
  if (answer.denied) return {tag: 'Complete', values: [sub.id, Uint8Array.of(DENIED), [], []]};
  const rows = [...answer.image].flatMap(([slot, rows]) => [...rows].map(([key, row]) => ({
    slot: slotIndex(sub.query.kind, slot), key: treeKey(slot, Uint8Array.from(key.match(/../g)!.map(b => parseInt(b, 16)))),
    value: {tag: 'Some' as const, value: encodeJson(row)}})));
  // Half-open spans over data-tree keys, as the wire states them. Only `cards` and `tallies` disclose one.
  const span = (slot: string, lo: Uint8Array, hi: Uint8Array): WireCoverage =>
    ({tag: 'Covered', values: [[{lo: {tag: 'Some', value: treeKey(slot, lo)}, hi: {tag: 'Some', value: treeKey(slot, hi)}}], {tag: 'None'}]});
  const {query} = sub;
  const cover = query.kind === 'tally' ? {slot: 0, cover: span('tallies', u64(query.args), u64(query.args + 1n))}
    : query.kind === 'window' ? {slot: 0, cover: span('cards', tuple([query.args.project, query.args.low], 2), tuple([query.args.project, query.args.high], 2))}
    : {slot: 0, cover: span('cards', tuple([query.args.project, 0n], 2), tuple([query.args.project + 1n, 0n], 2))};
  if (query.kind === 'all' && query.args.project === LAST) throw new RangeError('project');
  return {tag: 'Complete', values: [sub.id, Uint8Array.of(SELECTED), rows, [cover]]};
}

// The storage calls of a durable Loopback's installations still on disk. A disk write finishes outside the turns
// `settle` counts, so `quiet` waits for these to finish rather than for a guessed delay. A lease's `lost` never
// settles while it is held and is not counted.
class InFlight {
  private readonly pending = new Set<Promise<unknown>>();
  private started = 0;
  track<T>(result: T): T {
    if (!(result instanceof Promise)) return result;
    this.started++;
    const done = result.then(lease, () => {});
    this.pending.add(done);
    void done.finally(() => this.pending.delete(done));
    return result.then(lease) as T;
  }
  wrap<S extends object>(target: S): S {
    return new Proxy(target, {get: (t, key) => {
      const value = Reflect.get(t, key, t);
      if (key === 'kept' && value) return this.wrap(value);
      return typeof value === 'function' ? (...args: unknown[]) => this.track(value.apply(t, args)) : value;
    }});
  }
  // Quiet once nothing is on disk and a timer turn, which lets other host callbacks land, starts nothing new.
  async quiet(): Promise<void> {
    for (;;) {
      while (this.pending.size) await Promise.all(this.pending);
      const started = this.started;
      await new Promise(resolve => setTimeout(resolve, 10));
      if (!this.pending.size && this.started === started) return;
    }
  }
}
const lease = (value: unknown) => {
  const held = value as {release?: () => Promise<void>; lost?: Promise<void>} | null;
  return held && typeof held === 'object' && typeof held.release === 'function' && held.lost instanceof Promise
    ? {release: () => inFlight.track(held.release!()), lost: held.lost} : value;
};
// One counter for every durable Loopback in the process: settling one installation waits for all disk work.
const inFlight = new InFlight();

/** One code artifact named by its SHA-256, as a host verifies the release it boots. */
export async function artifact(name: string, bytes: Uint8Array): Promise<Artifact> {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes.slice()));
  return {ref: {name, digest, bytes: bytes.length}, bytes};
}

export class Loopback implements BoardTransport, Net {
  readonly source = 'hirsel.16-loopback';
  readonly binding = LOOPBACK;
  readonly url = 'ws://local-board/hirsel';
  readonly crashDurable: boolean;
  readonly release?: readonly Artifact[];
  readonly quiet?: () => Promise<void>;
  private readonly stores = new Map<string, Storage>();
  private readonly root?: string;
  readonly place = new Place();
  private readonly conns = new Set<Conn>();
  private readonly streams = new Map<string, Stream>();
  private readonly installs = new Set<RealInstallation>();

  // A `durable` Loopback keeps each installation in a `NodeStorage` directory with a verified release.
  constructor(seed: Seed, durable?: {readonly root: string; readonly release: readonly Artifact[]}) {
    this.crashDurable = !!durable;
    this.root = durable?.root;
    if (durable) {
      this.release = durable.release;
      this.quiet = () => inFlight.quiet();
    }
    seeding(seed).forEach(([command, args], i) => {
      const {outcome} = this.place.execute(OWNER, 'seed', COMMANDS[command], args, `seed${i}`);
      if (!outcome.ok) throw new Error(`SeedRefused ${command} ${outcome.reason}`);
    });
    this.place.effects.length = 0;
  }

  async install(name: string, caller: string): Promise<Installation> {
    return RealInstallation.install(this, name, caller);
  }

  storage(id: string): Storage {
    let storage = this.stores.get(id);
    if (!storage) this.stores.set(id, storage = this.root
      ? inFlight.wrap(new NodeStorage(mkdtempSync(join(this.root, `${id}-`)), {codeBytesMax: 1 << 20}))
      : new MemoryStorage());
    return storage;
  }

  async effects(): Promise<readonly PlaceEffect[]> { return [...this.place.effects]; }

  async close() { for (const i of [...this.installs]) await i.stop(); }

  connect(install: RealInstallation, caller: string): Conn {
    const conn = new Conn(this, install, caller);
    this.conns.add(conn);
    return conn;
  }
  forget(conn: Conn) { this.conns.delete(conn); }
  adopt(install: RealInstallation) { this.installs.add(install); }
  drop(install: RealInstallation) { this.installs.delete(install); }

  stream(key: string): Stream {
    let s = this.streams.get(key);
    if (!s) this.streams.set(key, s = {through: undefined, replies: new Map()});
    return s;
  }

  /** A Place round finished: every connection stages what changed for it; the others deliver unless held. */
  round(sender: Conn) {
    for (const c of this.conns) c.round();
    for (const i of this.installs) i.flushAll(sender);
  }
}

// --- The installation: a real Client plus the glue that reads it -----------------------------------------

interface Durable {
  readonly id: string;
  readonly name: string;
  readonly prefix: string;
  readonly logs: ClientLogs;
  /** Intent id (the client's) to the label the laws use, and the decoded arguments seen for it. */
  readonly labels: Map<bigint, string>;
  readonly intents: Map<bigint, {readonly entry: string; readonly args: unknown; readonly want: Want}>;
  /** Intents the client ended `LocallyUnknown`: their effect may or may not have happened. */
  readonly uncertain: Map<bigint, OutboxEntry>;
  next: number;
  phase: string;
  connected: boolean;
}

let installs = 0;

export class RealInstallation implements Installation {
  readonly api: BoardApi;
  private client!: Client;
  private conn?: Wire;
  private online: boolean;
  private held = false;
  lossy = false;
  private stopped = false;
  private epoch = 0;
  private last: Stamps = {publisher: 0, decoder: 0};
  private pendingPublisher = 0;
  private get feeds() { return this.client.feeds; }
  private readonly stops: (() => void)[] = [];
  caller: string;
  private readonly net: Net;
  private readonly durable: Durable;

  static async install(net: Net, name: string, caller: string): Promise<RealInstallation> {
    const durable: Durable = {id: `${name}-${++installs}`, name, prefix: name.toLowerCase(), next: 0,
      labels: new Map(), intents: new Map(), uncertain: new Map(), phase: 'start', connected: false,
      logs: {frames: [], connects: [], outbox_appends: [], sends: []}};
    const install = new RealInstallation(net, durable, caller, true);
    await install.open(false);
    return install;
  }

  constructor(net: Net, durable: Durable, caller: string, online: boolean) {
    this.net = net; this.durable = durable;
    this.caller = caller;
    this.online = online;
    const command = (name: CommandName) => Object.assign((args: unknown) => this.call(name, args), {entry: net.binding.entries[name]});
    const subscribe = (name: QueryName) => (args: unknown) => this.subscribe(name, args);
    this.api = Object.freeze({
      boardWindow: subscribe('board_window'), boardAll: subscribe('board_all'), boardTally: subscribe('board_tally'),
      moveCard: command('move_card'), renameCard: command('rename_card'), increment: command('increment'),
      sendOnce: command('send_once'), setMember: command('set_member'), claim: command('claim'),
      addCard: command('add_card'), addComment: command('add_comment'),
    }) as unknown as BoardApi;
  }

  get name() { return this.durable.name; }
  get logs() { return this.durable.logs; }

  /** Interests the Place is serving this installation, counted from the `Subscribe` and `Unsubscribe` it received. */
  get serving() { return this.conn?.serving; }
  get holding() { return this.held; }
  /** Subscriptions the application still holds open; each is sent again on every connection. */
  get live() { return this.feeds.open; }
  /** Online and not yet admitted: a quiet Place does not mean this installation has settled. */
  get connecting() { return this.online && !this.stopped && this.client.state !== 'Ready'; }
  private get binding() { return this.net.binding; }

  async open(reopen: boolean) {
    const clock: Clock = {now: () => Date.now(), random: () => Math.random(),
      set: (fn, ms) => setTimeout(fn, ms).unref(), clear: id => clearTimeout(id as ReturnType<typeof setTimeout>)};
    const b = this.binding, net = this.net;
    const name = (want: Want) => b.names[b.wants.findIndex(w => w.identity.length === want.identity.length
      && w.identity.every((byte, i) => byte === want.identity[i]))] ?? '?';
    this.client = await Client.open({
      url: net.url, storage: net.storage(this.durable.id, reopen), crashDurable: net.crashDurable, wants: b.wants,
      kinds: b.kinds, stubs: b.stubs, identity: b.identity, clock,
      returnedError: (want, bytes) => b.refusal(name(want), bytes) !== undefined,
      socket: (_, protocols) => this.socket(protocols),
      ...(net.credential && {credential: () => net.credential!(this.caller)}),
      feeds: {label: `${this.durable.name}/`, intentArgs: (key, args) => b.board(key.slice(key.indexOf('/') + 1), args)},
      ...(net.release && {offline: {release: net.release}}),
    });
    // This device lets its own account reopen a kept image offline.
    if (net.release) await this.client.kept.setOffline(b.caller(this.caller), 'allow');
    this.net.adopt(this);
    this.stops.push(this.client.observe(unit => this.published(unit)));
    this.stops.push(this.client.observeIntents(() => { this.learn(); this.changed(); }));
    this.stops.push(this.client.observeState(() => this.changed()));
    this.learn();
    await this.settle();
  }

  private socket(protocols: string[]): Socket {
    if (!this.online || this.stopped) {
      // No network: a socket that never opens.
      const dead: Socket = {binaryType: '', onopen: null, onmessage: null, onclose: null, onerror: null,
        send() {}, close() {}};
      queueMicrotask(() => dead.onclose?.({code: 1006}));
      return dead;
    }
    // The installation's first connection is its install; every later one is a reconnect.
    if (this.durable.connected) this.logs.connects.push({phase: this.durable.phase});
    this.durable.connected = true;
    this.conn = this.net.connect(this, this.caller, protocols);
    return this.conn.socket;
  }

  log(dir: 'in' | 'out', phase: string | undefined) { this.logs.frames.push({dir, phase: phase ?? this.durable.phase}); }
  sent(label: string) { this.logs.sends.push({intent: label, phase: this.durable.phase}); }

  /** The label of the intent a call start carries: a numbered start by its queue position, a send-once by its arguments. */
  labelAt(position: bigint, once?: Uint8Array): string {
    for (const p of this.client.pending('arguments')) {
      const found = once ? p.phase.tag !== 'Sent' && p.phase.tag !== 'Persisted' && equalBytes(p.arguments, once)
        : (p.phase.tag === 'Sent' || p.phase.tag === 'Persisted') && p.phase.value === position;
      if (found) return this.durable.labels.get(intentKey(p.intent)) ?? `${this.durable.prefix}?`;
    }
    return `${this.durable.prefix}?`;
  }

  // Records the decoded arguments of every intent the session lists, so a Fate can still name them.
  private learn() {
    for (const p of this.client.pending('arguments')) {
      const id = intentKey(p.intent);
      if (this.durable.intents.has(id)) continue;
      const decoded = this.client.decodeIntent(p);
      if (!decoded) continue;
      const entry = decoded.key.slice(decoded.key.indexOf('/') + 1);
      this.durable.intents.set(id, {entry, args: this.binding.board(entry, decoded.args), want: p.entry});
    }
  }

  private published(unit: Publication) {
    if (unit.tag === 'Batch' && unit.content.length) this.last = {publisher: this.pendingPublisher, decoder: now()};
    if (unit.tag !== 'Room' && unit.tag !== 'Latest') for (const fate of unit.fates) this.fated(fate);
    this.changed();
  }

  // The outbox log keeps every intent the client ended `LocallyUnknown`.
  private fated(fate: Fate) {
    if (fate.outcome.tag !== 'LocallyUnknown') return;
    const known = this.durable.intents.get(fate.intent);
    this.durable.uncertain.set(fate.intent, {intent: this.label(fate.intent), entry: known?.entry ?? '?', args: known?.args,
      state: 'uncertain'});
  }

  private label(id: bigint) { return this.durable.labels.get(id) ?? `${this.durable.prefix}?`; }

  // Advances the settle mark; the feeds observe the client themselves.
  private changed() { this.epoch++; }

  phase(label: string) { this.durable.phase = label; }

  outbox(): readonly OutboxEntry[] {
    const out: OutboxEntry[] = [];
    for (const p of this.client.pending('arguments')) {
      if (p.phase.tag === 'Retained' && p.phase.value.tag !== 'LocallyUnknown') continue;
      const id = intentKey(p.intent), known = this.durable.intents.get(id);
      out.push({intent: this.label(id), entry: known?.entry ?? '?', args: known?.args,
        state: p.phase.tag === 'Sent' ? 'sent' : p.phase.tag === 'Retained' ? 'uncertain' : 'stored'});
    }
    for (const [id, e] of this.durable.uncertain) if (!out.some(o => o.intent === this.label(id))) out.push(e);
    return out;
  }

  failures(): readonly Failure[] {
    const out: Failure[] = [];
    for (const p of this.client.pending('arguments')) {
      if (p.phase.tag !== 'Retained' || p.phase.value.tag !== 'Runner') continue;
      const [outcome] = p.phase.value.values;
      const id = intentKey(p.intent), entry = this.durable.intents.get(id)?.entry ?? '?';
      const reason = outcome.tag === 'Returned' ? this.binding.refusal(entry, outcome.value) ?? 'Ok'
        : outcome.tag === 'Refused' ? outcome.value.tag : outcome.tag;
      out.push({intent: this.label(id), args: this.durable.intents.get(id)?.args, reason});
    }
    return out;
  }

  connect() {
    if (this.stopped || this.online) return;
    this.online = true;
    this.client.reconnect();
  }

  disconnect() {
    if (!this.online) return;
    this.online = false;
    this.conn?.hangUp();
    this.conn = undefined;
  }

  hold(on: boolean) { this.held = on; if (!on && this.conn) this.deliver(this.conn.drain()); }
  release(what: Release) { if (this.conn) this.deliver(this.conn.release(what)); }
  dropReplies(on: boolean) { this.lossy = on; }
  private deliver(publisher: number | undefined) { if (publisher !== undefined) this.pendingPublisher = publisher; }

  flush(conn: Wire) { if (conn === this.conn && !this.held) this.deliver(conn.drain()); }
  flushAll(sender: Wire) { if (this.conn && this.conn !== sender) this.flush(this.conn); }

  stamps() { return this.last; }

  coverage(handle: object) {
    const publication = this.feeds.feed(handle as SubscriptionControl)?.current();
    return publication?.tag === 'Ready' ? publication.coverage : undefined;
  }

  resources(): Resources {
    let subscriptions = 0;
    const interests = new Set<number>();
    for (const handle of this.feeds.handles()) {
      const state = subscriptionReader(handle as never)?.state as Sub | undefined;
      if (state?.active) { subscriptions++; if (state.wireId !== undefined) interests.add(state.wireId); }
    }
    return {subscriptions, interests: interests.size, observers: this.feeds.observers, leases: 0, stagedBytes: this.conn?.stagedBytes ?? 0, outbox: this.outbox().length};
  }

  async restart(): Promise<Installation> {
    await this.stop();
    const next = new RealInstallation(this.net, this.durable, this.caller, false);
    await next.open(true);
    return next;
  }

  async stop() {
    if (this.stopped) return;
    this.stopped = true;
    this.online = false;
    for (const stop of this.stops.splice(0)) stop();
    this.feeds.close();
    this.conn?.hangUp();
    this.conn = undefined;
    await this.client.close();
    this.net.drop(this);
  }

  async switchAccount(caller: string) {
    // The client learns its Caller only from a Welcome: switching means a new connection as `caller`.
    this.caller = caller;
    if (this.online) { this.conn?.hangUp(); this.conn = undefined; this.client.reconnect(); }
    await this.settle();
  }

  async settle() {
    // Every hop is a microtask or a storage promise; the loop ends once a few turns change nothing.
    const marked = () => this.epoch + this.logs.frames.length * 7919 + this.logs.outbox_appends.length * 104729;
    let quiet = 0, seen = -1;
    for (let turn = 0; turn < 2000 && quiet < 4; turn++) {
      await new Promise<void>(resolve => setImmediate(resolve));
      const mark = marked();
      quiet = mark === seen ? quiet + 1 : 0;
      seen = mark;
      if (quiet === 4 && this.net.quiet) {
        await this.net.quiet();
        if (marked() !== seen) quiet = 0;
      }
    }
  }

  private call(name: CommandName, args: unknown) {
    const b = this.binding, want = b.wants[b.names.indexOf(name)]!;
    const phase = this.durable.phase, n = ++this.durable.next, label = `${this.durable.prefix}${n}`;
    const pending = this.client.call(want, b.args(name, args), bytes => b.result(name, bytes));
    this.durable.labels.set(pending.intent, label);
    this.durable.intents.set(pending.intent, {entry: name, args, want});
    void pending.stored?.then(() => this.logs.outbox_appends.push({intent: label, phase}), () => {});
    void pending.catch(() => {});
    return pending;
  }

  private subscribe(name: QueryName, args: unknown) {
    const kind = QUERY_KIND[name], b = this.binding;
    const handle: SubscriptionControl = this.client.subscribe(b.entries[name].want, b.args(name, args), b.subscription(kind),
      {query: b.queries[kind], args, codec: b.codec, unavailable: value => b.denied(value) ? 'Revoked' : undefined});
    return handle;
  }
}
