// Board laws run through the `BoardTransport` seam.
// Every expected value is derived by hand from the board's rules, never read back from the code under
// test. With `BOARD_OBSERVED=<path>` the run also writes observation records tagged with the transport
// that produced them.
//
// The two mutant controls and the laws marked synthetic use the modelled kernel.
import assert from 'node:assert/strict';
import {mkdtempSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {after, afterEach, test} from 'node:test';
import {isDeepStrictEqual} from 'node:util';
import {local, rule, type Answer, type Coverage, type Mode, type Scope} from '../../client/local.js';
import {boardRules, cardAt, cardIds, commentBodies, commentsIn, countByColumn, idsBetween, search, tallyRules, tallyValue,
  type BoardQuery, type Card, type Move, type Rename, type WindowQuery} from './board.ts';
import {Hirsel16, served} from './hirsel16.ts';
import {Loopback, artifact, type RealInstallation} from './real-client.ts';
import {Synthetic, type Mutants} from './synthetic.ts';
import type {BoardTransport, Installation, Seed} from './transport.ts';

type Open = (s: Seed, mutants?: Mutants) => BoardTransport;
const opened: BoardTransport[] = [];
const track = (t: BoardTransport) => (opened.push(t), t);
// With `BOARD_PLACE` set (`produce.py`), `real` is a served `board.hirsel` Place; otherwise the in-process one.
const place = served();
const hirsel16 = place && await Hirsel16.load(place);
const real: Open = hirsel16 ? s => track(hirsel16(s)) : s => track(new Loopback(s));
const synthetic: Open = (s, mutants) => track(new Synthetic(s, mutants));
// The real client on crash-durable storage that boots a verified release: the Place's own source.
const roots: string[] = [];
const release = [await artifact('place.ts', readFileSync(new URL('./place.ts', import.meta.url)))];
const durable: Open = hirsel16 ? real : s => {
  const root = mkdtempSync(join(tmpdir(), 'board-kept-'));
  roots.push(root);
  return track(new Loopback(s, {root, release}));
};
after(() => { for (const root of roots.splice(0)) rmSync(root, {recursive: true, force: true}); });
afterEach(async () => { for (const t of opened.splice(0)) await t.close(); });
const settled = (...is: Installation[]) => Promise.all(is.map(i => i.settle())).then(() => {});

const P = 7n;
const RW = {read: true, write: true};
const card = (id: bigint, column: string, title: string): Card => ({card: id, column, title, revision: 1n});
const BOARD0 = [card(41n, 'todo', 'Spec'), card(42n, 'todo', 'Wire'), card(43n, 'doing', 'Ship'), card(44n, 'done', 'Docs')];
const COMMENTS0 = [[42n, 1n, 'ok'], [42n, 2n, 'later'], [43n, 1n, 'go']] as const;
const seed = (cards: readonly Card[] = BOARD0): Seed =>
  ({project: P, cards, comments: COMMENTS0, tallies: [{counter: 1n, value: 4n}], roster: {A: RW, B: RW, X: RW, Y: RW, R: {read: true, write: false}}});

type Op = readonly ['move' | 'rename', number, string, number];
const MOVE42: Op = ['move', 42, 'doing', 1];
const allCards = (s: Scope<BoardQuery>, _: undefined) => s.rows('cards');
const jrows = (cards: readonly Card[]) =>
  Object.fromEntries(cards.map(c => [`${c.card}`, [c.column, c.title, Number(c.revision)]]));
// Outcomes are read from `failures()` and the outbox, never from the call's promise, which a real kernel may reject.
function quiet<P extends Promise<unknown>>(call: P): P {
  call.catch(() => {});
  return call;
}
function submit(i: Installation, [kind, id, text, rev]: Op) {
  const base = {project: P, card: BigInt(id), expected: BigInt(rev)};
  return quiet(kind === 'move' ? i.api.moveCard({...base, column: text}) : i.api.renameCard({...base, title: text}));
}
function opOf(args: unknown): Op {
  const edit = args as Move | Rename;
  return 'column' in edit ? ['move', Number(edit.card), edit.column, Number(edit.expected)]
    : ['rename', Number(edit.card), edit.title, Number(edit.expected)];
}
function ready<T, M extends Mode>(answer: Answer<T, M>): T {
  if (answer.tag !== 'Ready') assert.fail(`expected Ready, got ${JSON.stringify(answer, (_, v) => typeof v === 'bigint' ? `${v}` : v)}`);
  return answer.observation.value;
}
async function idle(i: Installation, outbox = 0) {
  assert.deepEqual(await i.resources(), {subscriptions: 0, interests: 0, observers: 0, leases: 0, stagedBytes: 0, outbox});
}

const observed: object[] = [];
function emit(net: BoardTransport, id: string, area: string, facts: object, logs?: object) {
  observed.push({case: id, area, executed: true, source: net.source, facts, ...(logs && {logs})});
}
after(() => {
  const path = process.env.BOARD_OBSERVED;
  if (path) writeFileSync(path, observed.map(o => JSON.stringify(o)).join('\n') + '\n');
});

// --- 1. Bounded board -------------------------------------------------------------------------------------

const K = (c: number) => [7, c];
const WINDOW_SEED = [card(12n, 'todo', 'Lex'), card(14n, 'todo', 'Parse'), card(19n, 'doing', 'Check'), ...BOARD0];
// Bounded-window point and range queries evaluated by hand against WINDOW_SEED.
const AU_EXPECTED: Record<string, unknown> = {
  AU01: {known: K(12)}, AU02: {known: null}, AU03: {needs: true}, AU04: {needs: true}, AU05: {needs: true},
  AU06: {known: null}, AU07: {known: [K(12), K(14), K(19)]}, AU08: {needs: true}, AU09: {known: [K(19)]},
  AU10: {known: []}, AU20: {known: null},
};
function au<T>(answer: Answer<T>, known: (value: T) => unknown) {
  if (answer.tag === 'NeedsData') return {needs: true};
  return {known: known(ready(answer))};
}
const decode = (key: Uint8Array) => {
  const view = new DataView(key.buffer, key.byteOffset, key.byteLength);
  return [Number(view.getBigUint64(0)), Number(view.getBigUint64(8))];
};
const spans = (coverage: Coverage | undefined) => coverage?.tag !== 'Covered' ? 'opaque'
  : {spans: coverage.spans.map(({lo, hi}) => [lo, hi].map(b => b.tag === 'Unbounded' ? null : decode(b.key)))};

async function bounded(open: Open, mutants?: Mutants) {
  const net = open(seed(WINDOW_SEED), mutants);
  const a = await net.install('A', 'A');
  const ha = a.api.boardWindow({project: P, low: 10n, high: 20n});
  const hb = a.api.boardWindow({project: P, low: 10n, high: 30n});
  const hf = a.api.boardAll({project: P});
  const [wa, wb, full] = [local(ha, boardRules(a.api)), local(hb, boardRules(a.api)), local(hf, boardRules(a.api))];
  await settled(a);
  const point = (answer: Answer<Card | undefined>) => au(answer, c => c ? K(Number(c.card)) : null);
  const range = (answer: Answer<readonly bigint[]>) => au(answer, ids => ids.map(id => K(Number(id))));
  const answers = {
    AU01: point(wa.read(cardAt, 12n)), AU02: point(wa.read(cardAt, 15n)), AU03: point(wa.read(cardAt, 25n)),
    AU04: point(wa.read(cardAt, 20n)), AU05: point(wa.read(cardAt, 9n)), AU06: point(wb.read(cardAt, 25n)),
    AU07: range(wa.read(idsBetween, [10n, 20n])), AU08: range(wa.read(idsBetween, [15n, 25n])),
    AU09: range(wb.read(idsBetween, [15n, 25n])), AU10: range(wa.read(idsBetween, [30n, 30n])),
    AU20: point(full.read(cardAt, 99n)),
  };
  return {net, a, ha, hb, wa, wb, full, answers};
}

// The Place sends row keys and cover bounds as data-tree keys, with the table id leading both, so a
// covered absence and a covered range are known only when the client reads the cover in the same key
// space as the rows.
test('[hirsel.16] bounded board: present, Known(None), NeedsData, opaque comments, different bounds over identical rows', async () => {
  const {net, a, ha, hb, wa, wb, full, answers} = await bounded(real);
  assert.deepEqual(answers, AU_EXPECTED);
  const miss = wa.read(cardAt, 25n);
  assert.equal(miss.tag, 'NeedsData');
  assert.equal(miss.tag === 'NeedsData' && miss.slot, 'cards');

  // Comments are returned but carry no public interval: the rows can be read, nothing can be asked of them.
  assert.deepEqual(ready(full.read(commentBodies, undefined)), ['ok', 'later', 'go']);
  assert.deepEqual(ready(full.read(commentsIn, 'todo')), {42: 2});
  // @ts-expect-error a point read of an undisclosed slot is not part of the generated shape.
  assert.throws(() => full.read((s: Scope<BoardQuery>, _: undefined) => s.point('comments', [P, 42n, 1n]), undefined),
    /SlotNotDisclosed comments/);

  const [ca, cb] = [a.coverage(ha), a.coverage(hb)];
  const facts = {cover_a: spans(ca?.cards), cover_b: spans(cb?.cards),
    rows_equal: isDeepStrictEqual(ready(wa.read(cardIds, undefined)), ready(wb.read(cardIds, undefined))),
    private_endpoints_emitted: [ca, cb].flatMap(c => c?.comments?.tag === 'Covered' ? c.comments.spans : []).length};
  assert.deepEqual(facts, {cover_a: {spans: [[K(10), K(20)]]}, cover_b: {spans: [[K(10), K(30)]]}, rows_equal: true,
    private_endpoints_emitted: 0});
  assert.equal(ca?.cards.tag === 'Covered' && ca.cards.spans[0].hi.tag, 'Excluded');

  for (const [id, answer] of Object.entries(answers)) emit(net, id, 'absent_vs_uncovered', {answer});
  emit(net, 'AU24', 'absent_vs_uncovered', facts);
  for (const v of [wa, wb, full]) v.close();
  await settled(a);
  await idle(a);
});

test('[synthetic] a kernel that answers from returned rows alone fails the bounded board', async () => {
  const {answers} = await bounded(synthetic, {rowsOnly: true});
  assert.deepEqual(answers.AU03, {known: null});
  assert.notDeepEqual(answers, AU_EXPECTED);
});

// --- 2. Saved and offline view ----------------------------------------------------------------------------

async function savedView(open: Open) {
  const net = open(seed());
  let a = await net.install('A', 'A');
  const live = local(a.api.boardAll({project: P}), boardRules(a.api));
  await settled(a);
  const pin = await live.pin();
  assert.equal(pin.tag, 'Ready');
  live.close();
  a.phase('after_restart');
  a = await a.restart();
  const saved = local(a.api.boardAll({project: P}), boardRules(a.api));
  await settled(a);
  const found = saved.read(search, {column: 'todo', text: 'i'});
  assert.equal(found.tag === 'Ready' && found.observation.basis.freshness, 'saved');
  assert.deepEqual(ready(found), [42n]);
  assert.deepEqual(ready(saved.read(commentsIn, 'todo')), {42: 2});
  assert.deepEqual(ready(saved.read(countByColumn, undefined)), {doing: 1, done: 1, todo: 2});

  a.phase('draft');
  const draftA = saved.read(countByColumn, undefined, {with: [[a.api.moveCard, {project: P, card: 42n, column: 'doing', expected: 1n}]]});
  const draftB = saved.read(countByColumn, undefined, {with: [[a.api.moveCard, {project: P, card: 41n, column: 'done', expected: 1n}]]});
  assert.equal(draftA.tag === 'Ready' && draftA.observation.mode, 'scenario');
  const facts = {draft_a_counts: ready(draftA), draft_b_counts: ready(draftB), draft_mode: draftA.tag === 'Ready' && draftA.observation.mode,
    original_counts_after_drafts: ready(saved.committed(countByColumn, undefined))};
  assert.deepEqual(facts, {draft_a_counts: {doing: 2, done: 1, todo: 1}, draft_b_counts: {doing: 1, done: 2, todo: 1},
    draft_mode: 'scenario', original_counts_after_drafts: {doing: 1, done: 1, todo: 2}});
  await settled(a);
  assert.deepEqual(a.outbox(), []);
  assert.deepEqual(await net.effects(), []);
  assert.equal(a.logs.connects.length, 0);
  assert.equal(a.logs.frames.filter(f => f.dir === 'out' && f.phase !== 'subscribe').length, 0);

  a.phase('reconnect');
  a.connect();
  await settled(a);
  a.phase('submit');
  submit(a, MOVE42);
  await settled(a);
  assert.equal(ready(saved.read(cardAt, 42n))?.column, 'doing');
  const logs = {frames: a.logs.frames, outbox_appends: a.logs.outbox_appends};
  assert.equal(logs.outbox_appends.filter(x => x.phase === 'submit').length, 1);
  assert.equal(logs.frames.filter(x => x.dir === 'out' && x.phase === 'submit').length, 1);
  assert.equal(logs.outbox_appends.filter(x => x.phase === 'draft').length, 0);
  emit(net, 'DS11', 'draft_vs_stored', facts, logs);
  saved.close();
  await (pin.tag === 'Ready' ? pin.unpin() : undefined);
  await settled(a);
  await idle(a);
}

test('[hirsel.16] saved view: unseen questions offline, two drafts that leave no trace, one real submission', () => savedView(durable));

// --- 3. A second installation edits; A recovers -----------------------------------------------------------

async function peer(bOps: readonly Op[], order: 'peer' | 'own') {
  const net = durable(seed());
  const a = await net.install('A', 'A'), b = await net.install('B', 'B');
  const av = local(a.api.boardAll({project: P}), boardRules(a.api));
  const bv = local(b.api.boardAll({project: P}), boardRules(b.api));
  await settled(a, b);
  let displayed, mode;
  if (order === 'own') {
    submit(a, MOVE42);
    await settled(a, b);
    bOps.forEach(o => submit(b, o));
    await settled(a, b);
  } else {
    const pin = await av.pin();
    assert.equal(pin.tag, 'Ready');
    a.disconnect();
    await settled(a);
    submit(a, MOVE42);
    await settled(a);
    const offline = av.read(allCards, undefined);
    assert.equal(offline.tag, 'Ready');
    mode = offline.observation.mode;
    assert.equal(offline.observation.basis.freshness, 'saved');
    assert.equal(mode, 'predicted');
    assert.deepEqual(jrows(offline.observation.value), {...B0, 42: ['doing', 'Wire', 2]});
    assert.deepEqual(jrows(ready(av.committed(allCards, undefined))), B0);
    assert.deepEqual(a.outbox().map(e => [e.state, opOf(e.args)]), [['stored', MOVE42]]);
    assert.equal(a.logs.sends.length, 0);
    assert.deepEqual(a.logs.outbox_appends.map(e => e.intent), ['a1']);
    bOps.forEach(o => submit(b, o));
    await settled(a, b);
    a.hold(true);
    a.connect();
    await settled(a);
    a.release('content');
    await settled(a);
    displayed = jrows(ready(av.read(allCards, undefined)));
    a.hold(false);
    await settled(a, b);
    assert.deepEqual(a.logs.sends.map(e => e.intent), ['a1']);
    await pin.unpin();
  }
  const result = {final_A: jrows(ready(av.read(allCards, undefined))), final_B: jrows(ready(bv.read(allCards, undefined))),
    refusals: a.failures().map(f => ['A', opOf(f.args), f.reason]), failures: a.failures(), outbox: a.outbox().length,
    displayed, mode};
  av.close();
  bv.close();
  await settled(a, b);
  await idle(a);
  await idle(b);
  return {net, ...result};
}

const B0 = jrows(BOARD0);
test('[hirsel.16] PR01: A moves offline while B renames and moves other cards; both orders converge', async () => {
  const bOps: Op[] = [['rename', 41, 'Spec v2', 1], ['move', 43, 'done', 1]];
  const peerFirst = await peer(bOps, 'peer'), ownFirst = await peer(bOps, 'own');
  const peerOnly = {...B0, 41: ['todo', 'Spec v2', 2], 43: ['done', 'Ship', 2]};
  const both = {...peerOnly, 42: ['doing', 'Wire', 2]};
  assert.deepEqual(ownFirst.final_B, both);
  assert.deepEqual(ownFirst.refusals, []);
  const facts = {final_A_order_peer_first: peerFirst.final_A, final_B_order_peer_first: peerFirst.final_B,
    refusals_order_peer_first: peerFirst.refusals, final_A_order_own_first: ownFirst.final_A,
    A_displayed_after_peer_complete: peerFirst.displayed, A_mode_before_decision: peerFirst.mode};
  assert.deepEqual(facts, {final_A_order_peer_first: both, final_B_order_peer_first: both, refusals_order_peer_first: [],
    final_A_order_own_first: both, A_displayed_after_peer_complete: both, A_mode_before_decision: 'predicted'});
  emit(peerFirst.net, 'PR01', 'peer_reconnect', facts);
});

test('[hirsel.16] PR02: B moves the same card first; A is refused and keeps its original arguments', async () => {
  const run = await peer([['move', 42, 'done', 1]], 'peer');
  const final = {...B0, 42: ['done', 'Wire', 2]};
  const facts = {final_A_order_peer_first: run.final_A, final_B_order_peer_first: run.final_B,
    refusals_order_peer_first: run.refusals, A_displayed_after_peer_complete: run.displayed,
    A_retained_failures: run.failures.map(f => ({intent: f.intent, args: opOf(f.args), reason: f.reason})),
    A_outbox_pending: run.outbox};
  assert.deepEqual(facts, {final_A_order_peer_first: final, final_B_order_peer_first: final,
    refusals_order_peer_first: [['A', MOVE42, 'Conflict']], A_displayed_after_peer_complete: final,
    A_retained_failures: [{intent: 'a1', args: MOVE42, reason: 'Conflict'}], A_outbox_pending: 0});
  emit(run.net, 'PR02', 'peer_reconnect', facts);
});

async function revoke(open: Open) {
  const net = open(seed());
  const x = await net.install('X', 'X');
  let y = await net.install('Y', 'Y');
  const xv = local(x.api.boardAll({project: P}), boardRules(x.api));
  const yv = local(y.api.boardAll({project: P}), boardRules(y.api));
  await settled(x, y);
  const pin = await yv.pin();
  assert.equal(pin.tag, 'Ready');
  let revoked = false, callbacks = 0;
  const stop = yv.watch(cardIds, undefined, answer => { if (revoked && answer.tag === 'Ready') callbacks++; });
  y.disconnect();
  submit(y, ['move', 44, 'todo', 1]);
  await settled(y);
  quiet(x.api.setMember({member: 'Y', grant: {read: false, write: true}}));
  await settled(x);
  revoked = true;
  y.connect();
  await settled(x, y);
  const after = yv.read(cardIds, undefined);
  const rowsVisible = after.tag === 'Ready' ? after.observation.value.length : 0;
  assert.deepEqual(after, {tag: 'Unavailable', reason: 'Revoked'});
  stop();
  yv.close();
  y = await y.restart();
  const reopened = local(y.api.boardAll({project: P}), boardRules(y.api));
  await settled(y);
  const facts = {Y_saved_pin: reopened.read(cardIds, undefined).tag === 'Unavailable' ? 'invalidated' : 'kept',
    Y_rows_visible: rowsVisible, Y_callbacks_after_revoke: callbacks,
    Y_unsent_retained: y.outbox().length + y.failures().filter(f => JSON.stringify(opOf(f.args)) === '["move",44,"todo",1]').length,
    Y_command_outcome: y.failures()[0]?.reason, Y_writes: (await net.effects()).filter(e => e.intent.startsWith('y')).length,
    X_rows: jrows(ready(xv.read(allCards, undefined)))};
  assert.deepEqual(facts, {Y_saved_pin: 'invalidated', Y_rows_visible: 0, Y_callbacks_after_revoke: 0, Y_unsent_retained: 1,
    Y_command_outcome: 'Unauthorized', Y_writes: 0, X_rows: B0});
  reopened.close();
  xv.close();
  await settled(x, y);
  await idle(x);
  await idle(y);
  emit(net, 'PR03', 'peer_reconnect', facts);
}

// A durable client can republish saved rows while reconnecting before it receives the denial.
test('[synthetic] PR03: X revokes Y\'s read through the roster; Y loses the rows and the pin, keeps its work', () => revoke(synthetic));

test('[hirsel.16] IS06: a read-only member pins the board, and every write it tries is refused Unauthorized', async () => {
  const net = durable(seed());
  const r = await net.install('R', 'R');
  const view = local(r.api.boardAll({project: P}), boardRules(r.api));
  await settled(r);
  assert.deepEqual(jrows(ready(view.read(allCards, undefined))), B0);
  const pin = await view.pin();
  assert.equal(pin.tag, 'Ready');
  submit(r, MOVE42);
  quiet(r.api.setMember({member: 'R', grant: RW}));
  await settled(r);
  const failures = r.failures();
  assert.deepEqual(failures.map(f => [f.intent, f.reason]), [['r1', 'Unauthorized'], ['r2', 'Unauthorized']]);
  assert.deepEqual(opOf(failures[0].args), MOVE42);
  assert.deepEqual(jrows(ready(view.read(allCards, undefined))), B0);
  const effects = await net.effects();
  assert.deepEqual(effects, []);
  view.close();
  await pin.unpin();
  await settled(r);
  await idle(r);
  emit(net, 'IS06', 'isolation', {read_only_pinned_move: failures[0].reason, read_only_pinned_writes: effects.length});
});

async function switchAccount(open: Open) {
  const net = open(seed());
  const a = await net.install('A', 'A');
  const av = local(a.api.boardAll({project: P}), boardRules(a.api));
  await settled(a);
  const pin = await av.pin();
  a.disconnect();
  submit(a, MOVE42);
  await settled(a);
  await a.switchAccount('Z');
  assert.equal(av.read(cardIds, undefined).tag, 'Ended');
  assert.deepEqual(a.outbox(), []);
  const offline = local(a.api.boardAll({project: P}), boardRules(a.api));
  await settled(a);
  assert.deepEqual(offline.read(cardIds, undefined), {tag: 'Unavailable', reason: 'Offline'});
  a.connect();
  await settled(a);
  assert.deepEqual(offline.read(cardIds, undefined), {tag: 'Unavailable', reason: 'Revoked'});
  assert.deepEqual(await net.effects(), []);
  offline.close();
  av.close();
  a.disconnect();
  await a.switchAccount('A');
  assert.deepEqual(a.outbox().map(e => opOf(e.args)), [MOVE42]);
  await (pin.tag === 'Ready' ? pin.unpin() : undefined);
}

// Without a new Welcome the previous account's handle has not ended.
test('[synthetic] switching account hides the previous account before any read, and switching back restores it', () => switchAccount(synthetic));

test('[hirsel.16] CR02: a stored move survives restart and stays with its caller across two Welcomes', async () => {
  const net = durable(seed());
  let a = await net.install('A', 'A');
  const b = await net.install('B', 'B');
  const live = local(a.api.boardAll({project: P}), boardRules(a.api));
  await settled(a, b);
  const pin = await live.pin();
  assert.equal(pin.tag, 'Ready');
  a.disconnect();
  await settled(a);
  submit(a, MOVE42);
  await settled(a);
  assert.equal(a.logs.sends.length, 0);
  assert.deepEqual(a.logs.outbox_appends.map(e => e.intent), ['a1']);
  live.close();
  a = await a.restart();
  const saved = local(a.api.boardAll({project: P}), boardRules(a.api));
  await settled(a);
  assert.deepEqual(a.outbox().map(e => [e.state, opOf(e.args)]), [['stored', MOVE42]]);
  const projected = saved.read(cardAt, 42n);
  assert.equal(projected.tag, 'Ready');
  assert.equal(projected.observation.basis.freshness, 'saved');
  const facts = {outbox_after_restart: a.outbox().length, committed_42_column: ready(saved.committed(cardAt, 42n))?.column,
    displayed_42_column: projected.observation.value?.column, mode: projected.observation.mode,
    resubmits_after_restart: a.logs.sends.length};
  assert.deepEqual(facts, {outbox_after_restart: 1, committed_42_column: 'todo', displayed_42_column: 'doing',
    mode: 'predicted', resubmits_after_restart: 0});
  assert.deepEqual(a.logs.connects, []);
  saved.close();

  submit(b, ['move', 42, 'done', 1]);
  quiet(b.api.setMember({member: 'R', grant: {read: false, write: false}}));
  await settled(b);
  await a.switchAccount('R');
  a.connect();
  await settled(a);
  const denied = local(a.api.boardAll({project: P}), boardRules(a.api));
  await settled(a);
  assert.deepEqual(denied.read(cardIds, undefined), {tag: 'Unavailable', reason: 'Revoked'});
  assert.deepEqual(a.outbox(), []);
  assert.equal(a.logs.sends.length, 0);
  denied.close();

  a.disconnect();
  await settled(a);
  await a.switchAccount('A');
  a.connect();
  await settled(a);
  const recovered = local(a.api.boardAll({project: P}), boardRules(a.api));
  await settled(a);
  assert.equal(ready(recovered.read(cardAt, 42n))?.column, 'done');
  assert.deepEqual(a.logs.sends.map(e => e.intent), ['a1']);
  assert.deepEqual(a.failures().map(f => [f.intent, opOf(f.args), f.reason]), [['a1', MOVE42, 'Conflict']]);
  assert.deepEqual(await net.effects(), [{intent: 'b1', op: 'move_card'}, {intent: 'b2', op: 'set_member'}]);
  recovered.close();
  await settled(a);
  await idle(a);
  await idle(b);
  emit(net, 'CR02', 'cold_restart', facts);
});

// --- 4. Delivery orders and the non-idempotent increment --------------------------------------------------

type Order = 'together' | 'fate' | 'content' | 'peer';
async function increments(open: Open, order: Order, mutants?: Mutants) {
  const net = open(seed(), mutants);
  const a = await net.install('A', 'A'), b = await net.install('B', 'B');
  const view = local(a.api.boardTally(1n), tallyRules(a.api));
  await settled(a, b);
  const value = () => ready(view.read(tallyValue, 1n));
  const trace = [value()];
  a.hold(true);
  if (order === 'peer') { quiet(b.api.increment({counter: 1n, by: 1n})); await settled(a, b); }
  quiet(a.api.increment({counter: 1n, by: 1n}));
  await settled(a, b);
  trace.push(value());
  if (order === 'together') a.release('all');
  else {
    a.release(order === 'peer' ? 'content' : order);
    await settled(a);
    trace.push(value());
    a.release('all');
  }
  await settled(a);
  trace.push(value());
  a.hold(false);
  await settled(a);
  const stamps = a.stamps();
  if (order !== 'peer') quiet(b.api.increment({counter: 1n, by: 1n}));
  await settled(a, b);
  const final = value();
  view.close();
  await settled(a);
  await idle(a);
  return {net, trace, final, effects: await net.effects(), sends: a.logs.sends, stamps};
}

test('[hirsel.16] both delivery orders, same-frame settlement, and a peer increment against our own', async () => {
  // hirsel.16 increment traces from 4: settled together, Fate before repair, content before Fate, peer first.
  assert.deepEqual((await increments(real, 'together')).trace, [4n, 5n, 5n]);
  const own = await increments(real, 'fate');
  assert.deepEqual(own.trace, [4n, 5n, 5n, 5n]);
  assert.deepEqual((await increments(real, 'content')).trace, [4n, 5n, 5n, 5n]);
  const peerFirst = await increments(real, 'peer');
  assert.deepEqual(peerFirst.trace, [4n, 5n, 6n, 6n]);
  // A peer's increment lands once on top of ours; ours is never counted twice.
  assert.equal(own.final, 6n);
  assert.equal(peerFirst.final, 6n);
  assert.deepEqual(own.sends.map(s => s.intent), ['a1']);
  const {stamps} = await increments(real, 'together');
  assert.ok(stamps.publisher > 0 && stamps.publisher <= stamps.decoder);
  const facts = {A_trace_own_first: own.trace.map(Number), A_trace_peer_first: peerFirst.trace.map(Number)};
  emit(own.net, 'PR04', 'peer_reconnect', facts, {place_effects: own.effects});
});

test('[synthetic] a kernel that retires a prediction on its Fate fails both split orders', async () => {
  const mutant = {retireOnFate: true};
  assert.deepEqual((await increments(synthetic, 'fate', mutant)).trace, [4n, 5n, 4n, 5n]);
  assert.deepEqual((await increments(synthetic, 'content', mutant)).trace, [4n, 5n, 6n, 5n]);
});

test('[hirsel.16] CX05: a send-once command whose reply is lost is reported LocallyUnknown and never repeated', async () => {
  const net = real(seed());
  let a = await net.install('A', 'A');
  a.phase('before_crash');
  a.dropReplies(true);
  quiet(a.api.sendOnce({id: 1n, to: 'ops'}));
  await settled(a);
  a = await a.restart();
  a.phase('after_restart');
  a.connect();
  await settled(a);
  const status = a.outbox().map(e => e.state === 'uncertain' ? 'LocallyUnknown' : e.state);
  assert.deepEqual(status, ['LocallyUnknown']);
  assert.equal(a.logs.sends.length, 1);
  const effects = await net.effects();
  assert.equal(effects.length, 1);
  emit(net, 'CX05', 'crash', {status: status[0]}, {place_effects: effects, sends: a.logs.sends});
});

// Loopback only: its Place counts the interests it serves, the oracle for one shared interest.
test('[hirsel.16] two handles on one query share one interest; closing a view releases only its own feed', async () => {
  const net = track(new Loopback(seed()));
  const a = await net.install('A', 'A') as RealInstallation, b = await net.install('B', 'B');
  const h1 = a.api.boardAll({project: P}), h2 = a.api.boardAll({project: P});
  const first = local(h1, boardRules(a.api)), second = local(h2, boardRules(a.api));
  await settled(a, b);
  assert.equal(a.serving, 1);
  assert.deepEqual(ready(first.read(cardIds, undefined)), [41n, 42n, 43n, 44n]);
  assert.deepEqual(ready(second.read(cardIds, undefined)), [41n, 42n, 43n, 44n]);

  first.close();
  submit(b, ['move', 41, 'doing', 1]);
  await settled(a, b);
  assert.equal(a.serving, 1);
  assert.equal(first.read(cardIds, undefined).tag, 'Ended');
  assert.equal(a.coverage(h1), undefined);
  assert.equal(ready(second.read(cardAt, 41n))?.column, 'doing');

  second.close();
  await settled(a);
  assert.equal(a.serving, 0);
  assert.equal(second.read(cardIds, undefined).tag, 'Ended');
  await idle(a);
});

// --- 5. Cleanup -------------------------------------------------------------------------------------------

async function cleanup(open: Open) {
  const net = open(seed());
  const a = await net.install('A', 'A'), b = await net.install('B', 'B');
  const h1 = a.api.boardAll({project: P}), h2 = a.api.boardAll({project: P});
  const first = local(h1, boardRules(a.api)), second = local(h2, boardRules(a.api));
  await settled(a, b);
  assert.equal((await a.resources()).interests, 1);
  assert.equal(a.logs.frames.filter(f => f.dir === 'out' && f.phase === 'subscribe').length, 1);
  let seen = 0;
  const stop = first.watch(cardIds, undefined, () => { seen++; });
  stop();
  const pin = await first.pin();
  assert.equal(pin.tag, 'Ready');
  assert.equal((await a.resources()).leases, 1);
  first.close();
  submit(b, ['move', 41, 'doing', 1]);
  await settled(a, b);
  // The second consumer still holds the shared interest and keeps receiving the board.
  assert.equal(first.read(cardIds, undefined).tag, 'Ended');
  assert.equal(a.coverage(h1), undefined);
  assert.equal((await a.resources()).interests, 1);
  const releasedEarly = ready(second.read(cardAt, 41n))?.column !== 'doing';
  assert.equal(releasedEarly, false);
  assert.equal(seen, 1);

  const outOfScope = rule(a.api.moveCard, (s: Scope<WindowQuery>, m: Move) => s.point('cards', [m.project, m.card]),
    (c, m) => c ? [{tag: 'Put', slot: 'cards', key: [m.project, 99n], row: {...c, card: 99n}}] as const : []);
  const window = local(a.api.boardWindow({project: P, low: 40n, high: 45n}), [outOfScope]);
  await settled(a);
  a.hold(true);
  const call = submit(a, ['move', 42, 'doing', 1]);
  await settled(a);
  const faulted = window.read(cardIds, undefined);
  assert.equal(faulted.tag, 'RuleFault');
  assert.match(String(faulted.tag === 'RuleFault' && faulted.cause), /EditOutOfScope cards/);
  const committed = window.committed(cardIds, undefined);
  assert.deepEqual(ready(committed), [41n, 42n, 43n, 44n]);
  assert.deepEqual(committed.tag === 'Ready' && committed.observation.pending, [call.intent]);
  assert.equal(a.outbox().length, 1);
  a.hold(false);
  window.close();
  await settled(a);

  a.disconnect();
  submit(a, ['move', 44, 'todo', 1]);
  second.close();
  await settled(a);
  assert.equal(second.read(cardIds, undefined).tag, 'Ended');
  assert.deepEqual(a.outbox().map(e => [e.state, opOf(e.args)]), [['stored', ['move', 44, 'todo', 1]]]);
  const leasesBeforeUnpin = (await a.resources()).leases;
  await pin.unpin();
  const left = await a.resources();
  await idle(a, 1);
  assert.equal(leasesBeforeUnpin, 1);
  emit(net, 'CO06', 'cost', {subscription_owners: left.subscriptions, leases: left.leases, staged_bytes: left.stagedBytes,
    outbox_entries: left.outbox, live_consumer_released_early: releasedEarly});
}

test('[hirsel.16] CO06 cleanup: a rule fault leaves the intent pending and writes nothing out of scope; close releases everything', () => cleanup(durable));
