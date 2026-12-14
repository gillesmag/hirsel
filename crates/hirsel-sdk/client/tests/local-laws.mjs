import assert from 'node:assert/strict';
import test from 'node:test';
import {normalizeSpans, slotCover} from '../client/cover.js';
import {all, attachLocalFeed, local, replace, rule} from '../client/local.js';

const utf8 = new TextEncoder();
function encodeKey([text, n]) {
  const out = [];
  for (const byte of utf8.encode(text)) byte === 0 ? out.push(0, 0xff) : out.push(byte);
  out.push(0, 1);
  for (let i = 7; i >= 0; i--) out.push(Number((n >> BigInt(i * 8)) & 0xffn));
  return Uint8Array.from(out);
}
const toHex = bytes => Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
const compareKey = (a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0;
const want = n => ({identity: Uint8Array.of(n), args_fp: BigInt(n), result_fp: 1n, recovery: {tag: 'Some', value: {tag: 'Recovered'}}});
const descriptor = (n, kind = 'transact') => Object.freeze({key: `work/c${n}`, kind, want: want(n)});

function command(n) {
  const calls = [];
  const fn = Object.assign(args => { calls.push(args); throw new Error('transport'); }, {entry: descriptor(n)});
  return {fn, calls};
}

const codec = {
  key: (_slot, key) => encodeKey(key),
  row(slot, key, row) {
    if (row === null || typeof row !== 'object' || toHex(encodeKey(row.id)) !== toHex(key)) throw new TypeError(`bad row in ${slot}`);
    return Object.freeze({...row});
  },
};

function harness({slots, rows = {}, coverage = {}, intents = [], repairing = false, args = {project: 7n}, pin}) {
  const counts = {release: 0, unsubscribe: 0, observers: 0, stopped: 0};
  let listener;
  let publication;
  const image = rows => new Map(slots.map(s => [s.name,
    new Map((rows[s.name] ?? []).map(row => [toHex(encodeKey(row.id)), Object.freeze(row)]))]));
  const ready = (rows, coverage, intents, repairing) =>
    ({tag: 'Ready', basis: {id: `b${Math.random()}`, freshness: 'live'}, repairing, image: image(rows), coverage, intents});
  publication = ready(rows, coverage, intents, repairing);
  const feed = {
    query: {want: want(99), slots}, args, codec,
    current: () => publication,
    observe(fn) { listener = fn; counts.observers++; return () => { counts.stopped++; listener = undefined; }; },
    release() { counts.release++; },
    ...(pin && {pin}),
  };
  const handle = {id: 1, unsubscribe() { counts.unsubscribe++; }};
  attachLocalFeed(handle, feed);
  return {
    handle, feed, counts,
    publish(next) {
      publication = next.tag ? next : ready(next.rows ?? rows, next.coverage ?? coverage, next.intents ?? intents, next.repairing ?? false);
      listener?.();
    },
  };
}

const table = (name, disclosed = true, kind = 'table') => ({name, kind, disclosed});
const inc = key => ({tag: 'Included', key: encodeKey(key)});
const exc = key => ({tag: 'Excluded', key: encodeKey(key)});
const ti = key => ({tag: 'Included', key});
const te = key => ({tag: 'Excluded', key});
const query = b => b.tag === 'Unbounded' ? b : {tag: b.tag, key: b.typed};
const unb = {tag: 'Unbounded'};
const span = (lo, hi) => ({lo, hi});
const card = (text, n, extra = {}) => ({id: [text, n], title: `${text}${n}`, column: 'todo', revision: 0n, ...extra});
const value = answer => { assert.equal(answer.tag, 'Ready', JSON.stringify(answer, (_, v) => typeof v === 'bigint' ? `${v}` : v)); return answer.observation.value; };

function rng(seed) {
  return () => {
    seed |= 0; seed = seed + 0x6d2b79f5 | 0;
    let t = Math.imul(seed ^ seed >>> 15, 1 | seed);
    t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t;
    return ((t ^ t >>> 14) >>> 0) / 4294967296;
  };
}

// Typed-domain oracle: a cut is [key, side] (side 0 before the key, 1 after) or ±Infinity.
const cutCmp = (a, b) => {
  if (a === b) return 0;
  if (a === -Infinity || b === Infinity) return -1;
  if (a === Infinity || b === -Infinity) return 1;
  return compareKey(a[0], b[0]) || a[1] - b[1];
};
const loCut = b => b.tag === 'Unbounded' ? -Infinity : [b.typed, b.tag === 'Included' ? 0 : 1];
const hiCut = b => b.tag === 'Unbounded' ? Infinity : [b.typed, b.tag === 'Included' ? 1 : 0];
function typedCovered(spans, lo, hi) {
  if (cutCmp(lo, hi) >= 0) return true;
  const list = spans.map(s => [loCut(s.lo), hiCut(s.hi)]).filter(([a, b]) => cutCmp(a, b) < 0).sort((x, y) => cutCmp(x[0], y[0]));
  let reach = lo;
  for (const [a, b] of list) {
    if (cutCmp(a, reach) > 0) break;
    if (cutCmp(b, reach) > 0) reach = b;
  }
  return cutCmp(reach, hi) >= 0;
}
const typed = (tag, key) => tag === 'Unbounded' ? unb : {tag, key: encodeKey(key), typed: key};

test('ranges and points over composite variable-width keys match an independent typed oracle', () => {
  const texts = ['', 'a', 'a\0', 'a\0b', 'ab', 'b', 'ba', 'c'];
  const universe = texts.flatMap(t => [0n, 1n, 255n, 256n].map(n => [t, n]));
  const decode = new Map(universe.map(k => [toHex(encodeKey(k)), k]));
  for (const k of universe) assert.ok(!decode.has(toHex(encodeKey(k)) + '00'));
  const random = rng(169);
  const pick = list => list[Math.floor(random() * list.length)];
  const bound = () => { const tag = pick(['Unbounded', 'Included', 'Excluded', 'Included', 'Excluded']); return typed(tag, pick(universe)); };
  let readies = 0, misses = 0, empties = 0;
  for (let round = 0; round < 300; round++) {
    const truth = universe.filter(() => random() < 0.4);
    const spans = Array.from({length: Math.floor(random() * 4)}, () => ({lo: bound(), hi: bound()}));
    const inside = k => spans.some(s => cutCmp(loCut(s.lo), [k, 0]) <= 0 && cutCmp([k, 1], hiCut(s.hi)) <= 0);
    const present = truth.filter(k => inside(k) || random() < 0.3);
    const shuffled = [...present].sort(() => random() - 0.5);
    const h = harness({slots: [table('cards')], rows: {cards: shuffled.map(k => card(k[0], k[1]))},
      coverage: {cards: {tag: 'Covered', spans: spans.map(s => span(s.lo, s.hi))}}});
    const view = local(h.handle);
    for (let q = 0; q < 12; q++) {
      const lo = bound(), hi = bound();
      const [a, b] = [loCut(lo), hiCut(hi)];
      const rows = [...present].sort(compareKey).filter(k => cutCmp(a, [k, 0]) <= 0 && cutCmp([k, 1], b) <= 0);
      const cuts = [a, ...rows.flatMap(k => [[k, 0], [k, 1]]), b];
      let known = true;
      for (let i = 0; i < cuts.length; i += 2) known &&= typedCovered(spans, cuts[i], cuts[i + 1]);
      const answer = view.read((s, [l, h2]) => s.range('cards', l, h2), [query(lo), query(hi)]);
      if (cutCmp(a, b) >= 0) { empties++; assert.deepEqual(value(answer), []); continue; }
      if (!known) {
        misses++;
        assert.equal(answer.tag, 'NeedsData');
        const [demand] = answer.demand;
        const cut = (bound, side) => {
          if (bound.tag === 'Unbounded') return side;
          const key = decode.get(toHex(bound.key));
          assert.ok(key, 'a demand names a real key, not a synthetic successor');
          return (side === -Infinity ? loCut : hiCut)({tag: bound.tag, typed: key});
        };
        const [dl, dh] = [cut(demand.lo, -Infinity), cut(demand.hi, Infinity)];
        assert.ok(cutCmp(a, dl) <= 0 && cutCmp(dl, dh) < 0 && cutCmp(dh, b) <= 0);
        assert.ok(!spans.some(s => cutCmp(loCut(s.lo), dl) <= 0 && cutCmp(dl, hiCut(s.hi)) < 0), 'the demand starts at the first hole');
        const before = [...present].sort(compareKey).filter(k => cutCmp(a, [k, 0]) <= 0 && cutCmp([k, 1], dl) <= 0);
        assert.ok(typedCovered(spans, before.length ? [before.at(-1), 1] : a, dl));
        continue;
      }
      readies++;
      const expected = truth.filter(k => cutCmp(a, [k, 0]) <= 0 && cutCmp([k, 1], b) <= 0).sort(compareKey);
      assert.deepEqual(value(answer).map(r => r.id), expected);
      const k = pick(universe);
      const point = view.read((s, key) => s.point('cards', key), k);
      if (present.some(p => compareKey(p, k) === 0)) assert.deepEqual(value(point).id, k);
      else if (typedCovered(spans, [k, 0], [k, 1])) {
        assert.equal(value(point), undefined);
        assert.ok(!truth.some(t => compareKey(t, k) === 0));
      } else assert.equal(point.tag, 'NeedsData');
    }
    view.close();
  }
  assert.ok(readies > 100 && misses > 100 && empties > 100, `${readies} ${misses} ${empties}`);
});

// A wire cover bounds data-tree keys, `id ‖ key`; the feed reads it over codec keys. Oracle: a codec key is
// covered exactly when its data-tree key is in one of the wire's half-open byte spans.
test('a table-id prefixed wire cover certifies exactly the codec keys whose data-tree keys it spans', () => {
  const ID = 0x0100;
  const u32 = n => [n >>> 24 & 0xff, n >>> 16 & 0xff, n >>> 8 & 0xff, n & 0xff];
  const tree = (id, key) => Uint8Array.from([...u32(id), ...key]);
  const less = (a, b) => { for (let i = 0; i < Math.min(a.length, b.length); i++) if (a[i] !== b[i]) return a[i] < b[i]; return a.length < b.length; };
  const inside = (spans, k) => spans.some(([lo, hi]) => (lo === null || !less(k, lo)) && (hi === null || less(k, hi)));
  const suffixes = [[], [0], [0, 0], [1], [7, 10], [7, 20], [7, 20, 0], [7, 30], [0xff], [0xff, 0xff]];
  const random = rng(1691);
  const pick = list => list[Math.floor(random() * list.length)];
  // Bounds a Runner emits for one slot: a key of its table, the table's first key (`id` alone), the next
  // table's (`id + 1`, closing a whole-table span) and, as the wire allows, an infinite end.
  const low = () => pick([null, tree(ID, []), tree(ID, pick(suffixes)), tree(ID, pick(suffixes))]);
  const high = () => pick([null, tree(ID + 1, []), tree(ID, pick(suffixes)), tree(ID, pick(suffixes))]);
  let certified = 0, open = 0;
  for (let round = 0; round < 400; round++) {
    const wire = normalizeSpans(Array.from({length: 1 + Math.floor(random() * 3)}, () => [low(), high()]));
    const local = slotCover({tag: 'Covered', spans: wire, tail: null}, 4);
    assert.equal(local.tag, 'Covered');
    // With no end inside the table the wire does not name which table it covers, so nothing is certified.
    const named = wire.some(([lo, hi]) => lo !== null || (hi !== null && hi.length > 4));
    for (const key of suffixes) {
      const expected = named ? inside(wire, tree(ID, key)) : wire.some(([lo, hi]) => lo === null && hi === null);
      assert.equal(inside(local.spans, Uint8Array.from(key)), expected, JSON.stringify({wire, key}));
      expected ? certified++ : open++;
    }
  }
  assert.ok(certified > 500 && open > 500, `${certified} ${open}`);
  // A window's cover over a table's keys reads back as the window's codec keys.
  const au = slotCover({tag: 'Covered', spans: [[tree(1, [7, 10]), tree(1, [7, 20])]], tail: null}, 4);
  assert.deepEqual(au.spans, [[Uint8Array.of(7, 10), Uint8Array.of(7, 20)]]);
});

test('opaque, zero-span and empty-span slots are three different answers', () => {
  const h = harness({slots: [table('open', false), table('blank'), table('none'), table('empty')],
    coverage: {blank: {tag: 'Opaque'}, none: {tag: 'Covered', spans: []}, empty: {tag: 'Covered', spans: [span(inc(['a', 0n]), exc(['b', 0n]))]}}});
  const view = local(h.handle);
  for (const slot of ['open', 'blank', 'none', 'empty']) assert.deepEqual(value(view.read(s => s.rows(slot))), []);
  assert.throws(() => view.read(s => s.point('open', ['a', 1n])), /SlotNotDisclosed/);
  for (const slot of ['blank', 'none']) {
    const miss = view.read(s => s.point(slot, ['a', 1n]));
    assert.equal(miss.tag, 'NeedsData');
    assert.deepEqual(miss.demand, [{slot, lo: inc(['a', 1n]), hi: inc(['a', 1n])}]);
  }
  assert.equal(value(view.read(s => s.point('empty', ['a', 1n]))), undefined);
  assert.deepEqual(value(view.read(s => s.range('empty', ti(['a', 5n]), te(['a\0', 0n])))), []);
  assert.equal(view.read(s => s.range('empty', ti(['a', 5n]), ti(['b', 0n]))).tag, 'NeedsData');
  assert.deepEqual(value(view.read(s => s.range('none', ti(['q', 1n]), te(['q', 1n])))), []);
});

test('a cursor yields rows across proven gaps and stops at the first hole', () => {
  const rows = [card('a', 1n), card('a', 2n), card('a', 5n), card('a', 9n)];
  const h = harness({slots: [table('cards')], rows: {cards: rows.reverse()},
    coverage: {cards: {tag: 'Covered', spans: [span(inc(['a', 0n]), exc(['a', 5n])), span(exc(['a', 5n]), exc(['a', 7n]))]}}});
  const view = local(h.handle);
  const firstTwo = view.read(s => {
    const c = s.cursor('cards', unb, unb);
    return all(s.rows('cards')).map(() => [c.next(), c.next()]);
  });
  assert.equal(firstTwo.tag, 'NeedsData');
  const bounded = view.read(s => {
    const c = s.cursor('cards', ti(['a', 0n]), unb);
    const seen = [c.next(), c.next(), c.next(), c.next()];
    return s.rows('cards').map(() => seen.map(step => step.tag === 'Row' ? step.row.id[1] : step.tag));
  });
  assert.equal(bounded.tag, 'NeedsData');
  assert.deepEqual(bounded.demand, [{slot: 'cards', lo: inc(['a', 7n]), hi: exc(['a', 9n])}]);
  const stopEarly = view.read(s => {
    const c = s.cursor('cards', ti(['a', 0n]), unb);
    const out = [];
    while (out.length < 3) {
      const step = c.next();
      if (step.tag !== 'Row') break;
      out.push(step.row.id[1]);
    }
    return s.rows('cards').map(() => out);
  });
  assert.deepEqual(value(stopEarly), [1n, 2n, 5n]);
});

test('a log tail answers only within its disclosed suffix', () => {
  const log = {name: 'log', kind: 'log', disclosed: true};
  const entries = [card('', 10n), card('', 11n), card('', 12n)];
  const h = harness({slots: [log], rows: {log: entries}, coverage: {log: {tag: 'Covered', spans: [], tail: 3}}});
  const view = local(h.handle);
  assert.deepEqual(value(view.read(s => s.tail('log', 2))).map(r => r.id[1]), [11n, 12n]);
  assert.deepEqual(value(view.read(s => s.tail('log', 3))).map(r => r.id[1]), [10n, 11n, 12n]);
  const more = view.read(s => s.tail('log', 4));
  assert.equal(more.tag, 'NeedsData');
  assert.deepEqual(more.demand, [{slot: 'log', tail: 4}]);
  assert.equal(view.read(s => s.point('log', ['', 9n])).tag, 'NeedsData');
  h.publish({rows: {log: entries.slice(1)}});
  assert.deepEqual(value(view.read(s => s.tail('log', 3))).map(r => r.id[1]), [11n, 12n]);
});

test('map never runs on a missing operand, and a miss cannot be laundered', () => {
  const h = harness({slots: [table('cards')], rows: {cards: [card('a', 1n)]}, coverage: {cards: {tag: 'Opaque'}}});
  const view = local(h.handle);
  let calls = 0;
  const laundered = view.read(s => {
    s.point('cards', ['a', 2n]).map(() => { calls++; return true; });
    return s.rows('cards').map(rows => rows.length);
  });
  assert.equal(calls, 0);
  assert.equal(laundered.tag, 'NeedsData');
  const joined = view.read(s => all(s.point('cards', ['a', 1n]), s.point('cards', ['a', 3n])).map(() => { calls++; }));
  assert.equal(joined.tag, 'NeedsData');
  assert.equal(calls, 0);
  assert.deepEqual(value(view.read(s => s.point('cards', ['a', 1n]))).id, ['a', 1n]);
});

test('an input is bound to the read that produced it', () => {
  const h = harness({slots: [table('cards')], rows: {cards: [card('a', 1n)]}});
  const view = local(h.handle);
  let escaped, scope;
  value(view.read(s => { scope = s; return escaped = s.rows('cards'); }));
  assert.throws(() => escaped.map(x => x), /EscapedInput/);
  assert.throws(() => scope.rows('cards'), /EscapedInput/);
  assert.throws(() => view.read(() => escaped), /ForeignInput/);
  assert.throws(() => view.read(s => all(s.rows('cards'), escaped)), /ForeignInput|EscapedInput/);
  assert.throws(() => view.read(() => ({map() {}})), /ExpectedInput/);
  const other = local(harness({slots: [table('cards')]}).handle);
  assert.throws(() => other.read(() => view.read(s => s.rows('cards')) && escaped), /ForeignInput/);
});

const move = (row, m) => row.revision === m.expected ? {tag: 'Ok', value: {...row, column: m.column, revision: row.revision + 1n}}
  : {tag: 'Error', reason: 'Conflict'};
const moveArgs = (n, column, expected = 0n) => ({project: 7n, text: 'a', card: n, column, expected});
const intent = (id, n, args, standing = 'open') => ({id, order: id, want: want(n), args, standing});

test('replace edits only an existing row of its own key and leaves the rest pending', () => {
  const moveCard = command(1);
  const predict = replace(moveCard.fn, 'cards', m => [m.text, m.card], move);
  const h = harness({slots: [table('cards')], rows: {cards: [card('a', 1n), card('a', 2n, {revision: 4n})]},
    coverage: {cards: {tag: 'Covered', spans: [span(unb, unb)]}},
    intents: [intent(1n, 1, moveArgs(1n, 'done')), intent(2n, 1, moveArgs(3n, 'done')), intent(3n, 1, moveArgs(2n, 'done'))]});
  const view = local(h.handle, [predict]);
  const answer = view.read(s => s.rows('cards'));
  const {observation} = answer;
  assert.equal(observation.mode, 'predicted');
  assert.deepEqual(observation.intents, [1n]);
  assert.deepEqual(observation.pending, [2n, 3n]);
  assert.deepEqual(observation.value.map(r => [r.id[1], r.column]), [[1n, 'done'], [2n, 'todo']]);
  assert.equal(value(view.read(s => s.point('cards', ['a', 3n]))), undefined);
  assert.equal(value(view.committed(s => s.point('cards', ['a', 1n]))).column, 'todo');
  assert.equal(moveCard.calls.length, 0);
});

test('a general rule applies all of its edits or none', () => {
  const split = command(2);
  const copy = rule(split.fn, (s, m) => s.point('cards', [m.text, m.card]), (row, m) => [
    {tag: 'Put', slot: 'cards', key: [m.text, m.to], row: {...row, id: [m.text, m.to]}},
    {tag: 'Delete', slot: 'cards', key: [m.text, m.card]},
  ]);
  const h = harness({slots: [table('cards'), table('other')], rows: {cards: [card('a', 1n)], other: [card('z', 1n)]},
    coverage: {cards: {tag: 'Covered', spans: [span(inc(['a', 0n]), exc(['a', 10n]))]}},
    intents: [intent(1n, 2, {text: 'a', card: 1n, to: 50n})]});
  const view = local(h.handle, [copy]);
  const faulted = view.read(s => s.rows('cards'));
  assert.equal(faulted.tag, 'RuleFault');
  assert.match(String(faulted.cause), /EditOutOfScope/);
  assert.deepEqual(value(view.committed(s => s.rows('cards'))).map(r => r.id[1]), [1n]);
  h.publish({intents: [intent(1n, 2, {text: 'a', card: 1n, to: 5n})]});
  assert.deepEqual(value(view.read(s => s.rows('cards'))).map(r => r.id[1]), [5n]);
});

test('a faulting rule is contained to the slots it predicts', () => {
  const bad = command(3);
  const throwing = replace(bad.fn, 'cards', m => [m.text, m.card], () => { throw new Error('host rule'); });
  const h = harness({slots: [table('cards'), table('other')], rows: {cards: [card('a', 1n)], other: [card('z', 1n)]},
    intents: [intent(7n, 3, moveArgs(1n, 'done'))]});
  const view = local(h.handle, [throwing]);
  const fault = view.read(s => s.rows('cards'));
  assert.equal(fault.tag, 'RuleFault');
  assert.equal(fault.cause.message, 'host rule');
  assert.deepEqual(value(view.read(s => s.rows('other'))).map(r => r.id), [['z', 1n]]);
  assert.deepEqual(value(view.committed(s => s.rows('cards'))).map(r => r.column), ['todo']);
});

test('a withheld send blocks its domain; a decided success that cannot project is Repairing', () => {
  const moveCard = command(1);
  const predict = replace(moveCard.fn, 'cards', m => [m.text, m.card], move);
  const rows = {cards: [card('a', 1n), card('a', 2n)], other: [card('z', 1n)]};
  const h = harness({slots: [table('cards'), table('other')], rows,
    intents: [intent(1n, 1, moveArgs(1n, 'done'), 'withheld'), intent(2n, 1, moveArgs(2n, 'done'))]});
  const view = local(h.handle, [predict]);
  const held = value(view.read(s => s.rows('cards')));
  assert.deepEqual(held.map(r => r.column), ['todo', 'todo']);
  assert.deepEqual(view.read(s => s.rows('cards')).observation.pending, [1n, 2n]);
  h.publish({intents: [intent(1n, 1, moveArgs(1n, 'done'), 'decided')]});
  const decided = view.read(s => s.rows('cards')).observation;
  assert.deepEqual([decided.intents, decided.decided, decided.value[0].column], [[1n], [1n], 'done']);
  h.publish({intents: [intent(1n, 1, moveArgs(1n, 'done', 9n), 'decided')]});
  assert.equal(view.read(s => s.rows('cards')).tag, 'Repairing');
  assert.equal(view.read(s => s.rows('other')).tag, 'Ready');
  assert.equal(view.committed(s => s.rows('cards')).tag, 'Ready');
});

test('a what-if read transmits nothing and leaves the view unchanged', () => {
  const moveCard = command(1), other = command(4);
  const predict = replace(moveCard.fn, 'cards', m => [m.text, m.card], move);
  const intents = [intent(1n, 1, moveArgs(1n, 'doing'))];
  const h = harness({slots: [table('cards')], rows: {cards: [card('a', 1n), card('a', 2n)]}, intents});
  const view = local(h.handle, [predict]);
  const before = view.read(s => s.rows('cards'));
  const trial = view.read(s => s.rows('cards'), undefined, {with: [[moveCard.fn, moveArgs(2n, 'done')], [moveCard.fn, moveArgs(2n, 'review', 1n)]]});
  assert.equal(trial.observation.mode, 'scenario');
  assert.deepEqual(trial.observation.value.map(r => r.column), ['doing', 'review']);
  assert.deepEqual(trial.observation.intents, [1n]);
  assert.deepEqual(view.read(s => s.rows('cards')), before);
  assert.equal(h.feed.current().intents, intents);
  assert.equal(moveCard.calls.length + other.calls.length, 0);
  assert.deepEqual(view.read(s => s.rows('cards'), undefined, {with: [[other.fn, {}]]}), {tag: 'Unavailable', reason: 'NoRule 0'});
  assert.deepEqual(view.read(s => s.rows('cards'), undefined, {with: [[moveCard.fn, moveArgs(9n, 'x')]]}), {tag: 'Unavailable', reason: 'DraftHeld 0'});
  assert.throws(() => view.read(s => s.rows('cards'), undefined, {with: [[async () => {}, {}]]}), /EntryDescriptorRequired/);
});

test('a watcher sees one turn per publication and reentrant work waits for the turn to end', () => {
  const slots = [table('a'), table('b')];
  const at = (a, b) => ({a: a ? [card('x', 1n)] : [], b: b ? [card('x', 1n)] : []});
  const h = harness({slots, rows: at(true, false)});
  const view = local(h.handle);
  const total = s => all(s.rows('a'), s.rows('b')).map(([a, b]) => a.length + b.length);
  const seen = [], nested = [];
  let depth = 0, reentered = false;
  const stop = view.watch(total, undefined, answer => {
    depth++;
    seen.push(value(answer));
    if (seen.length === 2 && !reentered) {
      reentered = true;
      h.publish({rows: at(false, true)});
      nested.push(depth);
      const inner = view.watch(total, undefined, a => nested.push(value(a)));
      inner();
      inner();
    }
    depth--;
  });
  h.publish({rows: at(false, true)});
  h.publish(h.feed.current());
  assert.deepEqual(seen, [1, 1, 1]);
  assert.deepEqual(nested, [1, 1]);
  stop();
  stop();
  h.publish({rows: at(true, false)});
  assert.equal(seen.length, 3);
});

test('close inside a listener is deferred, releases once and leaves no observer', () => {
  const h = harness({slots: [table('cards')], rows: {cards: [card('a', 1n)]}});
  const view = local(h.handle);
  const calls = [];
  view.watch(s => s.rows('cards'), undefined, answer => {
    calls.push(['first', answer.tag]);
    if (calls.filter(c => c[0] === 'first').length === 2) { view.close(); assert.equal(h.counts.release, 0); }
  });
  view.watch(s => s.rows('cards'), undefined, answer => calls.push(['second', answer.tag]));
  h.publish({rows: {cards: []}});
  assert.deepEqual(calls, [['first', 'Ready'], ['second', 'Ready'], ['first', 'Ready']]);
  assert.deepEqual(h.counts, {release: 1, unsubscribe: 1, observers: 1, stopped: 1});
  view.close();
  h.publish({rows: {cards: [card('a', 2n)]}});
  assert.equal(calls.length, 3);
  assert.deepEqual(h.counts, {release: 1, unsubscribe: 1, observers: 1, stopped: 1});
  assert.deepEqual(view.read(s => s.rows('cards')), {tag: 'Ended'});
  const late = [];
  view.watch(s => s.rows('cards'), undefined, a => late.push(a.tag))();
  assert.deepEqual(late, ['Ended']);
});

test('ownership survives failure paths without depending on collection', async () => {
  const bare = {id: 2, unsubscribed: 0, unsubscribe() { this.unsubscribed++; }};
  assert.throws(() => local(bare), /LocalFeedRequired/);
  assert.equal(bare.unsubscribed, 1);
  const h = harness({slots: [table('cards')]});
  assert.throws(() => local(h.handle, [{}]), /ExpectedRule/);
  assert.equal(h.counts.unsubscribe, 1);
  const h2 = harness({slots: [table('cards')]});
  const first = local(h2.handle);
  assert.throws(() => local(h2.handle), /SubscriptionOwned/);
  assert.equal(h2.counts.unsubscribe, 0);
  h2.feed.release = () => { throw new Error('release failed'); };
  assert.throws(() => first.close(), /release failed/);
  assert.equal(h2.counts.unsubscribe, 1);
  assert.deepEqual(await first.pin(), {tag: 'Unsupported'});
  const dup = command(1);
  const h3 = harness({slots: [table('cards')]});
  assert.throws(() => local(h3.handle, [replace(dup.fn, 'cards', m => m, move), replace(dup.fn, 'cards', m => m, move)]), /DuplicateRule/);
  assert.equal(h3.counts.unsubscribe, 1);
  assert.throws(() => replace(Object.assign(() => {}, {entry: {kind: 'transact', want: want(1)}}), 'cards', m => m, move), /EntryDescriptorRequired/);
  assert.throws(() => replace(Object.assign(() => {}, {entry: descriptor(1, 'query')}), 'cards', m => m, move), /EntryDescriptorRequired/);
});
