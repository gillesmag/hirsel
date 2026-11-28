import {connect, ok, returned} from './session.js';

const byId = id => document.getElementById(id);
const status = byId('status');
let api;

function action(id, event, run) {
  const element = byId(id);
  const button = event === 'submit' ? element.querySelector('button') : element;
  element.addEventListener(event, async input => {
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

action('login', 'submit', async () => {
  ({api} = await connect(location.origin, byId('token').value.trim()));
  byId('token').value = '';
  byId('login').hidden = true;
  byId('workspace').hidden = false;
  status.textContent = 'Signed in.';
  api.subscribeDecoded.main.notes(undefined, sub => {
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

action('edit', 'submit', async () => {
  const id = byId('number').valueAsNumber;
  ok(returned(await api.call.main.write_note({id, text: byId('note').value})));
  status.textContent = `Saved note ${id}.`;
});

action('upload', 'submit', async () => {
  const file = byId('file').files[0];
  if (!file || file.size === 0 || file.size > 4096) throw new Error('Choose a file of 1 to 4,096 bytes.');
  ok(returned(await api.call.blobs.upload(new Uint8Array(await file.arrayBuffer()))));
  status.textContent = 'Blob uploaded.';
});

action('download', 'click', async () => {
  const bytes = ok(returned(await api.call.blobs.download(undefined)));
  const url = URL.createObjectURL(new Blob([bytes]));
  const link = document.createElement('a');
  link.href = url;
  link.download = 'sample.bin';
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  status.textContent = `Downloaded ${bytes.length} bytes.`;
});
