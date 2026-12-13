import {Args0, Payload0} from './codec.js';
import type {Shape6, bind} from './entries.js';
import {local, replace, type Bound, type Command, type Input, type Scope} from '../client/local.js';
import {openPlace} from './place.js';
import {Frame, type Part} from './protocol/frame.js';
import {StepEffect, StepInput, PullResult} from './protocol/step.js';

const open = StepInput.decode(StepInput.encode({tag: 'Host', value: {tag: 'Open',
  value: {required: [{tag:'SessionMemory'}], hard: {bytes:512n,work:32n}, reserve:{bytes:64n,work:4n}}}}));
const frame = Frame.decode(new Uint8Array());
if (frame.tag === 'Live') {
  const parts: Part[] = frame.value;
  PullResult.encode({tag:'Page', value:{id:1n, unit:{tag:'Room', value:parts}}});
}
StepEffect.encode({operation:1n, request:{tag:'Send', value:frame}});
StepInput.encode({tag:'Completed', values:[1n, {tag:'Time',value:11n}]});
Args0.encode(undefined);
Payload0.encode(17);
const place = await openPlace('/hirsel', {profile: 'dev'});
const entries: ReturnType<typeof bind> = place;
entries.subscribeDecoded.modules.main.entries.board(undefined);
entries.call.modules.a.entries.b(1n);
entries.call.modules.a.modules.b.entries.c(2n);
entries.call.modules['a.b'].entries.c(3n);
entries.call.modules.entries.modules.modules.entries.constructor(4n);
entries.call.modules.__proto__.entries['a/b%%2E'](5n);
// @ts-expect-error A child module is not itself callable.
entries.call.modules.a.modules.b(1n);
// @ts-expect-error An entry has no nested module dictionary.
entries.call.modules.a.entries.b.modules;
// @ts-expect-error No alias for the previous generated API.
entries.call.a.b(1n);
const stop: () => void = place.observeState((state, code) => { void state; void code; });
stop();
const opened: Promise<void> = place.whenOpen();
const intents = place.pending();
const withArgs = place.pending('arguments');
const argsBytes: Uint8Array | undefined = withArgs[0]?.arguments;
void opened;
void intents;
void argsBytes;
await place.acknowledge(0n);
// @ts-expect-error pending without 'arguments' hides raw argument bytes.
place.pending()[0]?.arguments;
// @ts-expect-error pending only accepts 'arguments'.
place.pending('args');
// @ts-expect-error openPlace has no state callback; state comes from observeState.
await openPlace('/hirsel', {profile: 'dev', onState: () => {}});
// @ts-expect-error An option openPlace does not know is refused.
await openPlace('/hirsel', {profile: 'dev', timeCall: true});
// @ts-expect-error A host closure cannot cross the step boundary.
StepInput.encode({tag:'Host', value: () => open});
// @ts-expect-error Operation IDs must preserve all 64 bits.
StepEffect.encode({operation:1, request:{tag:'Send',value:frame}});
const cards = entries.subscribeDecoded.modules.kanban.entries.cards;
const moveCard = entries.call.modules.kanban.entries.move_card;
const cardsKey: 'kanban/cards' = cards.entry.key;
const moveKey: 'kanban/move_card' = moveCard.entry.key;
const pinned: bigint | undefined = cards.entry.retention.tag === 'Pinnable' ? cards.entry.retention.maxBytes : undefined;
const command: Command<bigint> = moveCard;
void cardsKey;
void moveKey;
void pinned;
const cardsDisclosed: Shape6['slots']['cards']['disclosed'] = true;
// @ts-expect-error An opaque slot's shape is not disclosed.
const commentsDisclosed: Shape6['slots']['comments']['disclosed'] = true;
void cardsDisclosed;
void commentsDisclosed;
const view = local(cards(undefined), [replace(command, 'cards', id => id, (row: string) => ({tag: 'Ok', value: row}))]);
const upper: Bound<bigint> = {tag: 'Excluded', key: 9n};
const window = (scope: Scope<Shape6>, lo: bigint): Input<number> =>
  scope.range('cards', {tag: 'Included', key: lo}, upper).map(rows => rows.length);
view.read(window, 1n);
view.read(scope => scope.point('cards', 1n), undefined);
view.read(scope => scope.rows('comments'), undefined);
const stored: Promise<void> | undefined = moveCard(1n).stored;
void stored;
// @ts-expect-error An opaque slot discloses no boundaries, so it answers no point read.
view.read(scope => scope.point('comments', 1n), undefined);
// @ts-expect-error An opaque slot answers no range read.
view.read(scope => scope.range('comments', {tag: 'Unbounded'}, {tag: 'Unbounded'}), undefined);
// @ts-expect-error A query scope names only its declared slots.
view.read(scope => scope.rows('membership'), undefined);
// @ts-expect-error A point read takes the slot's key type.
view.read(scope => scope.point('cards', 'one'), undefined);
// @ts-expect-error A stub's entry descriptor cannot be replaced.
cards.entry = cards.entry;
// @ts-expect-error A descriptor's fields are immutable.
cards.entry.retention = {tag: 'Cached'};
// @ts-expect-error A call entry declares no read surface.
void moveCard.entry.slots;
