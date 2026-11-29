// Oracle-checked fixed transfer cohort client for the bench/store-transfer Place.
import assert from 'node:assert/strict';
import {createHash, randomBytes} from 'node:crypto';
import {createInterface} from 'node:readline';
import {Client} from './client.js';
import {MemoryStorage} from './memory.js';
import {bind, identity, kind, want} from './entries.js';
import {Frame} from './frame.js';

const [portText, accountsText, inflightText] = process.argv.slice(2);
const port = Number(portText);
const accounts = Number(accountsText);
const inflight = Number(inflightText);
assert.ok(Number.isSafeInteger(port) && port > 0 && port <= 65535);
assert.ok(Number.isSafeInteger(accounts) && accounts > 0 && accounts % 2 === 0);
assert.ok(Number.isSafeInteger(inflight) && inflight > 0);
const calls = accounts / 2;
const initial = 1_000_000_000n;

function returned(result: any) {
  assert.equal(result.tag, 'Returned');
  assert.equal(result.value.tag, 'Ok');
  return result.value.value;
}

const input = createInterface({input: process.stdin})[Symbol.asyncIterator]();
const credential = randomBytes(16);
const client = await Client.open({
  url: `ws://127.0.0.1:${port}/hirsel`,
  frame: Frame,
  wants: want,
  kinds: kind,
  identity,
  credential: async () => credential,
  storage: new MemoryStorage(),
});
try {
  await client.whenReady();
  const api = bind(client).call.main as any;
  assert.equal(returned(await api.seed({start: 0, count: accounts, balance: initial})), accounts);
  console.log('ready');
  assert.equal((await input.next()).value, 'start');
  let next = 0;
  let acks = 0;
  await Promise.all(Array.from({length: inflight}, async () => {
    while (next < calls) {
      const from = 2 * next++;
      returned(await api.transfer({from_id: from, to_id: from + 1, amount: 1n}));
      acks++;
    }
  }));
  assert.equal(acks, calls);
  console.log('settled');
  assert.equal((await input.next()).value, 'verify');
  const digest = createHash('sha256');
  for (let id = 0; id < accounts; id++) {
    const balance = returned(await api.get_account(id));
    const expected = initial + (id % 2 ? 1n : -1n);
    assert.equal(balance.tag, 'Some');
    assert.equal(balance.value, expected, `account ${id}`);
    digest.update(`${id}=${balance.value}\n`);
  }
  assert.deepEqual(returned(await api.verify(initial)), {
    count: BigInt(accounts), changed: BigInt(accounts), min: initial - 1n, sum: initial * BigInt(accounts),
  });
  console.log(JSON.stringify({acks, balances_sha256: digest.digest('hex')}));
} finally {
  await client.close();
  await input.return?.();
}
