// The in-process Place shared by every board transport: the same pure rules as `board.hirsel`, its
// entry descriptors, key encoding and query answers. `synthetic.ts` serves it to a modelled kernel;
// `real-client.ts` serves it over encoded hirsel.16 frames to the real TypeScript client.
import type {Coverage, EntryDescriptor, LocalCodec, QueryDescriptor} from '../../client/local.js';
import {bump, move, rename, type Bump, type Card, type Comment, type Decision, type Grant, type Membership,
  type Move, type Notice, type Placed, type Posted, type Project, type Rename, type Tally, type Window} from './board.ts';
import type {PlaceEffect} from './transport.ts';


export const LAST = (1n << 64n) - 1n;
export const u64 = (n: unknown) => {
  if (typeof n !== 'bigint' || n < 0n || n > LAST) throw new TypeError('ExpectedU64');
  const out = new Uint8Array(8);
  new DataView(out.buffer).setBigUint64(0, n);
  return out;
};
const join = (...parts: Uint8Array[]) => Uint8Array.from(parts.flatMap(p => [...p]));
export const hex = (bytes: Uint8Array) => Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
export const tuple = (key: unknown, n: number) => {
  if (!Array.isArray(key) || key.length !== n) throw new TypeError(`ExpectedKey${n}`);
  return join(...key.map(u64));
};
export function encodeKey(slot: string, key: unknown): Uint8Array {
  if (slot === 'cards') return tuple(key, 2);
  if (slot === 'comments') return tuple(key, 3);
  if (slot === 'tallies') return u64(key);
  throw new TypeError(`UnknownSlot ${slot}`);
}
export const codec: LocalCodec = {
  key: encodeKey,
  row(slot, key, row) {
    const own = slot === 'tallies' ? u64((row as Tally).counter) : slot === 'cards' ? (row as Card).card : undefined;
    if (typeof row !== 'object' || row === null) throw new TypeError(`BadRow ${slot}`);
    if (slot === 'cards' && hex(key.subarray(8)) !== hex(u64(own))) throw new TypeError('RowKeyMismatch cards');
    if (slot === 'tallies' && hex(key) !== hex(own as Uint8Array)) throw new TypeError('RowKeyMismatch tallies');
    return Object.freeze({...row});
  },
};

const recovered = {tag: 'Some', value: {tag: 'Recovered'}} as const;
// Only a stored (transact) entry carries a recovery class; a query carries none.
const want = (n: number, kind: EntryDescriptor['kind'], unrecovered = false): EntryDescriptor['want'] =>
  ({identity: Uint8Array.of(0xb0, n), args_fp: BigInt(n), result_fp: 1n,
    recovery: kind !== 'transact' ? {tag: 'None'} : unrecovered ? {tag: 'Some', value: {tag: 'Unrecovered'}} : recovered});
const entry = (name: string, n: number, kind: EntryDescriptor['kind'], unrecovered = false) =>
  Object.freeze({key: `board/${name}`, kind, want: want(n, kind, unrecovered)});
export const ENTRIES = Object.freeze({
  board_window: entry('board_window', 1, 'query'), board_all: entry('board_all', 2, 'query'),
  board_tally: entry('board_tally', 3, 'query'), move_card: entry('move_card', 4, 'transact'),
  rename_card: entry('rename_card', 5, 'transact'), increment: entry('increment', 6, 'transact'),
  send_once: entry('send_once', 7, 'transact', true), set_member: entry('set_member', 8, 'transact'),
  claim: entry('claim', 9, 'transact'), add_card: entry('add_card', 10, 'transact'),
  add_comment: entry('add_comment', 11, 'transact'),
});
export type CommandName = Exclude<keyof typeof ENTRIES, 'board_window' | 'board_all' | 'board_tally'>;
export const COMMANDS = {claim: 'claim', setMember: 'set_member', addCard: 'add_card', addComment: 'add_comment',
  increment: 'increment'} as const;

export type Query = {readonly kind: 'window'; readonly args: Window} | {readonly kind: 'all'; readonly args: Project}
  | {readonly kind: 'tally'; readonly args: bigint};
export interface Answer {
  readonly denied: boolean;
  readonly image: ReadonlyMap<string, ReadonlyMap<string, unknown>>;
  readonly coverage: Readonly<Record<string, Coverage>>;
  readonly print: string;
}
export type Outcome = {readonly ok: true; readonly value: unknown} | {readonly ok: false; readonly reason: string};
export const print = (v: unknown) => JSON.stringify(v, (_, x) => typeof x === 'bigint' ? `${x}n` : x instanceof Uint8Array ? hex(x) : x);

export class Place {
  readonly cards = new Map<string, Card>();
  readonly comments = new Map<string, Comment>();
  readonly tallies = new Map<string, Tally>();
  readonly roster = new Map<string, Grant>();
  readonly notices = new Map<bigint, Notice>();
  readonly effects: PlaceEffect[] = [];
  readonly decided = new Map<string, bigint>();
  readonly allocated = new Map<string, bigint>();
  owner: string | undefined;

  canRead(caller: string) { return this.roster.get(caller)?.read === true; }
  canWrite(caller: string) { return this.canRead(caller) && this.roster.get(caller)?.write === true; }

  answer(caller: string, q: Query): Answer {
    if (!this.canRead(caller)) return {denied: true, image: new Map(), coverage: {}, print: 'denied'};
    const select = <T>(rows: ReadonlyMap<string, T>, lo: Uint8Array, hi: Uint8Array, inclusive: boolean) =>
      new Map([...rows].filter(([k]) => k >= hex(lo) && (inclusive ? k <= hex(hi) : k < hex(hi))));
    let image: Map<string, ReadonlyMap<string, unknown>>, coverage: Record<string, Coverage>;
    if (q.kind === 'tally') {
      const k = u64(q.args);
      image = new Map([['tallies', select(this.tallies, k, k, true)]]);
      coverage = {tallies: {tag: 'Covered', spans: [{lo: {tag: 'Included', key: k}, hi: {tag: 'Included', key: k}}]}};
    } else {
      const p = q.args.project;
      const [lo, hi, inclusive] = q.kind === 'window'
        ? [tuple([p, q.args.low], 2), tuple([p, q.args.high], 2), false]
        : [tuple([p, 0n], 2), tuple([p, LAST], 2), true];
      image = new Map<string, ReadonlyMap<string, unknown>>([['cards', select(this.cards, lo, hi, inclusive)],
        ['comments', select(this.comments, tuple([p, 0n, 0n], 3), tuple([p, LAST, LAST], 3), true)]]);
      coverage = {cards: {tag: 'Covered', spans: [{lo: {tag: 'Included', key: lo},
        hi: {tag: inclusive ? 'Included' : 'Excluded', key: hi}}]}};
    }
    return {denied: false, image, coverage, print: print([[...image].map(([s, m]) => [s, [...m]]), coverage])};
  }

  execute(caller: string, queue: string, name: CommandName, args: unknown, intent: string): {position: bigint; outcome: Outcome} {
    const position = (this.allocated.get(queue) ?? 0n) + 1n;
    this.allocated.set(queue, position);
    const outcome = this.run(caller, name, args, intent);
    this.decided.set(queue, position);
    return {position, outcome};
  }

  private run(caller: string, name: CommandName, args: unknown, intent: string): Outcome {
    if (name === 'claim') {
      if (this.owner !== undefined) return {ok: false, reason: 'Unauthorized'};
      this.owner = caller;
      this.roster.set(caller, {read: true, write: true});
      this.effects.push({intent, op: name});
      return {ok: true, value: (args as Project).project};
    }
    if (!this.canWrite(caller)) return {ok: false, reason: 'Unauthorized'};
    const decide = <R>(d: Decision<R>, write: (r: R) => void, op: number | string): Outcome => {
      if (d.tag === 'Error') return {ok: false, reason: d.reason.tag};
      write(d.value);
      this.effects.push({intent, op});
      return {ok: true, value: d.value};
    };
    if (name === 'move_card' || name === 'rename_card') {
      const edit = args as Move & Rename;
      const k = hex(encodeKey('cards', [edit.project, edit.card]));
      const card = this.cards.get(k);
      if (!card) return {ok: false, reason: 'Missing'};
      return decide(name === 'move_card' ? move(card, edit) : rename(card, edit), c => this.cards.set(k, c), name);
    }
    if (name === 'add_card' || name === 'add_comment') {
      const placed = args as Placed & Posted;
      const [rows, k, row] = name === 'add_card'
        ? [this.cards, hex(encodeKey('cards', [placed.project, placed.card.card])), placed.card] as const
        : [this.comments, hex(encodeKey('comments', [placed.project, placed.comment.card, placed.n])), placed.comment] as const;
      const found = rows.get(k);
      if (found) return {ok: false, reason: 'Conflict'};
      (rows as Map<string, unknown>).set(k, Object.freeze({...row}));
      this.effects.push({intent, op: name});
      return {ok: true, value: row};
    }
    if (name === 'increment') {
      const b = args as Bump;
      const k = hex(u64(b.counter));
      return decide(bump(this.tallies.get(k) ?? {counter: b.counter, value: 0n}, b), t => this.tallies.set(k, t), Number(b.by));
    }
    if (name === 'send_once') {
      const n = args as Notice;
      return decide({tag: 'Ok', value: n.id}, () => this.notices.set(n.id, n), name);
    }
    const m = args as Membership;
    return decide({tag: 'Ok', value: undefined}, () => this.roster.set(m.member, m.grant), name);
  }
}


export const BOARD_SLOTS = Object.freeze([Object.freeze({name: 'cards', kind: 'table', disclosed: true}),
  Object.freeze({name: 'comments', kind: 'table', disclosed: false})] as const);
// `board.hirsel` declares no retention, so its generated entries are `Cached`; the board's own views ask
// for a pin, so these descriptors declare them Pinnable, as they declare which slots disclose a bound.
const PINNABLE = Object.freeze({tag: 'Pinnable', maxBytes: 1n << 20n} as const);
export const QUERIES: Record<Query['kind'], QueryDescriptor> = {
  window: {want: ENTRIES.board_window.want, slots: BOARD_SLOTS, retention: PINNABLE},
  all: {want: ENTRIES.board_all.want, slots: BOARD_SLOTS, retention: PINNABLE},
  tally: {want: ENTRIES.board_tally.want, slots: [Object.freeze({name: 'tallies', kind: 'table', disclosed: true})]},
};
