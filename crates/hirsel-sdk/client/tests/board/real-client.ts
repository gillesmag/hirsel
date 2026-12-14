// A `BoardTransport` over the real `hirsel.16` TypeScript client. Every installation is a real `Client`
// (`live.js`) on its own `MemoryStorage`; its socket is an in-memory loopback to `Loopback`, which serves
// the shared `place.ts` Place by decoding the client's frames and answering with frames it encodes, both
// with the real `protocol/frame.js` codec. The client's own kernel, queues, ordered streams, Batch
// publication, cover and Round proof decide what each installation holds.
//
// What is test glue, not client code:
// - The byte codecs of the board's arguments, rows and query value (the generated bindings would supply
//   them). Arguments and rows are bigint-aware JSON; keys are `place.ts` `encodeKey`.
// - The fold from the client's state to a `LocalFeed`. The client has no local feed yet, so `publish`
//   reads `subscriptionReader(handle).state` (image, cover, proof, due, restored) and the session's
//   `pending('arguments')` and Fates, and `standing` mirrors `signals.ts` `standing` line for line.
// - `pin` asks the client's `KeptImages`, which needs crash-durable storage: on `MemoryStorage` it answers
//   `Unsupported`, so the laws that pin run on `Synthetic` (see `board.test.ts`).
// - The logs. `frames` records the client's `Call` and `Subscribe` frames and each `Batch` delivered to it;
//   handshake, credit, resume and ping frames are left out, as the laws count application traffic only.
//   `sends` records every call start the Place receives, a resend of a decided position included.
import {Client, type Fate, type Publication} from '../../client/live.js';
import {MemoryStorage} from '../../client/memory.js';
import {Frame, Group, QueueReply, type Caller, type Coverage as WireCoverage, type Outcome as WireOutcome,
  type Round, type Want} from '../../client/protocol/frame.js';
import {subscriptionReader, type Proof, type Sub, type Subscription, type SubscriptionCodec} from '../../client/image.js';
import {fatePositions} from '../../client/publication.js';
import type {Cover} from '../../client/cover.js';
import type {Clock, Socket} from '../../client/browser.js';
import {attachLocalFeed, type Coverage, type LocalFeed, type LocalIntent, type LocalPublication, type Pin} from '../../client/local.js';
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
const WANTS: Want[] = NAMES.map(n => ENTRIES[n].want);
const KINDS = NAMES.map(n => ENTRIES[n].kind);
const STUBS = NAMES.map(n => ({key: ENTRIES[n].key, args: {decode: decodeJson}}));
const QUERY_KIND = {board_window: 'window', board_all: 'all', board_tally: 'tally'} as const;
const SLOT_NAMES: Record<Query['kind'], readonly string[]> = {window: ['cards', 'comments'], all: ['cards', 'comments'],
  tally: ['tallies']};
const slotIndex = (kind: Query['kind'], name: string) => SLOT_NAMES[kind].indexOf(name);

// A query's value: one byte, 1 for a selection and 0 for the Place's `Denied` answer.
const DENIED = 0, SELECTED = 1;
type Decision = {tag: 'Ok'; value: unknown} | {tag: 'Error'; reason: {tag: string}};
const isError = (bytes: Uint8Array) => (decodeJson(bytes) as Decision).tag === 'Error';

function subscriptionCodec(kind: Query['kind']): SubscriptionCodec<number, Record<string, unknown>, Record<string, unknown>> {
  const names = SLOT_NAMES[kind];
  return {
    value: bytes => { if (bytes.length !== 1 || bytes[0]! > 1) throw new TypeError('BadValue'); return bytes[0]!; },
    slot: position => { const name = names[position]; if (name === undefined) throw new TypeError('BadSlot'); return name; },
    row: row => { if (row.value.tag !== 'Some') throw new TypeError('NoRow'); return Object.freeze(decodeJson(row.value.value)); },
    key: (slot, key) => encodeKey(String(slot), key),
  };
}

const callerOf = (name: string): Caller => {
  const subject = new Uint8Array(16);
  subject.set(utf8.encode(name).subarray(0, 16));
  return {issuer: 2, subject};
};
const now = () => Number(process.hrtime.bigint() / 1000n);
const intentKey = (bytes: Uint8Array) => bytes.reduce((n, byte) => n << 8n | BigInt(byte), 0n);

// --- The Place's side of the wire ------------------------------------------------------------------------

interface Stream { through: bigint | undefined; readonly replies: Map<bigint, WireOutcome> }
type Unit = {readonly kind: 'content'; readonly publisher: number; readonly group: Group; readonly round: Round}
  | {readonly kind: 'fate'; readonly publisher: number; readonly reply: QueueReply};
interface ServedSub { readonly id: number; readonly query: Query; last?: string }
const IDENTITY = {digest: new Uint8Array(32).fill(0xb0), target: 'local-board', n_place: 1n};
const GRANT = {calls: 0n, byte_count: 0n, share_calls: 16, share_bytes: 262144n};
const STORE = {hi: 0x169n, lo: 1n};

/** One connection, as the Place serves it. Handshake and credit frames go out at once; Batches queue as units. */
class Conn {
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

  get stagedBytes() {
    return this.units.reduce((n, u) => n + (u.kind === 'content' ? Group.encode(u.group).length : QueueReply.encode(u.reply).length), 0);
  }

  /** The Place went away under this connection, as a network loss would take it. */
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
        this.emit({tag: 'Welcome', values: [callerOf(this.caller), 1n, GRANT, 262144, 262144n, IDENTITY.digest,
          IDENTITY.target, IDENTITY.n_place, 14000000n, 5184000000n, STORE, 0,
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
    const label = this.install.labelAt(position);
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

  /** Deliver the oldest held unit of a kind, or every held unit in one Batch. */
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

  /** Deliver each held unit as its own Batch, in order. */
  drain(): number | undefined {
    let publisher: number | undefined;
    while (this.units.length) publisher = this.release(this.units[0]!.kind);
    return publisher;
  }
}

function complete(sub: ServedSub, answer: Answer): Group {
  if (answer.denied) return {tag: 'Complete', values: [sub.id, Uint8Array.of(DENIED), [], []]};
  const rows = [...answer.image].flatMap(([slot, rows]) => [...rows].map(([key, row]) => ({
    slot: slotIndex(sub.query.kind, slot), key: Uint8Array.from(key.match(/../g)!.map(b => parseInt(b, 16))),
    value: {tag: 'Some' as const, value: encodeJson(row)}})));
  // Half-open spans over encoded keys, as the wire states them. Only `cards` and `tallies` disclose one.
  const span = (lo: Uint8Array, hi: Uint8Array): WireCoverage =>
    ({tag: 'Covered', values: [[{lo: {tag: 'Some', value: lo}, hi: {tag: 'Some', value: hi}}], {tag: 'None'}]});
  const {query} = sub;
  const cover = query.kind === 'tally' ? {slot: 0, cover: span(u64(query.args), u64(query.args + 1n))}
    : query.kind === 'window' ? {slot: 0, cover: span(tuple([query.args.project, query.args.low], 2), tuple([query.args.project, query.args.high], 2))}
    : {slot: 0, cover: span(tuple([query.args.project, 0n], 2), tuple([query.args.project + 1n, 0n], 2))};
  if (query.kind === 'all' && query.args.project === LAST) throw new RangeError('project');
  return {tag: 'Complete', values: [sub.id, Uint8Array.of(SELECTED), rows, [cover]]};
}

export class Loopback implements BoardTransport {
  readonly source = 'hirsel.16-loopback';
  readonly place = new Place();
  private readonly conns = new Set<Conn>();
  private readonly streams = new Map<string, Stream>();
  private readonly installs = new Set<RealInstallation>();

  constructor(seed: Seed) {
    seeding(seed).forEach(([command, args], i) => {
      const {outcome} = this.place.execute(OWNER, 'seed', COMMANDS[command], args, `seed${i}`);
      if (!outcome.ok) throw new Error(`SeedRefused ${command} ${outcome.reason}`);
    });
    this.place.effects.length = 0;
  }

  async install(name: string, caller: string): Promise<Installation> {
    const durable: Durable = {name, prefix: name.toLowerCase(), storage: new MemoryStorage(), next: 0,
      labels: new Map(), intents: new Map(), uncertain: new Map(), phase: 'start', connected: false,
      logs: {frames: [], connects: [], outbox_appends: [], sends: []}};
    const install = new RealInstallation(this, durable, caller, true);
    await install.open();
    return install;
  }

  effects(): readonly PlaceEffect[] { return [...this.place.effects]; }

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
  readonly name: string;
  readonly prefix: string;
  readonly storage: MemoryStorage;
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

// One intent as the fold sees it, as in `signals.ts` `Folded`.
interface Folded { readonly id: bigint; readonly order: bigint; readonly queue: bigint; position?: bigint; sent: boolean; decided: boolean }

// `signals.ts` `standing`, unchanged: an intent whose position the image's proof covers is in the image
// already; without a proof for its queue a sent intent and every later one wait; a positionless
// success is in every current, not-due image; anything else applies over the image.
function standing(intent: Folded, proof: Proof | undefined, current: boolean, blocked: boolean): LocalIntent['standing'] | undefined {
  if (intent.position !== undefined) {
    const through = proof?.get(intent.queue);
    if (through === undefined) { if (intent.sent || intent.decided) return 'withheld'; }
    else if (through !== null && intent.position <= through) return;
  } else if (intent.decided && current) return;
  return blocked ? 'withheld' : intent.decided ? 'decided' : 'open';
}

interface Feed { readonly handle: Subscription<number, Record<string, unknown>, Record<string, unknown>>; readonly kind: Query['kind'];
  readonly listeners: Set<() => void>; released: boolean; cache?: {epoch: number; publication: LocalPublication} }

class RealInstallation implements Installation {
  readonly api: BoardApi;
  private client!: Client;
  private conn?: Conn;
  private online: boolean;
  private held = false;
  lossy = false;
  private stopped = false;
  private epoch = 0;
  private last: Stamps = {publisher: 0, decoder: 0};
  private pendingPublisher = 0;
  private readonly feeds = new Set<Feed>();
  private readonly byHandle = new WeakMap<object, Feed>();
  /** Successes whose Fate published, kept until no image still owes them (as `signals.ts` keeps them). */
  private readonly decided = new Map<bigint, Folded>();
  private readonly stops: (() => void)[] = [];
  caller: string;
  private readonly net: Loopback;
  private readonly durable: Durable;

  constructor(net: Loopback, durable: Durable, caller: string, online: boolean) {
    this.net = net; this.durable = durable;
    this.caller = caller;
    this.online = online;
    const command = (name: CommandName) => Object.assign((args: unknown) => this.call(name, args), {entry: ENTRIES[name]});
    const subscribe = (name: keyof typeof QUERY_KIND) => (args: unknown) => this.subscribe(name, args);
    this.api = Object.freeze({
      boardWindow: subscribe('board_window'), boardAll: subscribe('board_all'), boardTally: subscribe('board_tally'),
      moveCard: command('move_card'), renameCard: command('rename_card'), increment: command('increment'),
      sendOnce: command('send_once'), setMember: command('set_member'), claim: command('claim'),
      addCard: command('add_card'), addComment: command('add_comment'),
    }) as unknown as BoardApi;
  }

  get name() { return this.durable.name; }
  get logs() { return this.durable.logs; }

  async open() {
    const clock: Clock = {now: () => Date.now(), random: () => Math.random(),
      set: (fn, ms) => setTimeout(fn, ms).unref(), clear: id => clearTimeout(id as ReturnType<typeof setTimeout>)};
    this.client = await Client.open({
      url: 'ws://local-board/hirsel', storage: this.durable.storage, crashDurable: false, wants: WANTS, kinds: KINDS,
      stubs: STUBS, identity: IDENTITY, clock, returnedError: (_, bytes) => isError(bytes),
      socket: () => this.socket(),
    });
    this.net.adopt(this);
    this.stops.push(this.client.observe(unit => this.published(unit)));
    this.stops.push(this.client.observeIntents(() => { this.learn(); this.changed(); }));
    this.stops.push(this.client.observeState(() => this.changed()));
    this.learn();
    await this.settle();
  }

  private socket(): Socket {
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
    this.conn = this.net.connect(this, this.caller);
    return this.conn.socket;
  }

  log(dir: 'in' | 'out', phase: string | undefined) { this.logs.frames.push({dir, phase: phase ?? this.durable.phase}); }
  sent(label: string) { this.logs.sends.push({intent: label, phase: this.durable.phase}); }

  /** The label of this installation's intent stored at `position` on its queue. */
  labelAt(position: bigint): string {
    for (const p of this.client.pending()) {
      if ((p.phase.tag === 'Sent' || p.phase.tag === 'Persisted') && p.phase.value === position) {
        return this.durable.labels.get(intentKey(p.intent)) ?? `${this.durable.prefix}?`;
      }
    }
    return `${this.durable.prefix}?`;
  }

  // Records the decoded arguments of every intent the session lists, so a Fate can still name them.
  private learn() {
    for (const p of this.client.pending('arguments')) {
      const id = intentKey(p.intent);
      if (this.durable.intents.has(id)) continue;
      const decoded = this.client.decodeIntent(p);
      if (decoded) this.durable.intents.set(id, {entry: decoded.key.replace(/^board\//, ''), args: decoded.args, want: p.entry});
    }
  }

  private published(unit: Publication) {
    if (unit.tag === 'Batch' && unit.content.length) this.last = {publisher: this.pendingPublisher, decoder: now()};
    if (unit.tag !== 'Room' && unit.tag !== 'Latest') {
      const retained = new Set(this.client.pending().filter(p => p.phase.tag === 'Retained').map(p => intentKey(p.intent)));
      for (const fate of unit.fates) this.fated(fate, retained);
    }
    if ((unit.tag === 'Gap' && unit.scopeChanged) || (unit.tag === 'Ended' && unit.handle === undefined)) this.decided.clear();
    this.changed();
  }

  private fated(fate: Fate, retained: ReadonlySet<bigint>) {
    if (fate.outcome.tag === 'LocallyUnknown') {
      const known = this.durable.intents.get(fate.intent);
      this.durable.uncertain.set(fate.intent, {intent: this.label(fate.intent), entry: known?.entry ?? '?', args: known?.args,
        state: 'uncertain'});
      return;
    }
    if (fate.outcome.tag !== 'Returned' || retained.has(fate.intent)) return;
    const known = this.durable.intents.get(fate.intent);
    if (!known) return;
    const position = fatePositions.get(fate);
    const queue = [...this.client.pending('arguments')].find(p => intentKey(p.intent) === fate.intent)?.queue;
    this.decided.set(fate.intent, {id: fate.intent, order: fate.intent, queue: queue ? intentKey(queue) : this.queueToken(),
      ...(position !== undefined && {position}), sent: true, decided: true});
  }

  // The default queue's token, read from any stored intent of this session. Every board call joins it.
  private queueToken(): bigint {
    for (const p of this.client.pending()) if (p.queue.length) return intentKey(p.queue);
    return this.lastQueue ?? 0n;
  }
  private lastQueue?: bigint;

  private label(id: bigint) { return this.durable.labels.get(id) ?? `${this.durable.prefix}?`; }

  private changed() {
    this.epoch++;
    for (const feed of [...this.feeds]) for (const listener of [...feed.listeners]) listener();
  }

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
      const reason = outcome.tag === 'Returned' ? (decodeJson(outcome.value) as Decision & {tag: 'Error'}).reason.tag
        : outcome.tag === 'Refused' ? outcome.value.tag : outcome.tag;
      const id = intentKey(p.intent);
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

  flush(conn: Conn) { if (conn === this.conn && !this.held) this.deliver(conn.drain()); }
  flushAll(sender: Conn) { if (this.conn && this.conn !== sender) this.flush(this.conn); }

  stamps() { return this.last; }

  coverage(handle: object) {
    const feed = this.byHandle.get(handle);
    const publication = feed && this.current(feed);
    return publication?.tag === 'Ready' ? publication.coverage : undefined;
  }

  resources(): Resources {
    let observers = 0, subscriptions = 0, interests = 0;
    for (const feed of this.feeds) {
      observers += feed.listeners.size;
      const state = subscriptionReader(feed.handle)?.state as Sub | undefined;
      if (state?.active) { subscriptions++; if (state.wireId !== undefined) interests++; }
    }
    return {subscriptions, interests, observers, leases: 0, stagedBytes: this.conn?.stagedBytes ?? 0, outbox: this.outbox().length};
  }

  async restart(): Promise<Installation> {
    await this.stop();
    const next = new RealInstallation(this.net, this.durable, this.caller, false);
    await next.open();
    return next;
  }

  async stop() {
    if (this.stopped) return;
    this.stopped = true;
    this.online = false;
    for (const stop of this.stops.splice(0)) stop();
    this.conn?.hangUp();
    this.conn = undefined;
    await this.client.close();
    for (const feed of this.feeds) { feed.released = true; feed.listeners.clear(); }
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
    let quiet = 0, seen = -1;
    for (let turn = 0; turn < 2000 && quiet < 4; turn++) {
      await new Promise<void>(resolve => setImmediate(resolve));
      const mark = this.epoch + this.logs.frames.length * 7919;
      quiet = mark === seen ? quiet + 1 : 0;
      seen = mark;
    }
  }

  private call(name: CommandName, args: unknown) {
    const index = NAMES.indexOf(name);
    const phase = this.durable.phase, n = ++this.durable.next, label = `${this.durable.prefix}${n}`;
    const pending = this.client.call(WANTS[index]!, encodeJson(args), bytes => decodeJson(bytes));
    this.durable.labels.set(pending.intent, label);
    this.durable.intents.set(pending.intent, {entry: name, args, want: WANTS[index]!});
    void pending.stored?.then(() => this.logs.outbox_appends.push({intent: label, phase}), () => {});
    void pending.catch(() => {});
    return pending;
  }

  private subscribe(name: keyof typeof QUERY_KIND, args: unknown) {
    const kind = QUERY_KIND[name];
    const handle = this.client.subscribe(ENTRIES[name].want, encodeJson(args), subscriptionCodec(kind));
    const feed: Feed = {handle, kind, listeners: new Set(), released: false};
    this.feeds.add(feed);
    this.byHandle.set(handle, feed);
    const local: LocalFeed = {
      query: QUERIES[kind], args, codec: localCodec,
      current: () => this.current(feed),
      observe: listener => {
        const once = () => listener();
        feed.listeners.add(once);
        return () => { feed.listeners.delete(once); };
      },
      release: () => {
        if (feed.released) return;
        feed.released = true;
        handle.unsubscribe();
        this.feeds.delete(feed);
      },
      pin: () => this.pin(feed),
    };
    attachLocalFeed(handle, local);
    return handle;
  }

  private async pin(feed: Feed): Promise<Pin> {
    const state = subscriptionReader(feed.handle)?.state as Sub | undefined;
    if (!state?.image || state.restored) return {tag: 'Incomplete', missing: []};
    // The client's kept images need crash-durable storage; `KeptImages.pin` reports what it can do.
    const result = await this.client.kept.pin({key: `${this.durable.name}/${feed.handle.id}`, caller: callerOf(this.caller),
      basis: {id: `${this.durable.name}/h${feed.handle.id}`, version: 0n}, snapshot: {value: state.image.value.raw, rows: []},
      cover: [], progress: [], release: [], needs: [], maxBytes: 1 << 20} as unknown as Parameters<Client['kept']['pin']>[0]);
    if (result.tag === 'Ready') return {tag: 'Ready', basis: {id: `${this.durable.name}/pin`, freshness: 'saved'},
      bytes: BigInt(result.bytes), unpin: async () => { await result.unpin(); }};
    return result.tag === 'Capacity' ? {tag: 'Capacity', required: BigInt(result.required), available: BigInt(result.available)}
      : result.tag === 'Refused' ? {tag: 'Refused'} : {tag: 'Unsupported'};
  }

  private current(feed: Feed): LocalPublication {
    if (feed.released || this.stopped) return {tag: 'Ended'};
    if (feed.cache?.epoch === this.epoch) return feed.cache.publication;
    const publication = this.publish(feed);
    feed.cache = {epoch: this.epoch, publication};
    return publication;
  }

  private publish(feed: Feed): LocalPublication {
    const state = subscriptionReader(feed.handle)?.state as Sub | undefined;
    if (!state?.active) return {tag: 'Ended'};
    const live = this.client.state === 'Ready';
    if (!state.image) return live ? {tag: 'Pending'} : {tag: 'Unavailable', reason: 'Offline'};
    if ((state.image.value.decoded as number) === DENIED) return {tag: 'Unavailable', reason: 'Revoked'};
    const image = new Map<string, ReadonlyMap<string, unknown>>();
    for (const name of SLOT_NAMES[feed.kind]) {
      const slot = state.image.slots.get(name);
      image.set(name, new Map([...(slot?.entries ?? [])].map(([key, v]) => [key, v.decoded])));
    }
    const coverage: Record<string, Coverage> = {};
    for (const [slot, cover] of state.cover ?? []) {
      const name = SLOT_NAMES[feed.kind][slot];
      if (name !== undefined) coverage[name] = localCover(cover);
    }
    const current = !state.restored;
    return {tag: 'Ready', basis: {id: `${this.durable.name}/h${feed.handle.id}#${this.epoch}`, freshness: current && live ? 'live' : 'saved'},
      repairing: false, image, coverage, intents: this.intents(state, current)};
  }

  // The session's stored intents over one image, folded as `signals.ts` `refresh` folds them.
  private intents(state: Sub, current: boolean): LocalIntent[] {
    const folded: Folded[] = [];
    for (const p of this.client.pending('arguments')) {
      if (p.queue.length === 0 || p.phase.tag === 'Retained') continue;
      const id = intentKey(p.intent);
      this.lastQueue = intentKey(p.queue);
      folded.push({id, order: p.order, queue: intentKey(p.queue), sent: p.phase.tag === 'Sent', decided: false,
        ...((p.phase.tag === 'Persisted' || p.phase.tag === 'Sent') && {position: p.phase.value})});
    }
    for (const d of this.decided.values()) if (!folded.some(f => f.id === d.id)) folded.push(d);
    folded.sort((a, b) => a.order < b.order ? -1 : a.order > b.order ? 1 : 0);
    const out: LocalIntent[] = [];
    let blocked = false;
    for (const f of folded) {
      const s = standing(f, current ? state.proof : undefined, current && !state.due, blocked);
      if (s === 'withheld') blocked = true;
      if (s === undefined) { if (f.decided) this.decided.delete(f.id); continue; }
      const known = this.durable.intents.get(f.id);
      if (!known) continue;
      out.push({id: f.id, order: f.order, want: known.want, args: known.args, standing: s});
    }
    return out;
  }
}

function localCover(cover: Cover): Coverage {
  if (cover.tag === 'Opaque') return {tag: 'Opaque'} as unknown as Coverage;
  return {tag: 'Covered', spans: cover.spans.map(([lo, hi]) => ({
    lo: lo === null ? {tag: 'Unbounded'} : {tag: 'Included', key: lo},
    hi: hi === null ? {tag: 'Unbounded'} : {tag: 'Excluded', key: hi}}))} as Coverage;
}

