import {connect, ok, returned} from './session.js';
import {signals} from './sdk/client/signals.js';

const byId = id => document.getElementById(id);
const status = byId('status');
let api;

function submit(id, run) {
  const element = byId(id);
  const button = element.querySelector('button');
  element.addEventListener('submit', async input => {
    input.preventDefault();
    button.disabled = true;
    try {
      await run();
    } catch (error) {
      status.textContent = error.message;
    } finally {
      button.disabled = false;
    }
  });
}

submit('login', async () => {
  const session = await connect(location.origin, byId('token').value.trim());
  api = session.api;
  byId('token').value = '';
  byId('login').hidden = true;
  byId('workspace').hidden = false;
  status.textContent = 'Signed in.';
  const notes = api.subscribeDecoded.main.notes(undefined);
  signals(session.client).track(notes, sub => {
    const notes = sub.rows('notes');
    if (notes.tag !== 'Ready') {
      byId('notes').replaceChildren();
      return;
    }
    const rows = notes.value.flatMap(row => {
      if (row.value.tag !== 'Some') return [];
      const item = document.createElement('li');
      item.textContent = `${row.key}. ${row.value.value.text} (${row.value.value.owner})`;
      return [item];
    });
    byId('notes').replaceChildren(...rows);
  });
});

submit('edit', async () => {
  const id = byId('number').valueAsNumber;
  ok(returned(await api.call.main.write_note({id, text: byId('note').value})));
  status.textContent = `Saved note ${id}.`;
});
