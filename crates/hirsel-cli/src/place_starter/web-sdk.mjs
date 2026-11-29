import {cpSync, mkdirSync, readdirSync} from 'node:fs';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

const client = dirname(fileURLToPath(import.meta.resolve('@hirsel/client/live')));
const destination = 'web/sdk';
mkdirSync(destination, {recursive: true});
for (const name of readdirSync(client)) {
  if (name === 'protocol' || (name.endsWith('.js') && name !== 'node.js' && name !== 'durable-browser.js')) {
    cpSync(join(client, name), join(destination, name), {recursive: true});
  }
}
