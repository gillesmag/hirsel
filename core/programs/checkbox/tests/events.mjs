// E6 oracle: DESIGN §1 and the 3718 version-v transcript. A Complete carries
// the unit value and cannot carry occurrences. A commit can deliver equal payloads twice.
export async function eventBatches({Client, MemoryStorage, Frame, bind, want, kind, stub, signals}) {
  function equal(actual, expected) {
    if (JSON.stringify(actual) !== JSON.stringify(expected)) {
      throw new Error(`Expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
    }
  }
  const history = [];
  const ids = [];
  const sockets = [];
  const none = {tag: 'None'};
  const some = value => ({tag: 'Some', value});
  const bytes = (...values) => Uint8Array.of(...values);
  const caller = {issuer: 2, subject: bytes(1)};
  const batch = (version, groups, outcomes = []) => ({tag: 'Batch',
    values: [BigInt(version), {tag: 'Holder'}, 0n, groups, outcomes, []]});
  const rows = bit => [{
    slot: 0, key: bytes(0, 0, 0, 1, 0, 0, 0, 0),
    value: some(bytes(64, 0, 0, 0, bit, ...new Uint8Array(63))),
  }];
  const complete = (sub, bit) => ({tag: 'Complete', values: [sub, bytes(), rows(bit), []]});
  const delta = (sub, events, bit) => ({tag: 'Delta', values: [sub, none, rows(bit), events, []]});
  const emit = (socket, frame) => {
    const encoded = Frame.encode(frame);
    queueMicrotask(() => socket.onmessage({data: encoded.slice().buffer}));
  };
  let sent;
  const callSent = new Promise(resolve => { sent = resolve; });
  const early = [];
  const hello = Promise.withResolvers();
  const socket = () => {
    const epoch = BigInt(sockets.length + 1);
    const opened = {
      bufferedAmount: 0,
      send(data) {
        const frame = Frame.decode(data);
        if (frame.tag === 'Hello') {
          const welcome = () => {
            const {calls, byte_count} = frame.values[2];
            emit(opened, {tag: 'Welcome', values: [caller, epoch,
              {calls: BigInt(calls), byte_count, share_calls: calls, share_bytes: byte_count}, 65536,
              65536n, bytes(), 'test', 1048576n, 14000000n, 5184000000n, {hi: 0n, lo: 0n}, 0]});
            for (const entry of frame.values[1].keys()) {
              emit(opened, {tag: 'Placed', value: {tag: 'Ready', value: entry}});
            }
          };
          if (epoch === 1n) hello.resolve(welcome);
          else welcome();
        }
        if (frame.tag === 'Subscribe') ids.push(frame.values[0]);
        if (frame.tag === 'Window' && frame.values[1].calls > 0) {
          const [, demand, spentCalls, spentBytes] = frame.values;
          emit(opened, {tag: 'Credit', values: [epoch, {
            calls: spentCalls + BigInt(demand.calls), byte_count: spentBytes + demand.byte_count,
            share_calls: demand.calls, share_bytes: demand.byte_count,
          }]});
        }
        if (frame.tag === 'Call') {
          const outcomes = [];
          for (const call of frame.values[0]) {
            if (call.arg[0] === 3) sent(call);
            else {
              early.push(call.arg[0]);
              outcomes.push({stream: call.stream, p: call.p,
                outcome: {tag: 'Returned', value: bytes(0, 0, 0, 0, 1)}});
            }
          }
          if (outcomes.length) emit(opened, batch(0, [], outcomes));
        }
      },
      close() {},
    };
    sockets.push(opened);
    queueMicrotask(() => opened.onopen());
    return opened;
  };
  const settle = async () => {
    await new Promise(resolve => setTimeout(resolve, 0));
  };
  const client = await Client.open({url: 'ws://test', frame: Frame, wants: want, kinds: kind, stubs: stub,
    storage: new MemoryStorage(), socket, credential: async () => bytes(...new Uint8Array(16)),
    open: {required: [{tag: 'SessionMemory'}], hard: {bytes: 65536n, work: 8192n},
      reserve: {bytes: 1024n, work: 256n}},
    clock: {now: () => Date.now(), random: () => 0.99,
      set: (fn, ms) => setTimeout(fn, ms), clear: id => clearTimeout(id)},
  });
  // A listener's throw reaches the host as an uncaught error and never interrupts delivery.
  const uncaught = error => history.push(['diagnostic', String(error)]);
  if (globalThis.process?.on) process.on('uncaughtException', uncaught);
  else addEventListener('error', event => { event.preventDefault(); uncaught(event.error); });
  try {
    const api = bind(client);
    const first = api.call.modules.main.entries.toggle(4).catch(error => ({tag: error.code}));
    const second = api.call.modules.main.entries.toggle(5).catch(error => ({tag: error.code}));
    const expired = api.call.modules.main.entries.toggle(6, {deadlineMs: 1}).catch(error => ({tag: error.code}));
    const overflow = client.call(want[kind.indexOf('transact')], new Uint8Array(65536), () => undefined);
    equal(await overflow.then(() => 'Accepted', error => error.code), 'CallQueueFull');
    equal(await expired, {tag: 'Refused', value: {tag: 'Deadline'}});
    equal(early, []);
    (await hello.promise)();
    await client.whenReady();
    equal((await Promise.all([first, second])).map(outcome => outcome.tag), ['Returned', 'Returned']);
    equal(early, [4, 5]);
    const row = sub => sub.get('chunks', 0).value?.value.value[0];
    let board;
    const adapter = signals(client, {previews: {'main/toggle': (index, projection) => {
      const data = new Uint8Array(64);
      data[0] = 8;
      equal(index, 3);
      projection.put(board, 'chunks', 0, {slot: 'chunks', key: 0, value: some(data)});
    }}});
    const left = api.subscribeDecoded.modules.main.entries.board(undefined);
    board = adapter.track(left, (sub, change) => history.push(['change', row(sub) ?? null, !!change.invalidated]));
    const other = api.subscribeDecoded.modules.main.entries.board(undefined);
    client.observe(unit => {
      if (unit.tag === 'Batch') {
        for (const {handle, occurrence: {version, order, payload}} of unit.events) {
          if (handle === left.id) history.push(['event', Number(version), order, payload.index, payload.checked, row(board), row(other)]);
          if (handle === other.id) history.push(['second', order]);
        }
        if (unit.version !== undefined) history.push(['batch', Number(unit.version)]);
      }
      if (unit.tag === 'Gap' && unit.events.includes(left.id)) history.push(['gap', Number(unit.after), board.value().tag]);
    });
    client.observe(unit => {
      if (unit.tag === 'Batch' && unit.events.length && unit.version === 2n) throw new Error('event observer failure');
    });
    await settle();
    equal(ids.length, 2);
    emit(sockets[0], batch(1, ids.map(id => complete(id, 0))));
    await settle();
    equal(board.value().tag, 'Ready');
    equal(board.value().value, undefined);
    history.length = 0;

    const call = api.call.modules.main.entries.toggle(3);
    equal(history, [['change', 8, false]]);
    const held = await Promise.race([callSent, call.then(() => { throw new Error('reply before send'); })]);
    history.length = 0;

    const toggled = bytes(3, 0, 0, 0, 1);
    const payloads = [{order: 0, payload: toggled}, {order: 1, payload: toggled}];
    emit(sockets[0], batch(2, [delta(ids[1], payloads, 8), delta(ids[0], payloads, 8)],
      [{stream: held.stream, p: held.p, outcome: {tag: 'Returned', value: bytes(0, 0, 0, 0, 1)}}]));
    equal((await call).tag, 'Returned');
    await settle();
    equal(history.filter(([type]) => type !== 'diagnostic'), [
      ['event', 2, 0, 3, true, 8, 8], ['second', 0],
      ['event', 2, 1, 3, true, 8, 8], ['second', 1], ['batch', 2],
    ]);
    equal(history.filter(([type]) => type === 'diagnostic').map(([, message]) => message.includes('event observer failure')), [true]);

    history.length = 0;
    emit(sockets[0], {tag: 'Reset', values: [3n, {tag: 'Holder'}, 0n, [], []]});
    await settle();
    equal(history, [['change', null, true], ['gap', 2, 'Pending']]);
    equal(ids.length, 4);
    emit(sockets[0], batch(3, ids.slice(2).map(id => complete(id, 8))));
    await settle();
    equal(history.slice(2), [['change', 8, false], ['batch', 3]]);

    history.length = 0;
    sockets[0].onclose({code: 1006});
    await settle();
    equal(client.state, 'Backoff');
    equal(history, [['change', null, true], ['gap', 3, 'Pending']]);
    client.reconnect();
    await settle();
    await client.whenReady();
    equal(sockets.length, 2);
    equal(ids.length, 6);
    emit(sockets[1], batch(3, ids.slice(4).map(id => complete(id, 8))));
    await settle();
    equal(history.filter(([type]) => type === 'event' || type === 'second'), []);

    history.length = 0;
    const malformed = [payloads[0], {order: 1, payload: bytes(3, 0, 0, 0, 2)}];
    emit(sockets[1], batch(4, [delta(ids[4], payloads, 0), delta(ids[5], malformed, 0)]));
    await settle();
    equal(client.state, 'Incompatible');
    equal(history.filter(([type, value, invalidated]) => type === 'event' || type === 'second' || type === 'batch' ||
      (type === 'change' && !invalidated)), []);
    equal(history.find(([type]) => type === 'gap'), ['gap', 3, 'Pending']);
  } finally {
    await client.close();
  }

  let credentials = 0, attempts = 0;
  const denied = await Client.open({url: 'ws://test', frame: Frame, wants: want, kinds: kind,
    storage: new MemoryStorage(),
    credential: async () => { credentials++; return bytes(...new Uint8Array(16)); },
    socket() {
      attempts++;
      const socket = {
        close() {},
        send(data) {
          equal(Frame.decode(data).tag, 'Hello');
          queueMicrotask(() => socket.onclose({code: 4403}));
        },
      };
      queueMicrotask(() => socket.onopen());
      return socket;
    },
  });
  try {
    const refusal = await denied.whenReady().then(() => 'Ready', error => error.code);
    await settle();
    equal([refusal, denied.state, credentials, attempts], ['ConnectDenied', 'ConnectDenied', 1, 1]);
  } finally {
    await denied.close();
  }
}
