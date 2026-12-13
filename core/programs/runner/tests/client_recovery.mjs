import assert from 'node:assert/strict';
import {execFile, spawn} from 'node:child_process';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {pathToFileURL} from 'node:url';
import {promisify} from 'node:util';

const exec = promisify(execFile);
const returned = value => ({tag: 'Returned', value: {tag: 'Ok', value}});
function assertCliReturned(fate, value) {
  const {deliveryVersion, ...outcome} = fate;
  assert(Number.isSafeInteger(deliveryVersion) && deliveryVersion >= 0, 'the CLI reports its reply frame version');
  assert.deepEqual(outcome, returned(value));
}
const answered = value => ({tag: 'Returned', value});
const historyUnavailable = {tag: 'Refused', value: {tag: 'HistoryUnavailable'}};
const unknown = {tag: 'LocallyUnknown'};
export const within = (answer, what) => Promise.race([answer, new Promise((_, fail) => {
  setTimeout(() => fail(new Error(`${what}: no answer in 15 s`)), 15000).unref();
})]);
async function committedKey(fault) {
  const response = await fault.committed;
  assert.equal(response.status, 201);
  assert.equal(response.committed, 'committed');
  return response.key;
}

function assertMarkedRetry(fault, key) {
  assert.deepEqual(fault.posts, [key, key]);
  assert.deepEqual(fault.responses[1], {status: 410, marker: `history_unavailable;key=${key}`});
}

const word = value => value.toString(16).padStart(16, '0');
const bump = value => ({path: '/.hirsel/op/bump', body: JSON.stringify({value})});

async function startPlace(executable, mode, directory) {
  const process = spawn(executable, [mode, directory], {stdio: ['pipe', 'pipe', 'pipe']});
  let error = '';
  process.stderr.setEncoding('utf8').on('data', chunk => { error += chunk; });
  const exited = new Promise((resolve, reject) => {
    process.once('error', reject);
    process.once('close', (code, signal) => {
      if (code === 0) resolve();
      else reject(new Error(`Place ended (${code ?? signal}): ${error}`));
    });
  });
  void exited.catch(() => {});
  const output = createInterface({input: process.stdout})[Symbol.asyncIterator]();
  const port = async () => {
    const line = await output.next();
    if (line.done) await exited;
    assert.match(line.value ?? '', /^[1-9][0-9]*$/);
    return line.value;
  };
  const stop = async () => { process.stdin.end(); await exited; };
  try {
    return {ws: `ws://127.0.0.1:${await port()}/hirsel`, http: `http://127.0.0.1:${await port()}`, stop};
  } catch (error) {
    await stop().catch(() => {});
    throw error;
  }
}

export function observedSocket(frame, sends, receives) {
  return (url, protocol) => {
    const ws = new WebSocket(url, protocol), owners = new Map();
    ws.binaryType = 'arraybuffer';
    const socket = {
      send(data) {
        sends?.(frame.decode(new Uint8Array(data)), owners);
        ws.send(data);
      },
      close: (code, reason) => ws.close(code, reason),
    };
    ws.onopen = event => socket.onopen?.(event);
    ws.onclose = event => socket.onclose?.(event);
    ws.onerror = event => socket.onerror?.(event);
    ws.onmessage = event => {
      const deliver = () => socket.onmessage?.(event);
      const message = frame.decode(new Uint8Array(event.data));
      if (message.tag === 'QueueReady') {
        const [stream, epoch, status] = message.values;
        if (status.tag === 'Owned') owners.set(status.values[0], {stream, epoch});
      }
      if (receives) receives(message, deliver, owners);
      else deliver();
    };
    return socket;
  };
}

function observedIdentity(row, owners) {
  const owner = owners.get(row.handle);
  assert(owner && owner.epoch === row.epoch, 'the wire row belongs to its placed stream');
  return {stream: owner.stream, p: row.position};
}

export function callItems(frame, owners) {
  if (frame.tag !== 'Call') return [];
  return frame.values[0].map(({tag, values: [, item]}) => {
    return Object.hasOwn(item, 'handle') ? {...item, ...observedIdentity(item, owners), tag} : {...item, tag};
  });
}

export function outcomes(frame, owners) {
  if (frame.tag !== 'Batch' && frame.tag !== 'Reset') return [];
  const [stored, local, ordered] = frame.values.slice(frame.tag === 'Batch' ? 4 : 3);
  return [...stored, ...local, ...ordered.filter(row => row.result.tag === 'Decided' || row.result.tag === 'OnceDecided')
    .map(row => ({...observedIdentity(row, owners), outcome: row.result.value}))];
}

function faultAfterCommit(mode) {
  const committed = Promise.withResolvers();
  const release = Promise.withResolvers();
  const posts = [], responses = [];
  return {
    committed: committed.promise,
    release: release.resolve,
    posts,
    responses,
    async fetch(url, request) {
      const key = request.headers.get('Idempotency-Key');
      posts.push(key);
      const response = await fetch(url, request);
      responses.push({status: response.status, marker: response.headers.get('Hirsel-Refused')});
      if (posts.length === 1) {
        await response.text();
        committed.resolve({key, status: response.status, committed: response.headers.get('Idempotent-Outcome')});
        await release.promise;
        if (mode === 'lost') throw new TypeError('upstream closed after accepting the POST');
        return new Response(null, {status: 503});
      }
      return response;
    },
  };
}

export async function realRecoveryLaws(runtime, compiler, executable, sdk, only) {
  const {Frame} = await import(pathToFileURL(join(runtime.dir, 'protocol/frame.js')));
  const {bind, want, kind, identity} = await import(pathToFileURL(join(sdk, 'entries.js')));
  const tests = {
    async ordered_chunked_recovery(h) {
      const bytes = Uint8Array.from({length: 4 * 1024 * 1024 - 4}, (_, i) => (i ^ (i >>> 13)) & 255);
      for (const cut of ['before-final', 'after-commit']) {
        const lost = Promise.withResolvers(), pieces = [];
        let dropped = false, committed;
        const a = await h.client(cut, {socket: (url, protocol) => {
          const socket = observedSocket(Frame, undefined, (frame, deliver, owners) => {
            const rows = outcomes(frame, owners);
            if (cut === 'after-commit' && rows.length && !dropped) {
              committed = rows[0].outcome;
              dropped = true; lost.resolve(); socket.close();
            } else deliver();
          })(url, protocol);
          const send = socket.send.bind(socket);
          socket.send = data => {
            const frame = Frame.decode(new Uint8Array(data));
            if (frame.tag === 'CallPiece') {
              const [, offset, part] = frame.values;
              pieces.push(offset);
              if (cut === 'before-final' && offset + part.length === bytes.length + 4 && !dropped) {
                dropped = true; lost.resolve(); socket.close(); return;
              }
            }
            send(data);
          };
          return socket;
        }});
        const call = a.prompt(bytes);
        await within(lost.promise, cut);
        await a.client.close();
        assert.deepEqual(await call, unknown);
        assert(pieces.length > 1);
        const previous = cut === 'after-commit' ? 1 : 0;
        await h.checkEffects([cut === 'after-commit' ? 2 : 0, 0, 0]);
        if (cut === 'after-commit') {
          await h.start('smaller-budget');
          const capacity = Promise.withResolvers(), attempts = [], declarations = [];
          const small = await h.client(cut, {ready: false,
            onQueueCapacity: (...sizes) => capacity.resolve(sizes),
            socket: observedSocket(Frame, frame => {
              if (frame.tag === 'QueueResume') declarations.push(...frame.value.pending);
              if (frame.tag === 'Call') attempts.push(...frame.values[0]);
            }),
          });
          const [stream, position, request, reply] = await within(capacity.promise, 'numbered retry on a smaller link');
          assert.equal(declarations.length, 1);
          assert.equal(declarations[0].argument_bytes, bytes.length + 4);
          assert.equal(request, declarations[0].request_bytes);
          assert.equal(position, 0n);
          assert.equal(reply, 16n); // Returned tag, Bytes length, and the eight encoded result bytes.
          assert.equal(attempts.length, 0);
          const held = await small.storage.read();
          assert.equal(held.streams[stream].ordered.allocated, 0n);
          assert.equal(held.streams[stream].ordered.settled, undefined);
          assert.deepEqual(Object.values(held.queue).map(row => [row.intent, row.position]), [[call.intent, 0n]]);
          await small.client.close();
          await h.checkEffects([2, 0, 0]);
        }
        await h.start();
        const recovered = Promise.withResolvers();
        let replay, durablePrefix;
        const b = await h.client(cut, {ready: false,
          socket: observedSocket(Frame, undefined, (frame, deliver, owners) => {
            const rows = outcomes(frame, owners);
            if (frame.tag === 'QueueReady' && frame.values[2].tag === 'Owned')
              durablePrefix = frame.values[2].values[2];
            if (rows.length) replay = rows[0].outcome;
            deliver();
          }),
          onPublication: unit => { if (unit.fates?.length) recovered.resolve(unit.fates[0]); },
        });
        const fate = await within(recovered.promise, 'recover logical argument from offset zero');
        assert.equal(fate.intent, call.intent);
        assert.deepEqual(durablePrefix, cut === 'before-final' ? {tag: 'None'} : {tag: 'Some', value: 0n});
        assert.deepEqual(fate.outcome, {tag: 'Returned', value: Uint8Array.of(0, 0, 0, 0, 252, 255, 63, 0)});
        if (committed) assert.deepEqual(replay, committed);
        await b.client.close();
        await h.checkEffects([previous + 1, 0, 0]);
        await h.checkPrompt(bytes);
        if (!previous) await h.start();
      }
    },
    async argument_limit_before_numbering(h) {
      const maximum = 4 * 1024 * 1024;
      const starts = [];
      const a = await h.client('limit', {socket: observedSocket(Frame, frame => {
        if (frame.tag === 'Call') starts.push(...frame.values[0]);
      })});
      try {
        await assert.rejects(within(a.prompt(new Uint8Array(maximum - 3)), 'oversized argument refusal'),
          error => error.code === 'WindowRefused' && error.head === maximum + 1 && error.max === maximum);
        assert.equal(starts.length, 0);
        const disk = await a.storage.read();
        assert(Object.values(disk.streams).every(record => record.ordered?.allocated === undefined));
        assert(Object.values(disk.queue).every(record => record.position === undefined && !record.sent));
        assert.deepEqual(await a.prompt(Uint8Array.of(17)), returned(1));
        assert.equal(starts[0].values[1].position, 0n);
      } finally {
        await a.client.close();
      }
      await h.checkEffects([1, 0, 0]);
    },
    async last_credit_for_large_arguments(h) {
      const first = new Uint8Array(4 * 1024 * 1024 - 4).fill(17);
      const second = new Uint8Array(first.length).fill(23);
      const final = Promise.withResolvers(), denied = Promise.withResolvers();
      let releaseFinal, aDone = false, demand = 0n, starts = 0;
      const a = await h.client('first', {socket: (url, protocol) => {
        const socket = observedSocket(Frame)(url, protocol);
        const send = socket.send.bind(socket);
        socket.send = data => {
          const message = Frame.decode(new Uint8Array(data));
          if (message.tag === 'CallPiece' && message.values[1] + message.values[2].length === first.length + 4) {
            const saved = new Uint8Array(data).slice();
            releaseFinal = () => send(saved);
            final.resolve();
          } else send(data);
        };
        return socket;
      }});
      const b = await h.client('second', {socket: observedSocket(Frame, frame => {
        if (frame.tag === 'Window' && frame.values[1].head_bytes) demand = BigInt(frame.values[1].head_bytes);
        if (frame.tag === 'Call') starts += frame.values[0].length;
      }, (frame, deliver) => {
        if (!aDone && demand && frame.tag === 'Credit' && frame.values[1].byte_count < demand) denied.resolve();
        deliver();
      })});
      const firstAnswer = a.prompt(first);
      await within(final.promise, 'first sender holds the last piece');
      const secondAnswer = b.prompt(second);
      await within(denied.promise, 'second sender observes insufficient credit');
      assert.equal(starts, 0);
      const disk = await b.storage.read();
      assert.equal(Object.values(disk.queue).filter(record => record.position !== undefined).length, 0);
      aDone = true;
      releaseFinal();
      assert.deepEqual(await within(firstAnswer, 'first sender commits'), returned(first.length));
      assert.deepEqual(await within(secondAnswer, 'second sender receives the released bytes'), returned(second.length));
      assert.equal(starts, 1);
      await a.client.close();
      await b.client.close();
      await h.checkEffects([2, 0, 0]);
      await h.checkPrompt(second);
    },
    async ordered_hold_forty_ledger(h) {
      for (const [ledger, queue] of [undefined, 'named'].entries()) {
        const sent = [], held = [], fates = [], complete = Promise.withResolvers();
        let withholding = true;
        const a = await h.client('ledger-' + ledger, {
          memory: queue === undefined,
          socket: observedSocket(Frame, frame => {
            if (frame.tag === 'Call') for (const row of frame.values[0]) {
              assert.equal(row.tag, 'NumberedStart');
              sent.push(row.values[1].position);
            }
          }, (frame, deliver, owners) => {
            const rows = frame.tag === 'Batch' ? frame.values[6] : frame.tag === 'Reset' ? frame.values[5] : [];
            if (!withholding || !rows.length) { deliver(); return; }
            held.push({deliver, rows});
            if (held.reduce((n, unit) => n + unit.rows.length, 0) === 40) complete.resolve();
          }),
          onPublication: unit => fates.push(...(unit.fates ?? [])),
        });
        const atSubmission = fates.length;
        const calls = Array.from({length: 40}, (_, i) => a.append(40 * ledger + i, queue ? {queue} : undefined));
        await within(complete.promise, '40 ledger decisions before any Fate');
        assert.deepEqual(sent, calls.map((_, i) => BigInt(i)));
        assert.deepEqual(fates.slice(atSubmission), []);
        withholding = false;
        for (const unit of held) unit.deliver();
        assert.deepEqual(await within(Promise.all(calls), '40 ordered host answers'), calls.map((_, i) => returned(i)));
        assert.deepEqual(fates.slice(atSubmission).map(fate => fate.intent), calls.map(call => call.intent));
        if (queue) {
          const clone = globalThis.structuredClone;
          let clones = 0;
          try {
            globalThis.structuredClone = value => { clones++; return clone(value); };
            assert.deepEqual(await a.append(400, {queue}), returned(0));
            await a.client.close();
            assert.equal(clones, 0, 'a steady-state NodeStorage exchange does not clone the installation');
          } finally { globalThis.structuredClone = clone; }
        } else await a.client.close();
        const installation = await a.storage.read();
        assert.deepEqual(installation.queue, {}, 'published intents have durable delivery receipts');
        const [stream] = Object.values(installation.streams).filter(record => record.ordered);
        assert.equal(stream.ordered.settled, queue ? 40n : 39n);
      }
    },
    async form_pending_reopen(h) {
      const {bindHttp} = await import(pathToFileURL(join(sdk, 'http.js')));
      const fault = faultAfterCommit('lost');
      const recorded = [];
      const replayed = Promise.withResolvers();
      const fetchForm = async (url, init) => {
        assert.equal(url.pathname, '/.hirsel/op/formbump');
        assert.equal(init.method, 'POST');
        assert.equal(init.headers.get('Content-Type'), 'application/x-www-form-urlencoded');
        assert.equal(init.body, 'value=21');
        recorded.push(init.headers.get('Idempotency-Key'));
        const reply = await fault.fetch(url, init);
        replayed.resolve(reply.headers.get('Idempotent-Replayed'));
        return reply;
      };
      const a = await h.client('http-form', {fetch: fetchForm});
      const answer = bindHttp(a.client, {url: h.http()}).formbump({value: 21});
      const key = await within(committedKey(fault), 'form commit');
      const state = await a.storage.read();
      assert.deepEqual(state.streams[state.directory[0]].pending.http, {
        path: '/.hirsel/op/formbump', body: 'value=21', contentType: 'application/x-www-form-urlencoded',
      });
      await a.client.close();
      fault.release();
      assert.deepEqual(await answer, unknown);
      const settled = Promise.withResolvers();
      await h.client('http-form', {fetch: fetchForm, ready: false,
        onPublication(unit) { if (unit.fates?.length) settled.resolve(unit.fates[0].outcome.tag); },
      });
      assert.equal(await within(replayed.promise, 'form replay'), 'true');
      assert.equal(await within(settled.promise, 'form publication'), 'Returned');
      assert.deepEqual(recorded, [key, key]);
      await h.checkEffects([1, 0, 0]);
    },
    async positions_move_only_on_stored_calls(h) {
      const calls = [];
      const a = await h.client('mixed', {
        socket: observedSocket(Frame, (frame, owners) => { for (const item of callItems(frame, owners)) calls.push([item.tag, item.stream, item.p, item.slot]); }),
      });
      assert.deepEqual(await a.bump(21), returned(21));
      assert.deepEqual(await within(a.double(5), 'compute'), answered(10));
      assert.deepEqual(await within(a.echo(7), 'granted'), answered(7));
      assert.deepEqual(await within(a.bump(22), 'second stored call'), returned(22));
      const ordered = calls[0][1], raw = calls[1][1];
      assert.notDeepEqual(ordered, raw);
      assert.deepEqual(calls, [['NumberedStart', ordered, 0n, 0], ['StreamStart', raw, 0n, 1],
        ['StreamStart', raw, 0n, 2], ['NumberedStart', ordered, 1n, 0]]);
      await h.checkEffects([1, 1, 0]);
    },
    async granted_lost_attempt_is_not_resent(h) {
      const calls = [];
      let dropped = false;
      const back = Promise.withResolvers();
      const a = await h.client('granted', {
        watch: state => { if (dropped && state === 'Ready') back.resolve(); },
        socket: (url, protocol) => {
          const socket = observedSocket(Frame, (frame, owners) => {
            for (const item of callItems(frame, owners)) calls.push([item.tag, item.stream, item.p, item.slot]);
          }, (frame, deliver, owners) => {
            if (!dropped && calls.at(-1)?.[3] === 2 && outcomes(frame, owners).length) { dropped = true; socket.close(); }
            else deliver();
          })(url, protocol);
          return socket;
        },
      });
      assert.deepEqual(await a.bump(21), returned(21));
      assert.deepEqual(await within(a.echo(7), 'granted'), unknown);
      assert(dropped);
      await within(back.promise, 'reconnect');
      assert.deepEqual(await within(a.bump(22), 'stored call after the loss'), returned(22));
      const ordered = calls[0][1], raw = calls[1][1];
      assert.notDeepEqual(ordered, raw);
      assert.deepEqual(calls, [['NumberedStart', ordered, 0n, 0], ['StreamStart', raw, 0n, 2],
        ['NumberedStart', ordered, 1n, 0]]);
      await h.checkEffects([1, 1, 0]);
    },
    async queue_exactly_once_in_order(h) {
      const offline = Promise.withResolvers();
      const a = await h.client('queue', {watch: state => { if (state === 'Backoff') offline.resolve(); }});
      await h.stop();
      await within(offline.promise, 'the loss of the Place');
      const plan = [[21], [22, 'x'], [21], [22, 'x'], [21]];
      const submitted = plan.map(([value, queue]) => a.bump(value, queue && {queue}));
      const closed = submitted.map(call => assert.rejects(call, {code: 'Closed'}));
      await Promise.all(submitted.map(call => call.stored));
      await a.client.close();
      await Promise.all(closed);
      await h.start();
      let dropped = false;
      const fates = [], complete = Promise.withResolvers();
      await h.client('queue', {
        ready: false,
        socket: (url, protocol) => {
          const socket = observedSocket(Frame, undefined, (frame, deliver, owners) => {
            if (!dropped && outcomes(frame, owners).length) { dropped = true; socket.close(); }
            else deliver();
          })(url, protocol);
          return socket;
        },
        onPublication: unit => { for (const fate of unit.fates ?? []) if (fates.push(fate) === plan.length) complete.resolve(); },
      });
      await within(complete.promise, 'the adopted queues');
      assert(dropped);
      assert.deepEqual(fates.map(({outcome}) => outcome.tag), plan.map(() => 'Returned'));
      for (const queue of [undefined, 'x']) {
        const order = submitted.filter((_, i) => plan[i][1] === queue).map(call => call.intent);
        assert.deepEqual(fates.map(({intent}) => intent).filter(intent => order.includes(intent)), order);
      }
      await h.checkEffects([3, 2, 0]);
    },
    async fresh_installations_share_caller(h) {
      const a = await h.client('first');
      const b = await h.client('second');
      assert.deepEqual(await a.bump(21), returned(21));
      assert.deepEqual(await b.bump(22), returned(22));
      const first = await a.storage.read();
      const second = await b.storage.read();
      assert.notEqual(first.installation, second.installation);
      assert.notEqual(first.directory[0], second.directory[0]);
      await h.checkEffects([1, 1, 0]);
    },
    async full_credit_batch(h) {
      const count = 40;
      for (const memory of [false, true]) {
        let largest = 0;
        const a = await h.client(memory ? 'memory' : 'node', {
          memory,
          socket: observedSocket(Frame, frame => {
            if (frame.tag === 'Call') largest = Math.max(largest, frame.values[0].length);
          }),
        });
        const replies = await within(Promise.all(Array.from({length: count}, (_, i) => a.bump(21, {queue: String(i)}))),
          'credited Call batch');
        assert.deepEqual(replies, Array.from({length: count}, () => returned(21)));
        assert.equal(largest, count);
        await a.client.close();
      }
      await h.checkEffects([2 * count, 0, 0]);
    },
    async reopen_with_forty_pending_positions(h) {
      const count = 40, values = Array.from({length: count}, (_, i) => i % 2 === 0 ? 21 : 22);
      const sent = [], committed = new Map();
      const invisible = Promise.withResolvers();
      const a = await h.client('window', {
        socket: (url, protocol) => observedSocket(Frame, (frame, owners) => {
          sent.push(...callItems(frame, owners));
        }, (frame, deliver, owners) => {
          const rows = outcomes(frame, owners);
          if (rows.length === 0) { deliver(); return; }
          for (const {stream, p, outcome} of rows) committed.set(word(stream.t) + word(stream.n) + '.' + p, outcome);
          if (committed.size === count) invisible.resolve();
        })(url, protocol),
      });
      const first = values.map((value, i) => a.bump(value, {queue: String(i)}));
      await within(invisible.promise, 'forty durable replies withheld from the client');
      const persisted = await a.storage.read();
      assert.equal(sent.length, count);
      assert.equal(Object.values(persisted.queue).filter(record => record.position === 0n && !record.delivery).length, count);
      await a.client.close();
      assert.deepEqual(await Promise.all(first), values.map(() => unknown));
      await h.checkEffects([20, 20, 0]);
      await h.stop();
      await h.start();
      const recovered = [], replayed = [], complete = Promise.withResolvers();
      await h.client('window', {
        ready: false,
        socket: observedSocket(Frame, (frame, owners) => {
          replayed.push(...callItems(frame, owners));
        }, (frame, deliver, owners) => {
          for (const {stream, p, outcome} of outcomes(frame, owners)) {
            assert.deepEqual(outcome, committed.get(word(stream.t) + word(stream.n) + '.' + p));
          }
          deliver();
        }),
        onPublication: unit => { for (const {outcome} of unit.fates ?? []) if (recovered.push(outcome) === count) complete.resolve(); },
      });
      await within(complete.promise, 'recovery of forty pending positions');
      const identity = ({stream, p, slot, arg}) => [stream, p, slot, arg];
      assert.deepEqual(replayed.map(identity), sent.map(identity));
      assert.equal(recovered.every(outcome => outcome.tag === 'Returned'), true);
      await h.checkEffects([20, 20, 0]);
    },
    async observe_beside_a_drive_call(h) {
      const a = await h.client('observed', {tap: {capture: 'payload'}});
      const observe = a.tap.observe({entries: [want[0]], fields: ['state', 'pending']});
      const before = observe.read({read: 'state'});
      const driven = exec(compiler, ['call', executable, '--url', h.ws(), '--set', 'place.n_place=1048576',
        '--credential-env', 'HIRSEL_DRIVE_CREDENTIAL', '--', 'runner/recovery_double', '--value', '21'],
        {env: {...process.env, HIRSEL_DRIVE_CREDENTIAL: Buffer.from('drive').toString('hex')}});
      const own = a.bump(21);
      const reads = [observe.read({read: 'pending'}), observe.read({call: 'runner.recovery_double', arguments: {value: 1}})];
      const [{stdout}, mine] = await Promise.all([driven, own]);
      const {tag, value} = JSON.parse(stdout);
      assert.deepEqual({tag, value}, {tag: 'Returned', value: 42}, 'the Drive doubled 21 under its own credential');
      assert.equal(mine.tag, 'Returned');
      assert.equal(before.value.state, 'Ready');
      assert.equal(reads[0].tag, 'Ok');
      assert.equal(reads[0].value.intents.length + reads[0].value.withheld, 1, 'the observed session shows its own call only');
      assert.deepEqual(reads[1], {tag: 'Denied', reason: 'Mutation'});
      const scope = a.tap.recording().scope.principal;
      assert.equal(Buffer.from(scope.subject, 'hex').toString(), 'sdk-recovery', 'the observed session keeps its own principal');
      await h.checkEffects([1, 0, 0]);
    },
    async concurrent_same_caller_bridge(h) {
      const captured = Promise.withResolvers();
      const browser = await h.client('browser', {
        socket: observedSocket(Frame, undefined, (frame, deliver, owners) => {
          if (outcomes(frame, owners).length) captured.resolve(deliver);
          else deliver();
        }),
      });
      const sdkAnswer = browser.bump(21);
      const deliver = await Promise.race([
        captured.promise,
        sdkAnswer.then(result => assert.fail(`SDK settled before wire result: ${JSON.stringify(result)}`)),
      ]);
      try {
        assertCliReturned(await h.cli(22), 22);
      } finally {
        deliver();
      }
      assert.deepEqual(await sdkAnswer, returned(21));
      await h.checkEffects([1, 1, 0]);
    },
    async older_remint_refused_once(h) {
      const offline = Promise.withResolvers(), claims = [], calls = [];
      const socket = observedSocket(Frame, (frame, owners) => {
        if (frame.tag === 'QueueResume') claims.push(frame.value);
        calls.push(...callItems(frame, owners));
      });
      const a = await h.client('old', {socket, watch: state => { if (state === 'Backoff') offline.resolve(); }});
      assert.deepEqual(await a.bump(21), returned(21));
      await h.stop();
      await within(offline.promise, 'the original owner departed');
      const waiting = a.bump(23);
      const closed = assert.rejects(waiting, {code: 'Closed'});
      await waiting.stored;
      await a.client.close();
      await closed;
      await h.start();
      const later = BigInt(Date.now()) + 60000n;
      assertCliReturned(await h.cli(22, word(later) + word(0n)), 22);
      const outcome = Promise.withResolvers();
      const b = await h.client('old', {socket, ready: false, onPublication: unit => {
        for (const fate of unit.fates ?? []) if (fate.intent === waiting.intent) outcome.resolve(fate.outcome);
      }});
      assert.deepEqual(await within(outcome.promise, 'reminted queue refused at placement'), historyUnavailable);
      assert.equal(b.client.state, 'Ready');
      assert.deepEqual(claims.map(c => c.genesis), [true, false, true]);
      assert.deepEqual(claims[0].stream, claims[1].stream);
      assert.notDeepEqual(claims[2].stream, claims[0].stream);
      assert(claims[2].stream.t < later);
      assert.equal(calls.length, 1);
      assert.deepEqual([calls[0].stream, calls[0].p], [claims[0].stream, 0n]);
      await h.checkEffects([1, 1, 0]);
    },
    async marked_410_after_invisible_delivery_through_reopen(h) {
      const fault = faultAfterCommit('lost');
      const a = await h.client('http', {fetch: fault.fetch});
      const answer = a.client.callHttp(want[0], bump(21));
      const key = await committedKey(fault);
      await a.client.close();
      fault.release();
      assert.deepEqual(await answer, unknown);
      await h.checkEffects([1, 0, 0]);
      await h.start();
      await h.evict(key);
      const replayed = Promise.withResolvers();
      const reopened = await h.client('http', {fetch: fault.fetch, onPublication: unit => { if (unit.fates?.length) replayed.resolve(unit.fates[0].outcome); }, ready: false});
      assert.deepEqual(await replayed.promise, unknown);
      assert.equal(reopened.client.state, 'Ready');
      assertMarkedRetry(fault, key);
      const fresh = await h.client('http', {fetch: fault.fetch});
      assert.deepEqual(await fresh.client.callHttp(want[0], bump(23)), {
        tag: 'Returned', value: {status: 201, body: '23', applicationError: false, committed: true, replayed: false},
      });
      assert.equal(fault.posts.length, 3);
      assert.notEqual(fault.posts[2], key);
      await h.checkEffects([1, 1, 1]);
    },
    async unmarked_503_after_commit(h) {
      const fault = faultAfterCommit('503');
      const retry = Promise.withResolvers();
      const disconnected = Promise.withResolvers();
      const clock = {
        now: Date.now,
        random: () => 0.5,
        set(fn, ms) {
          if (ms < 1000) { retry.resolve(); return undefined; }
          return setTimeout(fn, ms);
        },
        clear: clearTimeout,
      };
      const a = await h.client('http', {
        fetch: fault.fetch, clock, followPlace: true,
        watch: state => { if (state === 'Backoff') disconnected.resolve(); },
      });
      const answer = a.client.callHttp(want[0], bump(21));
      const key = await committedKey(fault);
      fault.release();
      await Promise.race([
        retry.promise,
        answer.then(result => assert.fail(`unmarked 503 settled the call: ${JSON.stringify(result)}`)),
      ]);
      await h.checkEffects([1, 0, 0]);
      await disconnected.promise;
      await h.start();
      await h.evict(key);
      a.client.reconnect();
      assert.deepEqual(await answer, unknown);
      assert.equal(a.client.state, 'Ready');
      assertMarkedRetry(fault, key);
      await h.checkEffects([1, 1, 0]);
    },
  };

  if (only !== undefined) assert(Object.hasOwn(tests, only), `unknown recovery law ${only}`);
  for (const [name, test] of Object.entries(tests)) {
    if (only !== undefined && name !== only) continue;
    const directory = join(name, 'disk');
    await mkdir(directory, {recursive: true});
    const quota = !['fresh_installations_share_caller', 'concurrent_same_caller_bridge',
      'full_credit_batch', 'ordered_hold_forty_ledger', 'reopen_with_forty_pending_positions',
      'queue_exactly_once_in_order'].includes(name);
    const clients = [];
    let place;
    const stop = async () => {
      if (!place) return;
      const current = place;
      place = undefined;
      await current.stop();
    };
    const h = {
      ws: () => place.ws,
      http: () => place.http,
      start: async mode => {
        const large = ['ordered_chunked_recovery', 'argument_limit_before_numbering', 'last_credit_for_large_arguments'].includes(name);
        place = await startPlace(executable, mode ?? (large ? 'large' : quota ? 'quota-one' : 'serve'), directory);
      },
      stop,
      client: async (label, options = {}) => {
        const {fetch, ready = true, followPlace = false, memory = false, watch, tap, ...callbacks} = options;
        const transport = followPlace ? {
          socket: (_url, protocol) => new WebSocket(place.ws, protocol),
          http: {url: place.http, fetch: (url, request) => fetch(new URL(url.pathname, place.http), request)},
        } : {http: {url: place.http, fetch}};
        const storage = memory ? new runtime.MemoryStorage() : new runtime.NodeStorage(join(name, label));
        const opts = {url: place.ws, frame: Frame, wants: want, kinds: kind, identity, storage, ...callbacks, ...transport};
        const opened = tap ? await runtime.tap.open(opts, tap) : {client: await runtime.Client.open(opts)};
        const {client} = opened;
        clients.push(client);
        if (watch) client.observeState(watch);
        if (ready) await client.whenReady();
        const {call} = bind(client);
        return {
          client, storage, tap: opened.tap, bump: (value, options) => call.modules.runner.entries.recovery_bump({value}, options),
          prompt: bytes => call.modules.runner.entries.recovery_prompt(bytes),
          append: (value, options) => call.modules.runner.entries.recovery_append({value}, options),
          double: value => call.modules.runner.entries.recovery_double({value}), echo: value => call.modules.runner.entries.recovery_echo({value}),
        };
      },
      cli: async (value, stream) => {
        const {stdout} = await exec(compiler, [
          'call', executable, '--url', place.ws, '--set', 'place.n_place=1048576',
          ...(stream ? ['--stream', stream] : []), '--', 'runner/recovery_bump', '--value', String(value),
        ]);
        return JSON.parse(stdout);
      },
      evict: async key => {
        assert.match(key, /^"[a-f0-9]{32}\.0"$/);
        const birth = BigInt('0x' + key.slice(1, 17));
        const next = BigInt(Date.now());
        assert(next > birth, 'the evicting call has a later birth');
        assertCliReturned(await h.cli(22, word(next) + word(0n)), 22);
      },
      checkPrompt: async expected => {
        const {stdout} = await exec(executable, ['prompt', directory], {encoding: 'buffer', maxBuffer: 8 * 1024 * 1024});
        assert.deepEqual(stdout, Buffer.from(expected));
      },
      checkEffects: async expected => {
        await stop();
        const {stdout} = await exec(executable, ['inspect', directory]);
        assert.deepEqual(stdout.trim().split('\n').map(Number), expected);
      },
    };
    try {
      await h.start();
      await test(h);
      console.error(`client ${name}: PASS`);
    } finally {
      try { for (const client of clients) await client.close(); }
      finally { await stop(); }
    }
  }
}
