import type {bind} from './generated/entries.js';
import {signals, type Projection} from './client/signals.js';

type Api = ReturnType<typeof bind>;
type Items = ReturnType<Api['subscribeDecoded']['packed_consumer']['packed_rows']>;
type Adapter = ReturnType<typeof signals>;
type Types = NonNullable<Items['__subscriptionTypes']>;
type Change = import('./client/live.js').Change<Types['value'], Types['slots']>;

export function watchItem(adapter: Adapter, api: Api, id: bigint,
  display: (sub: Items, change: Change, text: string) => void) {
  const committed = api.subscribeDecoded.modules.packed_consumer.entries.packed_rows(undefined);
  return adapter.track(committed, (sub, change) => {
    if (change.invalidated) return display(sub, change, 'Reconnecting');
    const item = sub.get('items', id);
    const items = sub.map('items');
    if (items.tag === 'Ready' && item.tag === 'Ready' && item.value?.value.tag === 'Some') {
      const {title, done} = item.value.value.value;
      display(sub, change, `${title}: ${done ? 'done' : 'open'} (total: ${items.value.size})`);
    }
  });
}

/** The `packed_consumer/packed_recovered` preview: the item shows reopened until the call settles. */
export function reopenItem(sub: Items, id: bigint) {
  return (projection: Projection) => {
    const item = projection.get(sub, 'items', id);
    if (item?.value.tag === 'Some') {
      projection.put(sub, 'items', id, {...item, value: {tag: 'Some', value: {...item.value.value, done: false}}});
    }
  };
}
