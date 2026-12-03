import {Args0, Payload0} from './codec.js';
import type {bind} from './entries.js';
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
entries.subscribeDecoded.main.board(undefined);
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
