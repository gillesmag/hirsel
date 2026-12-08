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
    const ws = new WebSocket(url, protocol);
    ws.binaryType = 'arraybuffer';
    const socket = {
      send(data) {
        sends?.(frame.decode(new Uint8Array(data)));
        ws.send(data);
      },
      close: (code, reason) => ws.close(code, reason),
    };
    ws.onopen = event => socket.onopen?.(event);
    ws.onclose = event => socket.onclose?.(event);
    ws.onerror = event => socket.onerror?.(event);
    ws.onmessage = event => {
      const deliver = () => socket.onmessage?.(event);
      if (receives) receives(frame.decode(new Uint8Array(event.data)), deliver);
      else deliver();
    };
    return socket;
  };
}

export function outcomes(frame) {
  if (frame.tag === 'Batch') return frame.values[4];
  if (frame.tag === 'Reset') return frame.values[3];
  return [];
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
    // Only a stored (transact) call consumes its position: the compute and granted calls
    // after the first bump go at p1 and leave it for the second bump (STORE-SPEC §1.8 P1).
    async positions_move_only_on_stored_calls(h) {
      const calls = [];
      const a = await h.client('mixed', {
        socket: observedSocket(Frame, frame => { if (frame.tag === 'Call') for (const item of frame.values[0]) calls.push([item.p, item.slot]); }),
      });
      assert.deepEqual(await a.bump(21), returned(21));
      assert.deepEqual(await within(a.double(5), 'compute'), answered(10));
      assert.deepEqual(await within(a.echo(7), 'granted'), answered(7));
      assert.deepEqual(await within(a.bump(22), 'second stored call'), returned(22));
      assert.deepEqual(calls, [[0n, 0], [1n, 1], [1n, 2], [1n, 0]]);
      await h.checkEffects([1, 1, 0]);
    },
    // A granted body may have run once its Call was delivered, and nothing is stored to
    // dedup a re-send, so a lost attempt ends LocallyUnknown and is never sent again.
    async granted_lost_attempt_is_not_resent(h) {
      const calls = [];
      let dropped = false;
      const back = Promise.withResolvers();
      const a = await h.client('granted', {
        watch: state => { if (dropped && state === 'Ready') back.resolve(); },
        socket: (url, protocol) => {
          const socket = observedSocket(Frame, frame => {
            if (frame.tag === 'Call') for (const item of frame.values[0]) calls.push([item.p, item.slot]);
          }, (frame, deliver) => {
            if (!dropped && outcomes(frame).some(row => row.p === 1n)) { dropped = true; socket.close(); }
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
      assert.deepEqual(calls, [[0n, 0], [1n, 2], [1n, 0]]);
      await h.checkEffects([1, 1, 0]);
    },
    // Q1 (CLIENT-SPEC §6). Bug: an intent submitted with no connection is lost when its process
    // ends, runs twice when its reply is lost, or overtakes an earlier intent of its queue.
    // Oracle: the Place's own effect counters and the submission order.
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
        // The first reply is lost with its connection, so the head of one queue is sent again.
        socket: (url, protocol) => {
          const socket = observedSocket(Frame, undefined, (frame, deliver) => {
            if (!dropped && outcomes(frame).length) { dropped = true; socket.close(); }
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
        socket: (url, protocol) => observedSocket(Frame, frame => {
          if (frame.tag === 'Call') sent.push(...frame.values[0]);
        }, (frame, deliver) => {
          const rows = outcomes(frame);
          if (rows.length === 0) { deliver(); return; }
          for (const {stream, p, outcome} of rows) committed.set(word(stream.t) + word(stream.n) + '.' + p, outcome);
          if (committed.size === count) invisible.resolve();
        })(url, protocol),
      });
      const first = values.map((value, i) => a.bump(value, {queue: String(i)}));
      await within(invisible.promise, 'forty durable replies withheld from the client');
      const persisted = await a.storage.read();
      assert.equal(sent.length, count);
      assert.equal(Object.values(persisted.streams).filter(record => record.pending?.inflight).length, count);
      await a.client.close();
      assert.deepEqual(await Promise.all(first), values.map(() => unknown));
      await h.checkEffects([20, 20, 0]);
      await h.start();
      const recovered = [], replayed = [], complete = Promise.withResolvers();
      await h.client('window', {
        ready: false,
        socket: observedSocket(Frame, frame => {
          if (frame.tag === 'Call') replayed.push(...frame.values[0]);
        }, (frame, deliver) => {
          for (const {stream, p, outcome} of outcomes(frame)) {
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
    // Bug: an Observe handle on one session can act for, or see into, a Drive session bound with
    // another credential. Oracle: the Drive's own answer, and the Place's effect counters.
    async observe_beside_a_drive_call(h) {
      const a = await h.client('observed', {tap: {capture: 'payload'}});
      const observe = a.tap.observe({entries: [want[0]], fields: ['state', 'pending']});
      const before = observe.read({read: 'state'});
      // The Drive is a second process with its own session, bound by the credential only it holds.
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
        socket: observedSocket(Frame, undefined, (frame, deliver) => {
          if (outcomes(frame).length) captured.resolve(deliver);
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
      const calls = [], answers = [];
      const a = await h.client('old', {
        socket: observedSocket(Frame, frame => {
          if (frame.tag === 'Call') for (const item of frame.values[0]) calls.push([item.stream, item.p]);
        }, (frame, deliver) => {
          answers.push(...outcomes(frame).map(row => row.outcome.tag === 'Returned' ? 'Returned' : row.outcome));
          deliver();
        }),
      });
      assert.deepEqual(await a.bump(21), returned(21));
      const [[original, position]] = calls;
      assert.equal(position, 0n);
      // A later retained stream is legal within the Place's five-minute future
      // allowance. Both Welcome samples for the SDK are behind its birth.
      const later = BigInt(Date.now()) + 60000n;
      assertCliReturned(await h.cli(22, word(later) + word(0n)), 22);
      assert.deepEqual(await a.bump(23), historyUnavailable);
      assert.equal(a.client.state, 'Ready', 'a retired stream ends only its own call');
      assert.equal(calls.length, 3);
      assert.deepEqual(calls[1], [original, 1n]);
      const [replacement, remintedPosition] = calls[2];
      assert.notDeepEqual(replacement, original);
      assert(replacement.t < later);
      assert.equal(remintedPosition, 0n);
      assert.deepEqual(answers, ['Returned', historyUnavailable, historyUnavailable]);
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
      // Hold the retry timer across the Place restart. Explicit reconnect
      // will replay the pending POST on the new transport.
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
      'full_credit_batch', 'reopen_with_forty_pending_positions'].includes(name);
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
      start: async () => { place = await startPlace(executable, quota ? 'quota-one' : 'serve', directory); },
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
