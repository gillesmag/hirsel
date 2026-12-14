import {Fifo, KeyTable} from './fifo.js';
import {copyWant, indexWants, type FindWant} from './bindings.js';
import {Frame, type StorePosition, type StreamId, type Want, type WindowWant} from './protocol/frame.js';
import type {Option} from './protocol/codec.js';
import type {
  Budget, Capability, Completion, DriverRequest, EndReason, IntentPhase, Open, PendingIntent, Publication,
  PullResult, RecoveryIdentity, Scope, StepEffect, StepInput, StepOutput, StreamState,
} from './protocol/step.js';
import {initialPhase, transition, type Action, type Event, type Phase, type StepContext} from './state.js';

export {Frame} from './protocol/frame.js';
export {Fate, HostCommand, Publication, PullResult, StepEffect, StepInput, StepOutput, clientContractDigest}
  from './protocol/step.js';
export type {Budget, Capability, Completion, DriverRequest, EndReason, Open, PendingIntent, StoreRequest}
  from './protocol/step.js';

const none = {tag: 'None'} as const;
const some = <T>(value: T): Option<T> => ({tag: 'Some', value});
const queuedPhase: IntentPhase = {tag: 'Queued'};
const deferredIntent = new Uint8Array(0);
const maxU64 = 0xffffffffffffffffn;
const add = (a: Budget, b: Budget) => ({bytes: a.bytes + b.bytes, work: a.work + b.work});
const subtract = (a: Budget, b: Budget) => ({bytes: a.bytes - b.bytes, work: a.work - b.work});
const fits = (required: Budget, cap: Budget) => required.bytes <= cap.bytes && required.work <= cap.work;
const valid = (budget: Budget) =>
  budget.bytes >= 0n && budget.bytes <= maxU64 && budget.work >= 0n && budget.work <= maxU64;

function encodeIntentId(intent: bigint): Uint8Array {
  const bytes = new Uint8Array(16), view = new DataView(bytes.buffer);
  view.setBigUint64(0, intent >> 64n);
  view.setBigUint64(8, intent & maxU64);
  return bytes;
}

interface Head {
  slotIndex?: number;
  readonly unit: Publication;
  readonly cost: Budget;
  readonly fates?: readonly {intent: bigint}[];
}
interface Operation {
  readonly request: DriverRequest;
  readonly epoch: number;
}
type IntentKey = bigint | string;

// Protocol identities can be restored in any order. Keep live rows dense when a
// middle intent settles and keep the external identity independent of its slot.
class PendingTable {
  private readonly slots = new KeyTable<number>();
  private readonly rows: PendingIntent[] = [];
  private readonly keys: IntentKey[] = [];
  private hasSingle = false;
  private singleKey?: IntentKey;
  private singleRow?: PendingIntent;

  get size(): number { return this.hasSingle ? 1 : this.rows.length; }
  snapshotEntries(): Array<readonly [IntentKey, PendingIntent]> {
    if (this.hasSingle) return [[this.singleKey!, this.singleRow!]];
    const out: Array<readonly [IntentKey, PendingIntent]> = [];
    for (let i = 0; i < this.rows.length; i++) out.push([this.keys[i], this.rows[i]]);
    return out;
  }

  has(key: IntentKey): boolean {
    if (this.hasSingle) return this.singleKey === key;
    return this.rows.length !== 0 && this.slots.has(key);
  }

  get(key: IntentKey): PendingIntent | undefined {
    if (this.hasSingle) return this.singleKey === key ? this.singleRow : undefined;
    const slot = this.slots.get(key);
    return slot === undefined ? undefined : this.rows[slot];
  }
  add(key: IntentKey, row: PendingIntent): void {
    if (!this.hasSingle && this.rows.length === 0) {
      this.hasSingle = true;
      this.singleKey = key;
      this.singleRow = row;
      return;
    }
    if (this.hasSingle) {
      this.hasSingle = false;
      this.slots.set(this.singleKey!, 0);
      this.rows.push(this.singleRow!);
      this.keys.push(this.singleKey!);
      this.singleKey = undefined;
      this.singleRow = undefined;
    }
    this.slots.set(key, this.rows.length);
    this.rows.push(row);
    this.keys.push(key);
  }
  remove(key: IntentKey): PendingIntent | undefined {
    if (this.hasSingle) {
      if (this.singleKey !== key) return;
      const row = this.singleRow!;
      this.hasSingle = false;
      this.singleKey = undefined;
      this.singleRow = undefined;
      return row;
    }
    const slot = this.slots.get(key);
    if (slot === undefined) return;
    const row = this.rows[slot], last = this.rows.pop()!;
    const lastKey = this.keys.pop()!;
    this.slots.delete(key);
    if (slot < this.rows.length) {
      this.rows[slot] = last;
      this.keys[slot] = lastKey;
      this.slots.set(lastKey, slot);
    }
    return row;
  }
  removeIfNotRetained(key: IntentKey): PendingIntent | undefined {
    if (this.hasSingle) {
      if (this.singleKey !== key || this.singleRow!.phase.tag === 'Retained') return;
      const row = this.singleRow!;
      this.hasSingle = false;
      this.singleKey = undefined;
      this.singleRow = undefined;
      return row;
    }
    const slot = this.slots.get(key);
    if (slot === undefined) return;
    const row = this.rows[slot];
    if (row.phase.tag === 'Retained') return;
    const last = this.rows.pop()!;
    const lastKey = this.keys.pop()!;
    this.slots.delete(key);
    if (slot < this.rows.length) {
      this.rows[slot] = last;
      this.keys[slot] = lastKey;
      this.slots.set(lastKey, slot);
    }
    return row;
  }
  clear(): void {
    this.rows.length = this.keys.length = 0;
    this.hasSingle = false;
    this.singleKey = undefined;
    this.singleRow = undefined;
    this.slots.clear();
  }
}
export interface KernelState {
  readonly bindings: StepContext;
  readonly identity: Pick<Scope, 'place' | 'history'>;
  readonly capabilities: readonly Capability['tag'][];
  phase: Phase;
  positionDomain?: Omit<StorePosition, 'version'>;
  bookmark?: StorePosition;
  readonly queue: Fifo<Head>;
  readonly held: Map<bigint, Budget>;
  charged: Budget;
  page: bigint;
  operation: bigint;
  readonly operations: Map<bigint, Operation>;
  attempt?: bigint;
  lease?: bigint;
  scope?: Scope;
  streams: readonly StreamState[];
  open?: Open;
  ended: boolean;
  order: bigint;
  readonly wants: Want[];
  readonly findWant: FindWant;
  demand: WindowWant;
  readonly handles: Map<number, {id?: number; slot: number; args: Uint8Array}>;
  nextWire: number;
  readonly pending: PendingTable;
  // Identity, entry and argument bytes of the calls that are not stored.
  pendingBytes: bigint;
  // The session Caller's stored intents, waiting, dispatched and retained: their count as `work`
  // and their argument bytes. `bounds` limits both (CLIENT-SPEC §6 "Bounds").
  stored: Budget;
  readonly bounds: Budget;
  // The stream whose latest position the host asked for and has no answer to yet. The `Latest`
  // frame goes out when the session is `Ready`, again after each reconnect (CLIENT-SPEC §4).
  latest?: StreamId;
}
export const defaultQueueBounds: Budget = {bytes: 8388608n, work: 1024n};

export function initialState(bindings: StepContext, capabilities: readonly Capability['tag'][], wants: Want[] = [],
  identity: Pick<Scope, 'place' | 'history'> = {place: new Uint8Array(), history: new Uint8Array()},
  bounds: Budget = defaultQueueBounds): KernelState {
  return {bindings, identity, capabilities, phase: initialPhase, queue: new Fifo<Head>(), held: new Map(), charged: {bytes: 0n, work: 0n},
    page: 0n, operation: 0n, operations: new Map(), ended: false,
    order: 0n, wants, findWant: indexWants(wants), demand: {calls: 0, byte_count: 0n, head_bytes: 0},
    handles: new Map(), nextWire: 0, pending: new PendingTable(), pendingBytes: 0n, stored: {bytes: 0n, work: 0n}, bounds, streams: []};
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
  | {tag: 'Offer'; unit: Publication; fates?: readonly {intent: bigint}[]; frame?: Frame; owed?: RecoveryIdentity[]}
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
  if (phase.epoch !== state.phase.epoch) {
    state.operations.clear();
    state.attempt = undefined;
    state.positionDomain = undefined;
  }
  state.phase = phase;
  if (event.tag === 'PublishedVersion' && event.epoch === phase.epoch && phase.tag === 'Ready' && state.positionDomain)
    state.bookmark = {...state.positionDomain, version: event.version};
  if (!actions.length) return result(state);
  const effects: StepEffect[] = [];
  const planned: SessionAction[] = [];
  for (const action of actions) {
    let request: DriverRequest | undefined;
    switch (action.tag) {
      case 'OpenSocket': request = {tag: 'Connect'}; break;
      case 'CloseSocket': request = {tag: 'Hangup'}; break;
      case 'ClearSubscriptions': retireInstances(state); break;
      case 'RefreshCredential': request = {tag: 'Credential'}; break;
      case 'BindWelcome': {
        const [, , , , , , , , , , store, branch] = action.frame.values;
        state.positionDomain = {store, branch};
        request = {tag: 'Storage', value: {tag: 'Acquire', value: {...state.identity, principal: action.frame.values[0]}}};
        break;
      }
      case 'SendHello': {
        request = {tag: 'Send', value: {tag: 'Hello', values: [state.wants, state.demand,
          state.bookmark ? some(state.bookmark) : none]}};
        break;
      }
    }
    if (action.tag === 'BecomeReady' && state.latest) request = {tag: 'Send', value: {tag: 'Latest', value: state.latest}};
    if (request) {
      const next = issue(state, request);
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
  const operation = ++state.operation;
  state.operations.set(operation, {request, epoch: state.phase.epoch});
  if (request.tag === 'Connect') state.attempt = operation;
  if (request.tag === 'Hangup') state.attempt = undefined;
  return result(state, [], [{operation, request}]);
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
  state.operations.delete(operation);
  if (request.tag === 'Storage') {
    if (request.value.tag === 'Acquire' && completed.tag === 'Acquired') {
      state.lease = completed.values[0];
      state.scope = request.value.value;
      state.streams = completed.values[1].streams;
    } else if (completed.tag === 'Done') {
      const storage = request.value;
      if (storage.tag === 'Persist' && storage.value.lease === state.lease) state.streams = storage.value.streams;
      if (storage.tag === 'Settle' && storage.values[0].lease === state.lease) state.streams = storage.values[0].streams;
      if (storage.tag === 'Release' && storage.value === state.lease) { state.lease = undefined; state.streams = []; }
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

function frameCostBytes(frame: Frame): number {
  if (frame.tag === 'Batch') {
    const [, , , groups, done, local, ordered, credit, round] = frame.values;
    if (groups.length === 0 && local.length === 0 && round.tag === 'None') {
      let bytes = credit.tag === 'Some' ? 76 : 48;
      for (let i = 0; i < done.length; i++) {
        const outcome = done[i].outcome;
        if (outcome.tag !== 'Returned') { bytes = 0; break; }
        bytes += 32 + outcome.value.byteLength;
      }
      if (bytes !== 0) for (let i = 0; i < ordered.length; i++) {
        const result = ordered[i].result;
        if (result.tag === 'Settled' || result.value.tag !== 'Returned') { bytes = 0; break; }
        bytes += 44 + result.value.value.byteLength;
      }
      if (bytes !== 0) return bytes;
    }
  }
  return Frame.encode(frame).byteLength;
}

function frameCostWork(frame: Frame): number {
  if (frame.tag === 'Batch') {
    const [, , , groups, done, local, ordered] = frame.values;
    let work = done.length + local.length + ordered.length;
    for (let i = 0; i < groups.length; i++) {
      const group = groups[i];
      work += 1 + group.values[2].length;
      if (group.tag === 'Delta') work += group.values[3].length;
    }
    return work;
  }
  if (frame.tag === 'Reset') return frame.values[3].length + frame.values[4].length + frame.values[5].length;
  if (frame.tag === 'Live') {
    let work = 0;
    for (let i = 0; i < frame.value.length; i++) {
      const part = frame.value[i];
      if (part.tag === 'Waiting') { work += 1; continue; }
      const update = part.tag === 'Complete' ? part.values[2] : part.values[1];
      work += 1 + update.joined.length + update.states.length + update.msgs.length + update.left.length;
    }
    return work;
  }
  return 0;
}

export function frameCost(frame: Frame): Budget {
  return {bytes: BigInt(frameCostBytes(frame)), work: BigInt(frameCostWork(frame))};
}

export function frameFits(state: KernelState, frame: Frame): boolean {
  if (!state.open || state.ended) return false;
  const {hard, reserve} = state.open;
  return BigInt(frameCostBytes(frame)) <= hard.bytes - reserve.bytes &&
    BigInt(frameCostWork(frame)) <= hard.work - reserve.work;
}

export function frameFitCost(state: KernelState, frame: Frame): number {
  if (!state.open || state.ended) return -1;
  const {hard, reserve} = state.open;
  const bytes = frameCostBytes(frame);
  if (BigInt(bytes) > hard.bytes - reserve.bytes) return -1;
  if (BigInt(frameCostWork(frame)) > hard.work - reserve.work) return -1;
  return bytes;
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
const intentBytes = (entry: PendingIntent) => BigInt((entry.intent.byteLength || 16) + entry.entry.identity.byteLength + entry.arguments.byteLength);
// A stored intent belongs to a queue; any other call names none.
const isStored = (entry: PendingIntent) => entry.queue.byteLength !== 0;

export function pendingIntents(state: KernelState, includeArguments: boolean) {
  const intents = state.pending.snapshotEntries().sort(([, a], [, b]) => a.order < b.order ? -1 : a.order === b.order ? 1 : 0);
  return intents.map(([key, {arguments: bytes, ...record}]) => {
    const id = record.intent.byteLength === 16 ? record.intent.slice()
      : typeof key === 'bigint' ? encodeIntentId(key) : record.intent.slice();
    const safe = {intent: id, queue: record.queue.slice(), order: record.order,
      entry: copyWant(record.entry), phase: structuredClone(record.phase)};
    return includeArguments ? {...safe, arguments: bytes.slice()} : safe;
  });
}

// Direct zero-AST call admission for non-tapped live clients. Preserves exact kernel checks and argument isolation.
export function admitCallDirect(state: KernelState, key: bigint, entry: Want, copyEntry: boolean, args: Uint8Array,
  queue: Uint8Array): PendingIntent | 'Malformed' | 'Capacity' {
  if (state.order === maxU64 || (queue.byteLength !== 0 && queue.byteLength !== 16) ||
      !state.open || state.ended || state.pending.has(key)) return 'Malformed';
  const argLen = BigInt(args.byteLength);
  if (queue.byteLength !== 0) {
    const nextBytes = state.stored.bytes + argLen, nextWork = state.stored.work + 1n;
    if (nextBytes > state.bounds.bytes || nextWork > state.bounds.work) return 'Capacity';
    state.stored.bytes = nextBytes;
    state.stored.work = nextWork;
  } else {
    const {hard, reserve} = state.open;
    const bytes = state.pendingBytes + 16n + BigInt(entry.identity.byteLength) + argLen;
    const count = BigInt(state.pending.size + 1) - state.stored.work;
    if (bytes > hard.bytes - reserve.bytes || count > hard.work - reserve.work) return 'Capacity';
    state.pendingBytes = bytes;
  }
  const order = ++state.order;
  // Isolate caller-supplied argument bytes at admission so later caller mutation cannot affect stored/sent bytes.
  const row: PendingIntent = {intent: deferredIntent, queue, entry: copyEntry ? copyWant(entry) : entry,
    arguments: new Uint8Array(args), order, phase: queuedPhase};
  state.pending.add(key, row);
  return row;
}

export function setSentPhase(state: KernelState, intent: bigint, position: bigint, row?: PendingIntent): void {
  const target = row ?? state.pending.get(intent);
  if (!target) return;
  if (target.phase.tag === 'Sent') target.phase.value = position;
  else target.phase = {tag: 'Sent', value: position};
}

// Fast-path Offer+Pull+Release for steady-state non-tapped reply batches when the queue is empty and within budget.
export function publishBatchDirect(state: KernelState, frame: Frame | undefined,
  deliveries: readonly {readonly fate: {readonly intent: bigint}}[], withObservers: boolean,
  precomputedBytes?: number): true | Budget | undefined {
  if (!state.open || state.ended || state.queue.size !== 0) return undefined;
  const zeroCharged = state.charged.bytes === 0n && state.charged.work === 0n;
  if (!withObservers && zeroCharged && precomputedBytes !== undefined) {
    if (state.page === maxU64) throw new RangeError('Page IDs exhausted');
    state.page++;
    for (let i = 0; i < deliveries.length; i++) {
      const intent = state.pending.removeIfNotRetained(deliveries[i].fate.intent);
      if (intent) {
        if (isStored(intent)) {
          state.stored.bytes -= BigInt(intent.arguments.byteLength);
          state.stored.work -= 1n;
        } else state.pendingBytes -= intentBytes(intent);
      }
    }
    return true;
  }
  const costBytes = frame ? BigInt(precomputedBytes !== undefined ? precomputedBytes : frameCostBytes(frame)) : 0n;
  const costWork = frame ? BigInt(precomputedBytes !== undefined ? deliveries.length : frameCostWork(frame)) : BigInt(deliveries.length);
  const {hard, reserve} = state.open;
  const capBytes = hard.bytes - reserve.bytes, capWork = hard.work - reserve.work;
  if (costBytes > capBytes || costWork > capWork) return undefined;
  if (state.charged.bytes + costBytes > capBytes || state.charged.work + costWork > capWork) return undefined;
  if (state.page === maxU64) throw new RangeError('Page IDs exhausted');
  state.page++;
  for (let i = 0; i < deliveries.length; i++) {
    const intent = state.pending.removeIfNotRetained(deliveries[i].fate.intent);
    if (intent) {
      if (isStored(intent)) {
        state.stored.bytes -= BigInt(intent.arguments.byteLength);
        state.stored.work -= 1n;
      } else state.pendingBytes -= intentBytes(intent);
    }
  }
  if (!withObservers) return true;
  state.charged.bytes += costBytes;
  state.charged.work += costWork;
  return {bytes: costBytes, work: costWork};
}

export function releaseBatchDirect(state: KernelState, cost: Budget): void {
  state.charged.bytes -= cost.bytes;
  state.charged.work -= cost.work;
}

// `bounded` is false for an intent restored from storage: it was accepted when it was submitted.
function enqueueIntent(state: KernelState, intent: PendingIntent, bounded: boolean, key: IntentKey = intentKey(intent.intent)): Transition {
  if (!state.open || state.ended || state.pending.get(key)) return result(state, [], [], none, some({tag: 'Malformed'}));
  const order = intent.order > state.order ? intent.order : state.order;
  if (isStored(intent)) {
    const stored = add(state.stored, {bytes: BigInt(intent.arguments.byteLength), work: 1n});
    if (bounded && !fits(stored, state.bounds)) {
      return result(state, [], [], none, some({tag: 'Capacity', value: {required: stored, hard: state.bounds, owed: []}}));
    }
    state.stored.bytes = stored.bytes;
    state.stored.work = stored.work;
  } else {
    const {hard, reserve} = state.open;
    const bytes = state.pendingBytes + intentBytes(intent), count = BigInt(state.pending.size + 1) - state.stored.work;
    if (bounded && (bytes > hard.bytes - reserve.bytes || count > hard.work - reserve.work)) {
      const reason: EndReason = {tag: 'Capacity', value: {required: {bytes, work: count}, hard, owed: []}};
      return result(state, [], [], none, some(reason));
    }
    state.pendingBytes = bytes;
  }
  state.order = order;
  state.pending.add(key, intent);
  return result(state);
}
function forget(state: KernelState, key: IntentKey): void {
  const intent = state.pending.remove(key);
  if (!intent) return;
  if (isStored(intent)) {
    state.stored.bytes -= BigInt(intent.arguments.byteLength);
    state.stored.work -= 1n;
  } else state.pendingBytes -= intentBytes(intent);
}
function capacityEnd(state: KernelState, required: Budget, owed?: RecoveryIdentity[]): Transition {
  if (!state.open || state.ended) return result(state);
  const {hard, reserve} = state.open;
  const reason: EndReason = {tag: 'Capacity', value: {required, hard, owed: owed ?? owedRecoveries(state)}};
  const end: Head = {unit: {tag: 'Ended', value: {reason, fates: []}}, cost: reserve};
  state.ended = true;
  state.queue.add(end);
  state.charged = add(state.charged, reserve);
  return result(state,
    [], [], none, some(reason));
}

// `Room` and `Latest` units carry no Fate.
const fatesOf = (unit: Publication) => unit.tag === 'Room' || unit.tag === 'Latest' ? [] : unit.value.fates;

function offer(state: KernelState, {unit, fates, frame, owed}: Extract<KernelEvent, {tag: 'Offer'}>): Transition {
  if (!state.open || state.ended) return result(state);
  const cost = frame ? frameCost(frame) : {bytes: 0n, work: BigInt(fatesOf(unit).length)};
  const {hard, reserve} = state.open;
  const capacity = subtract(hard, reserve);
  if (!fits(cost, capacity)) return capacityEnd(state, cost, owed);
  const charged = add(state.charged, cost);
  if (!fits(charged, capacity)) return result(state, [], [], some({tag: 'NeedBudget', value: cost}));
  state.queue.add({unit, fates, cost});
  state.charged = charged;
  if (unit.tag === 'Latest') state.latest = undefined;
  return result(state);
}

function pull(state: KernelState, budget: Budget): Transition {
  const head = state.queue.first;
  if (!head) return result(state, [], [], some({tag: 'Empty'}));
  if (!fits(head.cost, budget)) return result(state, [], [], some({tag: 'NeedBudget', value: head.cost}));
  if (state.page === maxU64) throw new RangeError('Page IDs exhausted');
  const id = ++state.page;
  state.queue.delete(head);
  state.held.set(id, head.cost);
  for (const fate of head.fates ?? fatesOf(head.unit)) {
    const key = typeof fate.intent === 'bigint' ? fate.intent : intentKey(fate.intent);
    if (state.pending.get(key)?.phase.tag !== 'Retained') forget(state, key);
  }
  return result(state, [], [], some({tag: 'Page', value: {id, unit: head.unit}}));
}

function retireInstances(state: KernelState): void {
  for (const handle of state.handles.values()) handle.id = undefined;
}

function subscribe(state: KernelState, handle: number, want: Want, args: Uint8Array): Transition {
  const slot = state.findWant(want), prior = state.handles.get(handle);
  if (slot === undefined || (prior && prior.slot !== slot)) return result(state, [], [], none, some({tag: 'Malformed'}));
  if (prior?.id !== undefined) return result(state);
  const record = prior ?? {slot, args: args.slice()};
  if (state.phase.tag !== 'Ready') { state.handles.set(handle, record); return result(state); }
  if (state.nextWire > 0xffffffff) return result(state, [], [], none, some({tag: 'Malformed'}));
  const wire = state.nextWire++;
  state.handles.set(handle, {...record, id: wire});
  return issue(state,
    {tag: 'Send', value: {tag: 'Subscribe', values: [wire, slot, record.args, none, none, none]}});
}
export function openRefusal(capabilities: KernelState['capabilities'], {required, hard, reserve}: Open): EndReason | undefined {
  const missing = required.find(({tag}) => !capabilities.includes(tag));
  if (missing) return {tag: 'CapabilityUnavailable', value: missing};
  if (!valid(hard) || !valid(reserve) || !fits(reserve, hard) ||
      reserve.work === 0n || hard.work === reserve.work || hard.bytes <= reserve.bytes) {
    return {tag: 'Malformed'};
  }
}

/** Advance the owned session in place. Effects and publications outlive the step. */
export function step(state: KernelState, input: KernelEvent, callKey?: bigint): Transition {
  switch (input.tag) {
    case 'Phase': return advance(state, input.event);
    case 'Request': return issue(state, input.request);
    case 'Demand': state.demand = input.value; return result(state);
    case 'RetireInstances': retireInstances(state); return result(state);
    case 'Offer': return offer(state, input);
    case 'Overflow': return capacityEnd(state, input.required, input.owed);
    case 'Restore': return enqueueIntent(state, input.intent, false);
    case 'Forget': {
      if (input.intents) for (const key of input.intents) forget(state, key);
      else {
        state.pending.clear();
        state.pendingBytes = 0n;
        state.stored.bytes = 0n;
        state.stored.work = 0n;
      }
      return result(state);
    }
    case 'IntentPhases': {
      for (const {intent, phase} of input.updates) {
        const row = state.pending.get(intent);
        if (row) row.phase = phase;
      }
      return result(state);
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
          if (state.open) return result(state);
          const refusal = openRefusal(state.capabilities, command.value);
          if (refusal) return result(state, [], [], none, some(refusal));
          state.open = command.value;
          return advance(state, {tag: 'Start'});
        }
        case 'Call': {
          const [intent, entry, args, , queue] = command.values;
          // A transact entry's call carries the 128-bit token of its queue and is stored. Any other
          // call carries none.
          if (state.order === maxU64 || (queue.byteLength !== 0 && queue.byteLength !== 16))
            return result(state, [], [], none, some({tag: 'Malformed'}));
          return enqueueIntent(state, {intent: callKey === undefined ? intent.slice() : intent, queue: callKey === undefined ? queue.slice() : queue, entry: copyWant(entry), arguments: new Uint8Array(args),
            order: state.order + 1n, phase: {tag: 'Queued'}}, true, callKey);
        }
        case 'Acknowledge': {
          const key = intentKey(command.value);
          if (state.pending.get(key)?.phase.tag !== 'Retained') return result(state, [], [], none, some({tag: 'Malformed'}));
          forget(state, key);
          return result(state);
        }
        case 'Latest': {
          // One ask is outstanding at a time, as the Runner allows one per session.
          if (state.latest) return result(state, [], [], none, some({tag: 'Malformed'}));
          state.latest = command.value;
          return state.phase.tag === 'Ready' ? issue(state, {tag: 'Send', value: {tag: 'Latest', value: command.value}})
            : result(state);
        }
        case 'Subscribe': return subscribe(state, ...command.values);
        case 'Unsubscribe': {
          const prior = state.handles.get(command.value);
          state.handles.delete(command.value);
          return prior?.id === undefined || state.phase.tag !== 'Ready' ? result(state)
            : issue(state, {tag: 'Send', value: {tag: 'Unsubscribe', value: prior.id}});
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
          state.held.delete(command.value);
          state.charged = subtract(state.charged, cost);
          return result(state);
        }
      }
    }
  }
}
