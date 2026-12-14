// A `BoardTransport` whose installations connect to a served `board.hirsel` Place over `hirsel.16`. Each
// installation is the same real `Client` glue as `Loopback` (`real-client.ts`), on its own crash-durable
// `NodeStorage` directory, with the generated bindings' codecs and a credential the dev issuer signs.
// `produce.py` serves the Place and names it in `BOARD_PLACE`; every transport restores the Place's empty
// checkpoint, then seeds it as `owner`.
//
// The only glue between the client and the Place is `Relay`, which forwards frames unchanged unless a law
// holds or drops delivery. A held Batch splits into its content part (groups and round) and its fate part
// (replies), each stamped with the Batch's version or the last delivered one, whichever is later.
//
// The effect ledger is the Place's own `effects` table, which only the owner may read. Each row names a
// Caller and an entry; the k-th row for a pair is that Caller's k-th call of the entry the Place did not
// refuse, counted in the order the relays saw the calls go out.
import {execFile} from 'node:child_process';
import {mkdtempSync, readFileSync, rmSync} from 'node:fs';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';
import {promisify} from 'node:util';
import {Client, type Options} from '../../client/live.js';
import {MemoryStorage} from '../../client/memory.js';
import {NodeStorage} from '../../client/node.js';
import {Frame, Group, QueueReply, type Caller, type Outcome, type Round} from '../../client/protocol/frame.js';
import {subscriptionReader, type Sub} from '../../client/image.js';
import type {Socket} from '../../client/browser.js';
import type {LocalCodec} from '../../client/local.js';
import type {Artifact} from '../../client/kept.js';
import {COMMANDS, QUERIES, codec as boardCodec, type CommandName, type Query} from './place.ts';
import {QUERY_KIND, RealInstallation, artifact, type Binding, type BoardCodec, type Net, type QueryName, type Wire} from './real-client.ts';
import {OWNER, seeding, type BoardTransport, type Installation, type PlaceEffect, type Release, type Seed} from './transport.ts';

const run = promisify(execFile);
const utf8 = new TextEncoder(), text = new TextDecoder();
const now = () => Number(process.hrtime.bigint() / 1000n);
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const ISSUER = 2;
const QUIET_MS = 150, QUIET_LIMIT_MS = 20000;

/** Where `produce.py` serves the Place: the kit's `hirsel`, the package, its WebSocket and the generated bindings. */
export interface Served { readonly hirsel: string; readonly board: string; readonly url: string; readonly sdk: string; readonly state: string }
export function served(): Served | undefined {
  const raw = process.env.BOARD_PLACE;
  return raw ? JSON.parse(raw) as Served : undefined;
}

// --- The generated bindings ------------------------------------------------------------------------------

interface Codec { encode(value: unknown): Uint8Array; decode(bytes: Uint8Array): unknown }
interface Stub { readonly key: string; readonly name: string; readonly kind: 'query' | 'transact'; readonly want: Options['wants'][number];
  readonly args: Codec; readonly result: Codec }
interface Generated {
  readonly identity: NonNullable<Options['identity']>;
  readonly want: Options['wants'];
  readonly kind: Options['kinds'];
  readonly stub: readonly Stub[];
  queryCodec(value: Codec, names: readonly string[], keys: readonly Codec[], rows: readonly Codec[]): BoardCodec & {key(name: string, key: unknown): Uint8Array};
}
type Codecs = Record<string, Codec>;

const callerOf = (name: string): Caller => ({issuer: ISSUER, subject: utf8.encode(name)});
const nameOf = (caller: Caller) => text.decode(caller.subject);
type Decided = {tag: 'Ok'; value: unknown} | {tag: 'Error'; value: {tag: string}};

// The board's query slots, by generated entry index, with their key and row codecs.
const SLOTS: Record<Query['kind'] | 'effects', {index: number; names: readonly string[]}> = {
  window: {index: 0, names: ['cards', 'comments']}, all: {index: 1, names: ['cards', 'comments']},
  tally: {index: 2, names: ['tallies']}, effects: {index: 11, names: ['effects']},
};

function generatedBinding(g: Generated, codec: Codecs): Binding & {query(kind: keyof typeof SLOTS): BoardCodec} {
  const stubs = new Map(g.stub.map(s => [s.name, s]));
  const stub = (name: string) => { const s = stubs.get(name); if (!s) throw new TypeError(`UnknownEntry ${name}`); return s; };
  // One codec object per kind, so handles on equal arguments share one interest (keyed by entry, args, codec).
  const built = new Map<keyof typeof SLOTS, BoardCodec>();
  const query = (kind: keyof typeof SLOTS): BoardCodec => {
    let c = built.get(kind);
    if (!c) built.set(kind, c = buildQuery(kind));
    return c;
  };
  const buildQuery = (kind: keyof typeof SLOTS): BoardCodec => {
    const {index, names} = SLOTS[kind];
    const qc = g.queryCodec(codec[`Value${index}`]!, names, names.map((_, s) => codec[`Key${index}_${s}`]!),
      names.map((_, s) => codec[`RowValue${index}_${s}`]!));
    return {...qc, row(row) {
      const decoded = qc.row(row) as unknown as {value: {tag: string; value?: unknown}};
      if (decoded.value.tag !== 'Some') throw new TypeError('NoRow');
      return Object.freeze(decoded.value.value);
    }} as BoardCodec;
  };
  const keys = query('all') as unknown as {key(name: string, key: unknown): Uint8Array};
  const tally = query('tally') as unknown as {key(name: string, key: unknown): Uint8Array};
  const local: LocalCodec = {
    key: (slot, key) => slot === 'tallies' ? tally.key(slot, key) : keys.key(slot, key),
    row: boardCodec.row,
  };
  const toWire = (name: string, args: unknown) => name === 'set_member'
    ? {...args as object, member: callerOf((args as {member: string}).member)} : args;
  const entries = Object.fromEntries([...Object.values(COMMANDS), 'move_card', 'rename_card', 'send_once', ...Object.keys(QUERY_KIND)]
    .map(name => { const s = stub(name); return [name, Object.freeze({key: s.key, kind: s.kind, want: s.want})]; }));
  // The app declares which slots disclose their key intervals; the generator cannot say it yet.
  const queries = Object.fromEntries(Object.entries(QUERIES).map(([kind, q]) =>
    [kind, {...q, want: g.want[SLOTS[kind as Query['kind']].index]!}])) as Binding['queries'];
  return {
    identity: g.identity, names: g.stub.map(s => s.name), wants: [...g.want], kinds: g.kind, stubs: g.stub,
    entries: entries as Binding['entries'], queries, codec: local,
    args: (name, args) => stub(name).args.encode(toWire(name, args)),
    board: (name, args) => name === 'set_member'
      ? {...args as object, member: nameOf((args as {member: Caller}).member)} : args,
    result: (name, bytes) => stub(name).result.decode(bytes),
    refusal(name, bytes) {
      const s = stubs.get(name);
      if (!s) return undefined;
      const decided = s.result.decode(bytes) as Decided;
      return decided.tag === 'Error' ? decided.value.tag : undefined;
    },
    subscription: kind => query(kind),
    denied: value => (value as {tag: string}).tag === 'Denied',
    caller: callerOf,
    query,
  };
}

// --- The relay between one installation and the Place ----------------------------------------------------

type Batch = Extract<Frame, {tag: 'Batch'}>['values'];
interface Unit { readonly kind: 'content' | 'fate'; readonly publisher: number; readonly version: bigint; readonly batch: Batch }
interface Sent { readonly caller: string; readonly entry: string; readonly label: string; refused?: boolean }

class Relay implements Wire {
  readonly socket: Socket;
  private readonly ws: WebSocket;
  private units: Unit[] = [];
  private delivered = 0n;
  private closed = false;
  private readonly calls = new Map<string, Sent>();
  private readonly subs = new Set<number>();
  private readonly subscribed = new Set<number>();
  private readonly net: Hirsel16;
  private readonly install: RealInstallation;

  constructor(net: Hirsel16, install: RealInstallation, caller: string, protocols: string[]) {
    this.net = net; this.install = install;
    const ws = this.ws = new WebSocket(net.place.url, protocols);
    ws.binaryType = 'arraybuffer';
    const self = this;
    this.socket = {
      binaryType: '', onopen: null, onmessage: null, onclose: null, onerror: null,
      send(data) { if (!self.closed) self.out(data, caller); },
      close() { self.hangUp(1000); },
    };
    ws.onopen = () => { if (!this.closed) this.socket.onopen?.(); };
    ws.onerror = () => {};
    ws.onclose = event => {
      if (this.closed) return;
      this.forget();
      this.socket.onclose?.({code: event.code});
    };
    ws.onmessage = event => { if (!this.closed) this.in(new Uint8Array(event.data as ArrayBuffer)); };
  }

  /** Calls and subscriptions the Place has not answered yet, or open subscriptions not yet sent on this connection. */
  get waiting() {
    return !this.closed && (this.calls.size > 0 || this.subs.size > 0 || this.install.awaitingSubscribe(this.subscribed));
  }

  get stagedBytes() {
    return this.units.reduce((n, u) => n + u.batch[3].reduce((m, g) => m + Group.encode(g).length, 0)
      + u.batch[6].reduce((m, r) => m + QueueReply.encode(r).length, 0), 0);
  }

  hangUp(code = 1006) {
    if (this.closed) return;
    this.forget();
    this.ws.close();
    queueMicrotask(() => this.socket.onclose?.({code}));
  }

  private forget() {
    this.closed = true;
    this.units = [];
    this.calls.clear();
    this.subs.clear();
    this.subscribed.clear();
    this.net.forget(this);
  }

  private out(data: Uint8Array, caller: string) {
    this.net.touch();
    const frame = Frame.decode(data);
    if (frame.tag === 'Subscribe') {
      this.subs.add(frame.values[0]);
      this.subscribed.add(frame.values[0]);
      this.install.log('out', 'subscribe');
    } else if (frame.tag === 'Unsubscribe') this.subs.delete(frame.value);
    else if (frame.tag === 'Call') {
      for (const start of frame.values[0]) {
        if (start.tag !== 'NumberedStart' && start.tag !== 'OnceStart') continue;
        const item = start.values[1];
        const label = this.install.labelAt(item.position, start.tag === 'OnceStart' ? item.arg : undefined);
        this.install.sent(label);
        this.calls.set(`${item.handle}:${item.position}`, this.net.sent(caller, this.net.binding.names[item.slot] ?? '?', label));
      }
      this.install.log('out', undefined);
    }
    this.ws.send(data);
  }

  private in(data: Uint8Array) {
    this.net.touch();
    const frame = Frame.decode(data);
    if (frame.tag === 'Ended') this.subs.delete(frame.values[0]);
    if (frame.tag !== 'Batch') { this.socket.onmessage?.({data}); return; }
    const [version, server, base, groups, done, localDone, replies, credit, round] = frame.values;
    for (const group of groups) this.subs.delete(group.values[0]);
    for (const reply of replies) {
      const key = `${reply.handle}:${reply.position}`, sent = this.calls.get(key);
      this.calls.delete(key);
      const outcome = 'value' in reply.result && typeof reply.result.value === 'object' ? reply.result.value as Outcome : undefined;
      if (sent && outcome) sent.refused = outcome.tag !== 'Returned' || this.net.binding.refusal(sent.entry, outcome.value) !== undefined;
    }
    const kept = this.install.lossy ? [] : replies;
    const publisher = now();
    const rest: Batch = [version, server, base, groups, done, localDone, [], credit, round];
    // A Batch with neither content nor a kept reply carries only credit or other fates: it is never held.
    if (groups.length === 0 && round.tag === 'None' && kept.length === 0) {
      this.emit([{kind: 'content', publisher, version, batch: rest}]);
      return;
    }
    if (groups.length > 0 || round.tag === 'Some') this.units.push({kind: 'content', publisher, version, batch: rest});
    if (kept.length) {
      this.units.push({kind: 'fate', publisher, version,
        batch: [version, server, base, [], [], [], kept, {tag: 'None'}, {tag: 'None'}]});
    }
    this.install.flush(this);
  }

  private emit(units: readonly Unit[]): number | undefined {
    if (units.length === 0) return;
    let version = this.delivered, round: Round | undefined, credit: Batch[7] = {tag: 'None'};
    const [first] = units;
    const batch: Batch = [0n, first!.batch[1], first!.batch[2], [], [], [], [], {tag: 'None'}, {tag: 'None'}];
    for (const u of units) {
      if (u.version > version) version = u.version;
      batch[3].push(...u.batch[3]); batch[4].push(...u.batch[4]); batch[5].push(...u.batch[5]); batch[6].push(...u.batch[6]);
      if (u.batch[7].tag === 'Some') credit = u.batch[7];
      if (u.batch[8].tag === 'Some') round = u.batch[8].value;
    }
    batch[0] = this.delivered = version;
    batch[7] = credit;
    batch[8] = round ? {tag: 'Some', value: round} : {tag: 'None'};
    this.socket.onmessage?.({data: Frame.encode({tag: 'Batch', values: batch})});
    this.install.log('in', undefined);
    return Math.max(...units.map(u => u.publisher));
  }

  release(what: Release): number | undefined {
    if (what === 'all') return this.emit(this.units.splice(0));
    const i = this.units.findIndex(u => u.kind === what);
    return i < 0 ? undefined : this.emit(this.units.splice(i, 1));
  }

  drain(): number | undefined {
    let publisher: number | undefined;
    while (this.units.length) publisher = this.emit(this.units.splice(0, 1));
    return publisher;
  }
}

// --- The transport ---------------------------------------------------------------------------------------

export class Hirsel16 implements BoardTransport, Net {
  readonly source = 'hirsel.16';
  readonly crashDurable = true;
  // The served SDK's generated module is the code each installation boots offline.
  readonly release: readonly Artifact[];
  readonly place: Served;
  readonly binding: ReturnType<typeof generatedBinding>;
  private readonly ready: Promise<void>;
  private readonly relays = new Set<Relay>();
  private readonly installs = new Set<RealInstallation>();
  private readonly tokens = new Map<string, Promise<Uint8Array>>();
  private readonly dirs = new Map<string, string>();
  private readonly ledger: Sent[] = [];
  private readonly root: string;
  private owner?: {client: Client; effects: object; seeded: number};
  private last = Date.now();

  static async load(place: Served): Promise<(seed: Seed) => Hirsel16> {
    const g = await import(pathToFileURL(join(place.sdk, 'entries.js')).href) as Generated;
    const codec = await import(pathToFileURL(join(place.sdk, 'codec.js')).href) as Codecs;
    const binding = generatedBinding(g, codec);
    const release = [await artifact('entries.js', readFileSync(join(place.sdk, 'entries.js')))];
    return seed => new Hirsel16(place, binding, seed, release);
  }

  private constructor(place: Served, binding: ReturnType<typeof generatedBinding>, seed: Seed, release: readonly Artifact[]) {
    this.place = place;
    this.release = release;
    this.binding = binding;
    this.root = mkdtempSync(join(place.state, 'transport-'));
    this.ready = this.start(seed);
    this.ready.catch(() => {});
  }

  get url() { return this.place.url; }

  private async start(seed: Seed) {
    await run(this.place.hirsel, ['dev', 'restore', 'empty', this.place.board]);
    const b = this.binding;
    const client = await Client.open({url: this.url, storage: new MemoryStorage(), wants: b.wants, kinds: b.kinds,
      stubs: b.stubs, identity: b.identity, credential: () => this.credential(OWNER),
      socket: (url, protocols) => this.plain(url, protocols)});
    for (const [command, args] of seeding(seed)) {
      const name: CommandName = COMMANDS[command];
      const outcome = await client.call(b.wants[b.names.indexOf(name)]!, b.args(name, args), bytes => bytes);
      const refused = outcome.tag !== 'Returned' ? outcome.tag : b.refusal(name, outcome.value);
      if (refused !== undefined) throw new Error(`SeedRefused ${command} ${refused}`);
    }
    const effects = client.subscribe(b.wants[SLOTS.effects.index]!, b.args('board_effects', undefined), b.query('effects'));
    this.owner = {client, effects, seeded: 0};
    await this.quiet();
    this.owner.seeded = this.rows().length;
  }

  // The owner's connection: no relay, but its frames count as traffic for `quiet`.
  private plain(url: string, protocols: string[]): Socket {
    const ws = new WebSocket(url, protocols);
    ws.binaryType = 'arraybuffer';
    const socket: Socket = {binaryType: '', onopen: null, onmessage: null, onclose: null, onerror: null,
      send: data => { this.touch(); ws.send(data); }, close: () => ws.close()};
    ws.onopen = () => socket.onopen?.();
    ws.onerror = () => {};
    ws.onclose = event => socket.onclose?.({code: event.code});
    ws.onmessage = event => { this.touch(); socket.onmessage?.({data: new Uint8Array(event.data as ArrayBuffer)}); };
    return socket;
  }

  private rows(): {caller: Caller; entry: string; op: bigint}[] {
    const state = this.owner && subscriptionReader(this.owner.effects)?.state as Sub | undefined;
    const entries = state?.image?.slots.get('effects')?.entries;
    if (!entries) return [];
    return [...entries].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0)
      .map(([, row]) => row.decoded as {caller: Caller; entry: string; op: bigint});
  }

  async install(name: string, caller: string): Promise<Installation> {
    await this.ready;
    return RealInstallation.install(this, name, caller);
  }

  async effects(): Promise<readonly PlaceEffect[]> {
    await this.ready;
    await this.quiet();
    const seen = new Map<string, number>();
    return this.rows().slice(this.owner!.seeded).map(({caller, entry, op}) => {
      const who = nameOf(caller), pair = `${who}\u0000${entry}`, k = seen.get(pair) ?? 0;
      seen.set(pair, k + 1);
      const label = this.ledger.filter(s => s.caller === who && s.entry === entry && !s.refused)[k]?.label ?? `${who.toLowerCase()}?`;
      return {intent: label, op: entry === 'increment' ? Number(op) : entry};
    });
  }

  storage(id: string): NodeStorage {
    let dir = this.dirs.get(id);
    if (!dir) this.dirs.set(id, dir = mkdtempSync(join(this.root, `${id}-`)));
    return new NodeStorage(dir, {codeBytesMax: 1 << 20});
  }

  credential(caller: string): Promise<Uint8Array> {
    let token = this.tokens.get(caller);
    if (!token) {
      token = run(this.place.hirsel, ['dev', 'token', this.place.board, '--subject', caller, '--lifetime', '3600'])
        .then(({stdout}) => utf8.encode(stdout.trim()));
      this.tokens.set(caller, token);
    }
    return token;
  }

  connect(install: RealInstallation, caller: string, protocols: string[]): Wire {
    const relay = new Relay(this, install, caller, protocols);
    this.relays.add(relay);
    return relay;
  }

  forget(relay: Relay) { this.relays.delete(relay); }
  adopt(install: RealInstallation) { this.installs.add(install); }
  drop(install: RealInstallation) { this.installs.delete(install); }
  touch() { this.last = Date.now(); }

  /** The first transmission of each call, in the order the relays saw them. */
  sent(caller: string, entry: string, label: string): Sent {
    const known = this.ledger.find(s => s.label === label && s.caller === caller);
    if (known) return known;
    const sent: Sent = {caller, entry, label};
    this.ledger.push(sent);
    return sent;
  }

  async quiet() {
    const limit = Date.now() + QUIET_LIMIT_MS;
    while (Date.now() < limit) {
      await sleep(25);
      if ([...this.relays].some(r => r.waiting) || [...this.installs].some(i => i.connecting)) continue;
      if (Date.now() - this.last >= QUIET_MS) return;
    }
  }

  async close() {
    await this.ready.catch(() => {});
    for (const install of [...this.installs]) await install.stop();
    await this.owner?.client.close();
    rmSync(this.root, {recursive: true, force: true});
  }
}
