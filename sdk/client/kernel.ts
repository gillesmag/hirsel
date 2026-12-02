import {copyWant, indexWants, type FindWant} from './bindings.js';
import {Frame, type StorePosition, type StreamId, type Want, type WindowWant} from './protocol/frame.js';
import type {Option} from './protocol/codec.js';
import type {
  Budget, Capability, Completion, DriverRequest, EndReason, IntentPhase, Open, PendingIntent, Publication,
  PullResult, RecoveryIdentity, Scope, StepEffect, StepInput, StepOutput, StreamState,
} from './protocol/step.js';
import {credential, initialPhase, transition, type Action, type Event, type Phase, type StepContext} from './state.js';

export {Frame} from './protocol/frame.js';
export {Fate, HostCommand, Publication, PullResult, StepEffect, StepInput, StepOutput, clientContractDigest}
  from './protocol/step.js';
export type {Budget, Capability, Completion, DriverRequest, EndReason, Open, PendingIntent, StoreRequest}
  from './protocol/step.js';

const none = {tag: 'None'} as const;
const some = <T>(value: T): Option<T> => ({tag: 'Some', value});
const zero = {bytes: 0n, work: 0n};
const maxU64 = 0xffffffffffffffffn;
const add = (a: Budget, b: Budget) => ({bytes: a.bytes + b.bytes, work: a.work + b.work});
const subtract = (a: Budget, b: Budget) => ({bytes: a.bytes - b.bytes, work: a.work - b.work});
const fits = (required: Budget, cap: Budget) => required.bytes <= cap.bytes && required.work <= cap.work;
const valid = (budget: Budget) =>
  budget.bytes >= 0n && budget.bytes <= maxU64 && budget.work >= 0n && budget.work <= maxU64;

interface Head {
  readonly unit: Publication;
  readonly cost: Budget;
}
interface Operation {
  readonly request: DriverRequest;
  readonly epoch: number;
}
export interface KernelState {
  readonly bindings: StepContext;
  readonly identity: Pick<Scope, 'place' | 'history'>;
  readonly capabilities: readonly Capability['tag'][];
  readonly phase: Phase;
  readonly positionDomain?: Omit<StorePosition, 'version'>;
  readonly bookmark?: StorePosition;
  readonly queue: readonly Head[];
  readonly held: ReadonlyMap<bigint, Budget>;
  readonly charged: Budget;
  readonly page: bigint;
  readonly operation: bigint;
  readonly operations: ReadonlyMap<bigint, Operation>;
  readonly attempt?: bigint;
  readonly lease?: bigint;
  readonly scope?: Scope;
  readonly streams: readonly StreamState[];
  readonly open?: Open;
  readonly ended: boolean;
  readonly order: bigint;
  readonly wants: Want[];
  readonly findWant: FindWant;
  readonly demand: WindowWant;
  readonly handles: ReadonlyMap<number, {id?: number; slot: number; args: Uint8Array}>;
  readonly nextWire: number;
  readonly pending: ReadonlyMap<bigint | string, PendingIntent>;
  // Identity, entry and argument bytes of the calls that are not stored.
  readonly pendingBytes: bigint;
  // The session Caller's stored intents, waiting, dispatched and retained: their count as `work`
  // and their argument bytes. `bounds` limits both (CLIENT-SPEC §6 "Bounds").
  readonly stored: Budget;
  readonly bounds: Budget;
  // The stream whose latest position the host asked for and has no answer to yet. The `Latest`
  // frame goes out when the session is `Ready`, again after each reconnect (CLIENT-SPEC §4).
  readonly latest?: StreamId;
}
export const defaultQueueBounds: Budget = {bytes: 8388608n, work: 1024n};

export function initialState(bindings: StepContext, capabilities: readonly Capability['tag'][], wants: Want[] = [],
  identity: Pick<Scope, 'place' | 'history'> = {place: new Uint8Array(), history: new Uint8Array()},
  bounds: Budget = defaultQueueBounds): KernelState {
  return {bindings, identity, capabilities, phase: initialPhase, queue: [], held: new Map(), charged: zero,
    page: 0n, operation: 0n, operations: new Map(), ended: false,
    order: 0n, wants, findWant: indexWants(wants), demand: {calls: 0, byte_count: 0n, head_bytes: 0},
    handles: new Map(), nextWire: 0, pending: new Map(), pendingBytes: 0n, stored: zero, bounds, streams: []};
}

// These internal inputs carry results of domain validation and session bookkeeping.
// The public driver boundary uses StepInput and StepEffect.
export type KernelEvent =
  | StepInput
  | {tag: 'Phase'; event: Event}
  | {tag: 'Request'; request: DriverRequest}
  | {tag: 'Demand'; value: WindowWant}
  | {tag: 'RetireInstances'}
  | {tag: 'IntentPhases'; updates: readonly {intent: bigint; phase: IntentPhase}[]}
  | {tag: 'Restore'; intent: PendingIntent}
  // Intents that leave `pending` with no Fate: withdrawn before dispatch, or every intent when
  // the session's Caller changes.
  | {tag: 'Forget'; intents?: readonly bigint[]}
  | {tag: 'Offer'; unit: Publication; frame?: Frame; owed?: RecoveryIdentity[]}
  | {tag: 'Overflow'; required: Budget; owed?: RecoveryIdentity[]};

export type SessionAction = (Action & {readonly effect?: StepEffect}) | {tag: 'ReadWelcomeClock'; effect: StepEffect};

export interface Transition extends StepOutput {
  readonly state: KernelState;
  readonly actions: readonly SessionAction[];
  readonly completed?: Completion;
}

function result(state: KernelState, actions: readonly SessionAction[] = [], effects: StepEffect[] = [],
  pull: Option<PullResult> = none, refusal: Option<EndReason> = none, completed?: Completion): Transition {
  return {state, actions, effects, pull, refusal, completed};
}

function advance(state: KernelState, event: Event): Transition {
  const {phase, actions} = transition(state.phase, event, state.bindings);
  const operations = phase.epoch === state.phase.epoch ? state.operations : new Map();
  const attempt = phase.epoch === state.phase.epoch ? state.attempt : undefined;
  const positionDomain = phase.epoch === state.phase.epoch ? state.positionDomain : undefined;
  const bookmark = event.tag === 'PublishedVersion' && event.epoch === phase.epoch &&
    phase.tag === 'Ready' && positionDomain ? {...positionDomain, version: event.version} : state.bookmark;
  state = {...state, phase, operations, attempt, positionDomain, bookmark};
  const effects: StepEffect[] = [];
  const planned: SessionAction[] = [];
  for (const action of actions) {
    let request: DriverRequest | undefined;
    switch (action.tag) {
      case 'OpenSocket': request = {tag: 'Connect'}; break;
      case 'CloseSocket': request = {tag: 'Hangup'}; break;
      case 'ClearSubscriptions': state = retireInstances(state); break;
      case 'RefreshCredential': request = {tag: 'Credential'}; break;
      case 'BindWelcome': {
        const [, , , , , , , , , , store, branch] = action.frame.values;
        state = {...state, positionDomain: {store, branch}};
        request = {tag: 'Storage', value: {tag: 'Acquire', value: {...state.identity, principal: action.frame.values[0]}}};
        break;
      }
      case 'SendHello': {
        const bytes = credential(phase);
        request = {tag: 'Send', value: {tag: 'Hello', values: [bytes ? some(bytes) : none, state.wants,
          state.demand, state.bookmark ? some(state.bookmark) : none]}};
        break;
      }
    }
    if (action.tag === 'BecomeReady' && state.latest) request = {tag: 'Send', value: {tag: 'Latest', value: state.latest}};
    if (request) {
      const next = issue(state, request);
      state = next.state;
      effects.push(...next.effects);
      planned.push({...action, effect: next.effects[0]});
    } else {
      planned.push(action);
    }
  }
  return result(state, planned, effects);
}

function issue(state: KernelState, request: DriverRequest): Transition {
  if (state.operation === maxU64) throw new RangeError('Driver operation IDs exhausted');
  const operation = state.operation + 1n, operations = new Map(state.operations);
  const epoch = state.phase.epoch;
  operations.set(operation, {request, epoch});
  const attempt = request.tag === 'Connect' ? operation : request.tag === 'Hangup' ? undefined : state.attempt;
  return result({...state, operation, operations, attempt}, [], [{operation, request}]);
}

function finish(state: KernelState, operation: bigint, completed: Completion): Transition {
  const pending = state.operations.get(operation);
  if (!pending || pending.epoch !== state.phase.epoch) return result(state);
  const {request, epoch} = pending;
  if (request.tag === 'Credential' && completed.tag !== 'Credential' && completed.tag !== 'Failed') return result(state);
  if (request.tag === 'Clock' && completed.tag !== 'Time' && completed.tag !== 'Failed') return result(state);
  if (request.tag === 'Storage' && request.value.tag === 'Acquire' &&
      completed.tag !== 'Acquired' && completed.tag !== 'Fenced' && completed.tag !== 'Failed') return result(state);
  if (request.tag !== 'Clock' && request.tag !== 'Credential' &&
      !(request.tag === 'Storage' && request.value.tag === 'Acquire') &&
      completed.tag !== 'Done' && completed.tag !== 'Fenced' && completed.tag !== 'Failed') return result(state);
  const operations = new Map(state.operations);
  operations.delete(operation);
  state = {...state, operations};
  if (request.tag === 'Storage') {
    if (request.value.tag === 'Acquire' && completed.tag === 'Acquired') {
      state = {...state, lease: completed.values[0], scope: request.value.value, streams: completed.values[1].streams};
    } else if (completed.tag === 'Done') {
      const storage = request.value;
      if (storage.tag === 'Persist' && storage.value.lease === state.lease) state = {...state, streams: storage.value.streams};
      if (storage.tag === 'Settle' && storage.values[0].lease === state.lease) state = {...state, streams: storage.values[0].streams};
      if (storage.tag === 'Release' && storage.value === state.lease) state = {...state, lease: undefined, streams: []};
    }
  }
  if (request.tag === 'Storage' && request.value.tag === 'Acquire' && state.phase.tag === 'Binding') {
    if (completed.tag === 'Acquired') {
      const next = issue(state, {tag: 'Clock'});
      return result(next.state, [{tag: 'ReadWelcomeClock', effect: next.effects[0]}], next.effects);
    }
    return advance(state, {tag: 'Stop', state: completed.tag === 'Fenced' ? 'Fenced' : 'StorageUnavailable',
      outcome: 'LocallyUnknown'});
  }
  if (request.tag === 'Clock' && state.phase.tag === 'Binding' && completed.tag === 'Time') {
    return advance(state, {tag: 'WelcomeBound', epoch, at: Number(completed.value)});
  }
  if (request.tag === 'Connect') {
    const event: Event = completed.tag === 'Done' ? {tag: 'SocketOpen', epoch} : {tag: 'SocketLost', epoch, code: 1006};
    return advance(state, event);
  }
  if (request.tag === 'Credential') {
    const bytes = completed.tag === 'Credential' && completed.value.tag === 'Some' ? completed.value.value : undefined;
    return advance(state, {tag: 'CredentialResult', epoch, bytes});
  }
  return result(state, [], [], none, none, completed);
}

export function frameCost(frame: Frame): Budget {
  let work = 0;
  if (frame.tag === 'Batch') {
    const [, , , groups, done, local] = frame.values;
    work = done.length + local.length;
    if (groups.length === 0 && local.length === 0) {
      let bytes = 36;
      for (const {outcome} of done) {
        if (outcome.tag !== 'Returned') { bytes = 0; break; }
        bytes += 32 + outcome.value.byteLength;
      }
      if (bytes !== 0) return {bytes: BigInt(bytes), work: BigInt(work)};
    }
    for (const group of groups) {
      work += 1 + group.values[2].length;
      if (group.tag === 'Delta') work += group.values[3].length;
    }
  } else if (frame.tag === 'Reset') {
    work = frame.values[3].length + frame.values[4].length;
  } else if (frame.tag === 'Live') {
    for (const part of frame.value) work += 1 + part.joined.length + part.states.length + part.msgs.length + part.left.length;
  }
  return {bytes: BigInt(Frame.encode(frame).byteLength), work: BigInt(work)};
}

export function frameFits(state: KernelState, frame: Frame): boolean {
  return !!state.open && !state.ended && fits(frameCost(frame), subtract(state.open.hard, state.open.reserve));
}

function owedRecoveries(state: KernelState): RecoveryIdentity[] {
  const scope = state.scope;
  return scope ? state.streams.flatMap(({stream, pending}) => {
    if (pending.tag === 'None') return [];
    const {intent, phase} = pending.value;
    if (phase.tag !== 'Persisted' && phase.tag !== 'Sent') return [];
    return [{scope, intent, position: {stream, p: phase.value}}];
  }) : [];
}

const hexBytes = (bytes: Uint8Array) => Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('');
function intentKey(intent: Uint8Array): bigint | string {
  if (intent.byteLength !== 16) return hexBytes(intent);
  const view = new DataView(intent.buffer, intent.byteOffset, 16);
  return (view.getBigUint64(0) << 64n) | view.getBigUint64(8);
}
const intentBytes = (entry: PendingIntent) => BigInt(entry.intent.byteLength + entry.entry.identity.byteLength + entry.arguments.byteLength);
// A stored intent belongs to a queue; any other call names none.
const isStored = (entry: PendingIntent) => entry.queue.byteLength !== 0;

export function pendingIntents(state: KernelState, includeArguments: boolean) {
  const intents = [...state.pending.values()].sort((a, b) => a.order < b.order ? -1 : a.order === b.order ? 0 : 1);
  return intents.map(({arguments: bytes, ...record}) => {
    const safe = {intent: record.intent.slice(), queue: record.queue.slice(), order: record.order,
      entry: copyWant(record.entry), phase: structuredClone(record.phase)};
    return includeArguments ? {...safe, arguments: bytes.slice()} : safe;
  });
}

// `bounded` is false for an intent restored from storage: it was accepted when it was submitted.
function enqueueIntent(state: KernelState, intent: PendingIntent, bounded: boolean): Transition {
  const key = intentKey(intent.intent);
  if (!state.open || state.ended || state.pending.has(key)) return result(state, [], [], none, some({tag: 'Malformed'}));
  const order = intent.order > state.order ? intent.order : state.order;
  const pending = new Map(state.pending).set(key, intent);
  if (isStored(intent)) {
    const stored = add(state.stored, {bytes: BigInt(intent.arguments.byteLength), work: 1n});
    if (bounded && !fits(stored, state.bounds)) {
      return result(state, [], [], none, some({tag: 'Capacity', value: {required: stored, hard: state.bounds, owed: []}}));
    }
    return result({...state, order, pending, stored});
  }
  const {hard, reserve} = state.open;
  const bytes = state.pendingBytes + intentBytes(intent), count = BigInt(pending.size) - state.stored.work;
  if (bounded && (bytes > hard.bytes - reserve.bytes || count > hard.work - reserve.work)) {
    const reason: EndReason = {tag: 'Capacity', value: {required: {bytes, work: count}, hard, owed: []}};
    return result(state, [], [], none, some(reason));
  }
  return result({...state, order, pending, pendingBytes: bytes});
}
function forget(state: KernelState, keys: Iterable<bigint | string>): KernelState {
  const pending = new Map(state.pending);
  let {pendingBytes, stored} = state;
  for (const key of keys) {
    const intent = pending.get(key);
    if (!intent) continue;
    pending.delete(key);
    if (isStored(intent)) stored = subtract(stored, {bytes: BigInt(intent.arguments.byteLength), work: 1n});
    else pendingBytes -= intentBytes(intent);
  }
  return {...state, pending, pendingBytes, stored};
}
function capacityEnd(state: KernelState, required: Budget, owed?: RecoveryIdentity[]): Transition {
  if (!state.open || state.ended) return result(state);
  const {hard, reserve} = state.open;
  const reason: EndReason = {tag: 'Capacity', value: {required, hard, owed: owed ?? owedRecoveries(state)}};
  const end: Head = {unit: {tag: 'Ended', value: {reason, fates: []}}, cost: reserve};
  return result({...state, ended: true, queue: [...state.queue, end], charged: add(state.charged, reserve)},
    [], [], none, some(reason));
}

// `Room` and `Latest` units carry no Fate.
const fatesOf = (unit: Publication) => unit.tag === 'Room' || unit.tag === 'Latest' ? [] : unit.value.fates;

function offer(state: KernelState, {unit, frame, owed}: Extract<KernelEvent, {tag: 'Offer'}>): Transition {
  if (!state.open || state.ended) return result(state);
  const cost = frame ? frameCost(frame) : {bytes: 0n, work: BigInt(fatesOf(unit).length)};
  const {hard, reserve} = state.open;
  const capacity = subtract(hard, reserve);
  if (!fits(cost, capacity)) return capacityEnd(state, cost, owed);
  const charged = add(state.charged, cost);
  if (!fits(charged, capacity)) return result(state, [], [], some({tag: 'NeedBudget', value: cost}));
  return result({...state, queue: [...state.queue, {unit, cost}], charged,
    latest: unit.tag === 'Latest' ? undefined : state.latest});
}

function pull(state: KernelState, budget: Budget): Transition {
  const [head, ...queue] = state.queue;
  if (!head) return result(state, [], [], some({tag: 'Empty'}));
  if (!fits(head.cost, budget)) return result(state, [], [], some({tag: 'NeedBudget', value: head.cost}));
  if (state.page === maxU64) throw new RangeError('Page IDs exhausted');
  const id = state.page + 1n, held = new Map(state.held).set(id, head.cost);
  // The publication of a Fate retires its intent, or leaves it `Retained` (CLIENT-SPEC §6).
  const settled = fatesOf(head.unit).map(fate => intentKey(fate.intent))
    .filter(key => state.pending.get(key)?.phase.tag !== 'Retained');
  return result({...forget(state, settled), page: id, queue, held}, [], [], some({tag: 'Page', value: {id, unit: head.unit}}));
}

function retireInstances(state: KernelState): KernelState {
  const handles = new Map<number, {slot: number; args: Uint8Array}>();
  for (const [handle, {slot, args}] of state.handles) handles.set(handle, {slot, args});
  return {...state, handles};
}

function subscribe(state: KernelState, handle: number, want: Want, args: Uint8Array): Transition {
  const slot = state.findWant(want), prior = state.handles.get(handle);
  if (slot === undefined || (prior && prior.slot !== slot)) return result(state, [], [], none, some({tag: 'Malformed'}));
  if (prior?.id !== undefined) return result(state);
  const handles = new Map(state.handles);
  const record = prior ?? {slot, args: args.slice()};
  if (state.phase.tag !== 'Ready') return result({...state, handles: handles.set(handle, record)});
  if (state.nextWire > 0xffffffff) return result(state, [], [], none, some({tag: 'Malformed'}));
  const wire = state.nextWire;
  return issue({...state, handles: handles.set(handle, {...record, id: wire}), nextWire: wire + 1},
    {tag: 'Send', value: {tag: 'Subscribe', values: [wire, slot, record.args, none, none, none]}});
}
/** Pure transition. Operations and held pages belong to one session. */
export function step(state: KernelState, input: KernelEvent): Transition {
  switch (input.tag) {
    case 'Phase': return advance(state, input.event);
    case 'Request': return issue(state, input.request);
    case 'Demand': return result({...state, demand: input.value});
    case 'RetireInstances': return result(retireInstances(state));
    case 'Offer': return offer(state, input);
    case 'Overflow': return capacityEnd(state, input.required, input.owed);
    case 'Restore': return enqueueIntent(state, input.intent, false);
    case 'Forget': return result(input.intents ? forget(state, input.intents)
      : {...state, pending: new Map(), pendingBytes: 0n, stored: zero});
    case 'IntentPhases': {
      const pending = new Map(state.pending);
      for (const {intent, phase} of input.updates) {
        const prior = pending.get(intent);
        if (prior) pending.set(intent, {...prior, phase});
      }
      return result({...state, pending});
    }
    case 'Completed': return finish(state, ...input.values);
    case 'LeaseLost':
      return input.value === (state.lease ?? 0n) ? advance(state, {tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'}) : result(state);
    case 'Lost': {
      const [attempt, code] = input.values;
      return state.attempt === attempt
        ? advance(state, {tag: 'SocketLost', epoch: state.phase.epoch, code})
        : result(state);
    }
    case 'Received': {
      const [attempt, frame] = input.values;
      return state.attempt === attempt ? advance(state, {tag: 'Frame', epoch: state.phase.epoch, frame}) : result(state);
    }
    case 'Host': {
      const command = input.value;
      switch (command.tag) {
        case 'Open': {
          const {required, hard, reserve} = command.value;
          if (state.open) return result(state);
          const missing = required.find(({tag}) => !state.capabilities.includes(tag));
          if (missing) return result(state, [], [], none, some({tag: 'CapabilityUnavailable', value: missing}));
          if (!valid(hard) || !valid(reserve) || !fits(reserve, hard) ||
              reserve.work === 0n || hard.work === reserve.work || hard.bytes <= reserve.bytes) {
            return result(state, [], [], none, some({tag: 'Malformed'}));
          }
          return advance({...state, open: command.value}, {tag: 'Start'});
        }
        case 'Call': {
          const [intent, entry, args, , queue] = command.values;
          // A transact entry's call carries the 128-bit token of its queue and is stored. Any other
          // call carries none.
          if (state.order === maxU64 || (queue.byteLength !== 0 && queue.byteLength !== 16))
            return result(state, [], [], none, some({tag: 'Malformed'}));
          return enqueueIntent(state, {intent: intent.slice(), queue: queue.slice(), entry: copyWant(entry), arguments: args.slice(),
            order: state.order + 1n, phase: {tag: 'Queued'}}, true);
        }
        case 'Acknowledge': {
          const key = intentKey(command.value);
          return state.pending.get(key)?.phase.tag === 'Retained' ? result(forget(state, [key]))
            : result(state, [], [], none, some({tag: 'Malformed'}));
        }
        case 'Latest': {
          // One ask is outstanding at a time, as the Runner allows one per session.
          if (state.latest) return result(state, [], [], none, some({tag: 'Malformed'}));
          const next = {...state, latest: command.value};
          return state.phase.tag === 'Ready' ? issue(next, {tag: 'Send', value: {tag: 'Latest', value: command.value}})
            : result(next);
        }
        case 'Subscribe': return subscribe(state, ...command.values);
        case 'Unsubscribe': {
          const prior = state.handles.get(command.value), handles = new Map(state.handles);
          handles.delete(command.value);
          const next = {...state, handles};
          return prior?.id === undefined || state.phase.tag !== 'Ready' ? result(next)
            : issue(next, {tag: 'Send', value: {tag: 'Unsubscribe', value: prior.id}});
        }
        case 'Set':
        case 'Send': {
          const id = state.handles.get(command.values[0])?.id;
          if (id === undefined || state.phase.tag !== 'Ready') return result(state);
          return issue(state, {tag: 'Send', value: command.tag === 'Set'
            ? {tag: 'Set', values: [id, command.values[1]]}
            : {tag: 'Send', values: [id, command.values[1], command.values[2]]}});
        }
        case 'Detach':
          return result(state);
        case 'Close': return advance(state, {tag: 'Stop', state: 'Closed', outcome: 'LocallyUnknown'});
        case 'Reconnect': return state.ended ? result(state) : advance(state, {tag: 'Reconnect'});
        case 'Pull': return pull(state, command.value);
        case 'Release': {
          const cost = state.held.get(command.value);
          if (!cost) return result(state);
          const held = new Map(state.held);
          held.delete(command.value);
          return result({...state, held, charged: subtract(state.charged, cost)});
        }
      }
    }
  }
}
