import {Client} from './sdk/client.js';
import {MemoryStorage} from './sdk/memory.js';
import {Frame} from './sdk/codec.js';
import {bind, identity, kind, want} from './sdk/entries.js';

export async function connect(origin, token) {
  const url = new URL('/hirsel', origin);
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  const client = await Client.open({
    url: url.href, frame: Frame, identity, kinds: kind, wants: want,
    storage: new MemoryStorage(),
    credential: async () => new TextEncoder().encode(token),
  });
  try {
    await client.whenReady();
    return {client, api: bind(client)};
  } catch (error) {
    await client.close();
    throw error;
  }
}

export function returned(outcome) {
  if (outcome.tag !== 'Returned') throw new Error(outcome.value?.tag ?? outcome.tag);
  return outcome.value;
}

export function ok(result) {
  if (result.tag !== 'Ok') throw new Error(result.value?.tag ?? 'Request refused');
  return result.value;
}
