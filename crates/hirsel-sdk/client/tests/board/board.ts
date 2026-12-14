// Small board application: its public shapes, the pure rules shared with the Place
// (`board.hirsel` `move`, `rename` and `increment`), the selectors the UI runs, and the rule list
// a local view binds. Nothing here knows which transport serves the view.
import {all, replace, type Command, type Input, type Scope, type Viewable} from '../../client/local.js';

export type Card = Readonly<{card: bigint; column: string; title: string; revision: bigint}>;
export type Comment = Readonly<{card: bigint; body: string}>;
export type Placed = Readonly<{project: bigint; card: Card}>;
export type Posted = Readonly<{project: bigint; n: bigint; comment: Comment}>;
export type Tally = Readonly<{counter: bigint; value: bigint}>;
export type Move = Readonly<{project: bigint; card: bigint; column: string; expected: bigint}>;
export type Rename = Readonly<{project: bigint; card: bigint; title: string; expected: bigint}>;
export type Bump = Readonly<{counter: bigint; by: bigint}>;
export type Notice = Readonly<{id: bigint; to: string}>;
export type Grant = Readonly<{read: boolean; write: boolean}>;
export type Membership = Readonly<{member: string; grant: Grant}>;
export type Window = Readonly<{project: bigint; low: bigint; high: bigint}>;
export type Project = Readonly<{project: bigint}>;
export type Refusal =
  | {readonly tag: 'Missing' | 'Unauthorized' | 'Unavailable'}
  | {readonly tag: 'Conflict'; readonly revision: bigint};
export type Decision<R> = {readonly tag: 'Ok'; readonly value: R} | {readonly tag: 'Error'; readonly reason: Refusal};
export type CardKey = readonly [bigint, bigint];
export type CommentKey = readonly [bigint, bigint, bigint];

// The local view shapes the Compiler generates for `board_window`, `board_all` and `board_tally`
// (`ts_local.rs` `Shape{i}`): `cards` discloses its public interval, `comments` does not.
type BoardSlots = {
  readonly cards: {readonly row: Card; readonly key: CardKey; readonly kind: 'table'; readonly disclosed: true};
  readonly comments: {readonly row: Comment; readonly key: CommentKey; readonly kind: 'table'; readonly disclosed: false};
};
// A window's scope is also a board scope (its args extend `Project`), so one selector serves both.
export type WindowQuery = {readonly args: Window; readonly slots: BoardSlots};
export type BoardQuery = {readonly args: Project; readonly slots: BoardSlots};
export type TallyQuery = {readonly args: bigint; readonly slots: {
  readonly tallies: {readonly row: Tally; readonly key: bigint; readonly kind: 'table'; readonly disclosed: true}}};

// The board's entries as a transport hands them out: a camelCase facade over the generated
// `api.subscribeDecoded` / `api.call` accessors (shapes not yet checked against `hirsel sdk ts` output).
export interface BoardApi {
  readonly boardWindow: (args: Window) => Viewable<WindowQuery>;
  readonly boardAll: (args: Project) => Viewable<BoardQuery>;
  readonly boardTally: (counter: bigint) => Viewable<TallyQuery>;
  readonly moveCard: Command<Move>;
  readonly renameCard: Command<Rename>;
  readonly increment: Command<Bump>;
  readonly sendOnce: Command<Notice>;
  readonly setMember: Command<Membership>;
  readonly claim: Command<Project>;
  readonly addCard: Command<Placed>;
  readonly addComment: Command<Posted>;
}

/** The shared pure move rule: the card moves only at the expected revision. */
export function move(card: Card, edit: Move): Decision<Card> {
  if (card.revision !== edit.expected) return {tag: 'Error', reason: {tag: 'Conflict', revision: card.revision}};
  return {tag: 'Ok', value: {card: card.card, column: edit.column, title: card.title, revision: card.revision + 1n}};
}

/** The shared pure rename rule, with the same expected-revision check. */
export function rename(card: Card, edit: Rename): Decision<Card> {
  if (card.revision !== edit.expected) return {tag: 'Error', reason: {tag: 'Conflict', revision: card.revision}};
  return {tag: 'Ok', value: {card: card.card, column: card.column, title: edit.title, revision: card.revision + 1n}};
}

/** Not idempotent: every decided call adds `by` again. */
export function bump(tally: Tally, edit: Bump): Decision<Tally> {
  return {tag: 'Ok', value: {counter: tally.counter, value: tally.value + edit.by}};
}

export const boardRules = (api: BoardApi) => [
  replace(api.moveCard, 'cards', m => [m.project, m.card] as const, move),
  replace(api.renameCard, 'cards', m => [m.project, m.card] as const, rename),
];
export const tallyRules = (api: BoardApi) => [replace(api.increment, 'tallies', b => b.counter, bump)];

export type Filter = Readonly<{column: string; text: string}>;
const ids = (cards: readonly Card[]) => cards.map(c => c.card);

export const cardAt = (s: Scope<BoardQuery>, id: bigint): Input<Card | undefined> =>
  s.point('cards', [s.args.project, id]);
export const cardIds = (s: Scope<BoardQuery>, _: undefined): Input<readonly bigint[]> =>
  s.rows('cards').map(ids);
/** Card ids in `[lo, hi)` of the board's project. */
export const idsBetween = (s: Scope<BoardQuery>, [lo, hi]: readonly [bigint, bigint]): Input<readonly bigint[]> =>
  s.range('cards', {tag: 'Included', key: [s.args.project, lo]}, {tag: 'Excluded', key: [s.args.project, hi]}).map(ids);
export const cardsFor = (s: Scope<BoardQuery>, q: Filter): Input<readonly Card[]> =>
  s.rows('cards').map(cards => cards.filter(c => c.column === q.column && c.title.includes(q.text)));
export const search = (s: Scope<BoardQuery>, q: Filter): Input<readonly bigint[]> =>
  cardsFor(s, q).map(ids);
export const countByColumn = (s: Scope<BoardQuery>, _: undefined): Input<Readonly<Record<string, number>>> =>
  s.rows('cards').map(cards => {
    const out: Record<string, number> = {};
    for (const c of [...cards].sort((a, b) => a.column < b.column ? -1 : a.column > b.column ? 1 : 0)) {
      out[c.column] = (out[c.column] ?? 0) + 1;
    }
    return out;
  });
/** Comments per card for the cards in one column: a join over the two slots of one image. */
export const commentsIn = (s: Scope<BoardQuery>, column: string): Input<Readonly<Record<string, number>>> =>
  all(s.rows('cards'), s.rows('comments')).map(([cards, comments]) => {
    const inColumn = new Set(cards.filter(c => c.column === column).map(c => c.card));
    const out: Record<string, number> = {};
    for (const c of comments) if (inColumn.has(c.card)) out[`${c.card}`] = (out[`${c.card}`] ?? 0) + 1;
    return out;
  });
/** The returned comments, which can be read but not asked about beyond themselves. */
export const commentBodies = (s: Scope<BoardQuery>, _: undefined): Input<readonly string[]> =>
  s.rows('comments').map(rows => rows.map(c => c.body));
export const tallyValue = (s: Scope<TallyQuery>, counter: bigint): Input<bigint | undefined> =>
  s.point('tallies', counter).map(t => t?.value);
