// Laws of the Tap build (`@hirsel/client/tap`) on the scripted peer. Expected values come from
// DESIGN step 4 and CAP-9: what a recording may hold, what an Observe handle may read, and which
// repro grade a capture supports.
import assert from 'node:assert/strict';

const hex = bytes => Buffer.from(bytes).toString('hex');
export const tapLawNames = ['tap_recording_redacts_and_grades', 'tap_metadata_ring_names_its_holes', 'tap_observe_denies'];

export function tapLaws({runtime, setup, ready, settle, want, bytes, returned}) {
  const tests = {};
  const secret = Uint8Array.from([0xc7, 0x5e, 0xc2, 0xe7, 0x9a, 0x3d, 0x41, 0xb6, 0x08, 0xf1, 0x6c, 0xd3, 0x27, 0x8e, 0x55, 0xa9]);
  const answerAll = server => { server.onCall = (item, socket) => server.answer(socket, item.stream, item.p, returned(item.arg[0])); };

  // Bugs: a payload recording carries the credential the host supplied; a capture with a missing entry, start or
  // capture level still claims Grade 1; a client capture claims Grade 2 or 3 by itself.
  // Oracle: the credential the host supplied, and the grade table of DESIGN step 4.
  tests.tap_recording_redacts_and_grades = async () => {
    const {tap} = runtime;
    const h = await setup(undefined, {tap: {capture: 'payload'}, credential: async () => secret, prepare: answerAll});
    await ready(h);
    assert.deepEqual(await h.client.call(want, bytes(7), x => x), returned(7));
    const recording = h.tap.recording(), text = JSON.stringify(recording);
    assert(!text.includes(hex(secret)), 'the recording holds no credential bytes');
    assert(recording.redactions.some(({field}) => field === 'Completed.Credential'), 'the withheld credential is listed');
    assert.equal(recording.scope.place, 'ws://scripted');

    const whole = tap.exportRepro(recording);
    assert.equal(whole.grade, 1);
    assert.deepEqual(whole.projection.projection.pending, [], 'the answered call is no longer pending');
    assert.equal(whole.world.tag, 'Unsupported');
    assert.equal(whole.serving.tag, 'Unsupported', 'a client capture alone never reaches Grade 3');

    const world = {fixture: 'store.fixture', driver: 'driver.json', verdict: 'Pass', concurrentWriters: 'Missing'};
    const scenario = tap.exportRepro(recording, {world});
    assert.equal(scenario.grade, 2);
    assert.equal(scenario.world.concurrentWriters, 'Missing', 'missing concurrent writers stay labelled');
    assert.equal(tap.exportRepro(recording, {world: {...world, fixture: ''}}).grade, 1, 'no fixture, no Grade 2');
    assert.equal(tap.exportRepro(recording, {world: {...world, verdict: ''}}).grade, 1, 'no sim.world verdict, no Grade 2');
    assert.equal(tap.exportRepro(recording, {serving: {tape: 'tape-1', verdict: 'Match'}}).grade, 3);
    assert.equal(tap.exportRepro(recording, {serving: {tape: 'tape-1', verdict: ''}}).grade, 1, 'a tape without its replay verdict is not Grade 3');

    const dropped = recording.entries[Math.floor(recording.entries.length / 2)].sequence;
    const cut = tap.exportRepro({...recording, entries: recording.entries.filter(entry => entry.sequence !== dropped)}, {world});
    assert.equal(cut.grade, 0);
    assert.equal(cut.world.tag, 'Unsupported', 'a capture with holes supports no scenario');
    assert.deepEqual(cut.projection.holes.map(({from}) => from), [dropped + 1], 'the timeline names where the suffix breaks');
    const late = tap.replay({...recording, entries: recording.entries.slice(3)});
    assert.deepEqual([late.tag, late.holes], ['Partial', [{from: 0, to: 2, reason: 'MissingStart'}]]);
    const withheld = tap.replay({...recording, lost: [{from: 4, to: 5, reason: 'Unencodable'}]});
    assert.deepEqual([withheld.tag, withheld.holes], ['Partial', [{from: 4, to: 5, reason: 'Unencodable'}]]);
  };

  // Bugs: a metadata capture holds argument or reply bytes; ring overflow drops entries without
  // saying which. Oracle: the argument and reply bytes sent, and the sequence numbers 0..next.
  tests.tap_metadata_ring_names_its_holes = async () => {
    const h = await setup(undefined, {tap: {ring: 4}, prepare: server => {
      server.onCall = (item, socket) => server.answer(socket, item.stream, item.p, {tag: 'Returned', value: secret});
    }});
    await ready(h);
    assert.deepEqual(await h.client.call(want, secret.slice().reverse(), x => x), {tag: 'Returned', value: secret});
    const recording = h.tap.recording(), text = JSON.stringify(recording);
    assert(!text.includes(hex(secret)) && !text.includes(hex(secret.slice().reverse())), 'metadata capture holds no payload bytes');
    assert.equal(recording.entries.length, 4);
    assert.deepEqual(recording.entries.map(entry => entry.sequence), [4, 3, 2, 1].map(back => recording.next - back));
    assert.deepEqual(recording.lost, [{from: 0, to: recording.next - 5, reason: 'Evicted'}]);
    const repro = h.tap.exportRepro({world: {fixture: 'store.fixture', driver: 'driver.json', verdict: 'Pass', concurrentWriters: 'Recorded'}});
    assert.equal(repro.grade, 0, 'a metadata capture exports a partial timeline only');
    assert.deepEqual(repro.projection.holes.map(({reason}) => reason), ['CaptureLevel', 'Evicted']);
  };

  // Bugs: an Observe handle reads a private entry's pending call, arguments it was not granted,
  // credentials or storage arguments; raises the capture level; or reaches a way to call.
  // Oracle: the grant.
  tests.tap_observe_denies = async () => {
    const hidden = {...want, identity: bytes(9)};
    const h = await setup(undefined, {tap: {capture: 'payload'}, wants: [want, hidden], kinds: ['transact', 'transact'],
      credential: async () => secret});
    await ready(h);
    const open = h.client.call(want, bytes(7), x => x), closed = h.client.call(hidden, secret, x => x);
    void open.catch(() => {}); void closed.catch(() => {});
    await settle();
    const observe = h.tap.observe({entries: [want], fields: ['state', 'pending']});
    const before = {calls: h.server.calls.length, sent: h.server.sent.length, next: h.tap.recording().next};
    const id = intent => intent.toString(16).padStart(32, '0');

    assert.deepEqual(observe.read({read: 'state'}), {tag: 'Ok', value: {state: h.client.state, next: before.next}});
    const pending = observe.read({read: 'pending'});
    assert.deepEqual(pending.value.intents.map(({intent}) => intent), [id(open.intent)], 'only the granted entry is listed');
    assert.equal(pending.value.withheld, 1);
    assert(!JSON.stringify(pending).includes(id(closed.intent)) && !JSON.stringify(pending).includes(hex(secret)));
    const denied = reason => ({tag: 'Denied', reason});
    assert.deepEqual(observe.read({read: 'pending', arguments: true}), denied('PrivateField'));
    assert.deepEqual(observe.read({read: 'timeline'}), denied('PrivateField'));
    assert.deepEqual(observe.read({read: 'image', handle: 0}), denied('PrivateField'));
    assert.deepEqual(observe.read({read: 'recording'}), denied('PrivateField'));
    assert.deepEqual(observe.read({read: 'credential'}), denied('Credential'));
    assert.deepEqual(observe.read({read: 'storage'}), denied('StorageArguments'));
    assert.deepEqual(observe.read({read: 'state', capture: 'payload'}), denied('CaptureEscalation'));
    assert.deepEqual(observe.read({call: want, arguments: bytes(8)}), denied('Mutation'));
    assert.deepEqual(observe.read({read: 'close'}), denied('Mutation'));
    // The handle is a reader only: one tool, no client, command or credential reachable from it.
    assert.deepEqual([...runtime.tap.Observe.tools], ['read']);
    assert.deepEqual(Reflect.ownKeys(observe), []);
    assert.deepEqual(Reflect.ownKeys(Object.getPrototypeOf(observe)), ['constructor', 'read']);
    assert.deepEqual({calls: h.server.calls.length, sent: h.server.sent.length, next: h.tap.recording().next}, before,
      'no read or denied request reaches the session');

    const images = h.tap.observe({entries: [want], fields: ['images', 'pending', 'arguments']});
    assert.deepEqual(images.read({read: 'image', handle: 77}), denied('PrivateEntry'));
    assert.deepEqual(images.read({read: 'pending', arguments: true}).value.intents.map(({arguments: args}) => args), [hex(bytes(7))]);
    const quiet = await setup(undefined, {tap: {capture: 'metadata'}});
    await ready(quiet);
    assert.deepEqual(quiet.tap.observe({entries: [want], fields: ['pending', 'arguments']}).read({read: 'pending', arguments: true}),
      denied('CaptureEscalation'), 'a reader cannot obtain bytes the host did not capture');
  };
  return tests;
}
