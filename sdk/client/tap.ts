// The Tap build product. It wraps the kernel step of a live client and records each input with
// the effects and page it produced. Nothing here is imported by the plain client.
import {defaultClock} from './browser.js';
import type {Options, State} from './client-api.js';
import {key as hex} from './image.js';
import type {KernelEvent, KernelState, Transition} from './kernel.js';
import {Client} from './live.js';
import {subprotocol, type Frame, type Want} from './protocol/frame.js';
import {StepInput, StepOutput, clientContractDigest, type Publication, type StepEffect} from './protocol/step.js';

export const recordingFormat = 'hirsel.tap.v1';
export const reproFormat = 'hirsel.repro.v1';

/** `payload` records codec bytes of step inputs and outputs. Only the host that opens the Tap can choose it. */
export type Capture = 'metadata' | 'payload';
export interface TapOptions {
  capture?: Capture;
  /** Entries kept. Older ones fold into the checkpoint (payload) or become a lost range (metadata). */
  ring?: number;
}

export interface Image { value: string; rows: Record<string, string> }
/** The client projection: what the session has published, by handle, and the intents still pending. */
export interface Projection { version?: string; images: Record<string, Image>; pending: string[]; ended?: string }

export interface PageSummary {
  id: string; unit: Publication['tag']; version?: string; handles: number[];
  fates: {intent: string; outcome: string; deliveryVersion?: string}[];
}
export interface Entry {
  sequence: number;
  /** Milliseconds on the client clock. */
  at: number;
  /** The step input, as `Tag.Variant`. Inputs outside `StepInput` are the driver's bookkeeping and carry no bytes. */
  input: string;
  detail?: Record<string, string | number>;
  /** Each effect as `operation:Request.Variant`. */
  effects: string[];
  phase?: string;
  state?: State;
  page?: PageSummary;
  refusal?: string;
  /** Hex of the `StepInput` and `StepOutput` codec bytes. Present only at payload capture. */
  payload?: {input?: string; output: string};
}
export interface LostRange { from: number; to: number; reason: 'Evicted' | 'Unencodable' }
export interface Redaction { sequence: number; field: 'Hello.credential' | 'Completed.Credential' }
export interface Recording {
  format: typeof recordingFormat;
  build: {package: '@hirsel/client'; contract: string | null; subprotocol: string};
  scope: {place: string; history?: string; principal?: {issuer: number; subject: string}};
  capture: Capture;
  /** The projection after every entry below `sequence`. Absent at metadata capture. */
  checkpoint: {sequence: number; projection?: Projection};
  /** The next sequence number the Tap would assign. */
  next: number;
  entries: Entry[];
  redactions: Redaction[];
  lost: LostRange[];
}

export interface Diagnostic {
  sequence: number;
  kind: 'IdentityUnknown' | 'IdentityMismatch' | 'Unbound' | 'BindingRevoked' | 'CredentialNeeded' | 'Incompatible' | 'Stopped' | 'WindowRefused';
  message: string;
}
/** Milliseconds on the client clock. A call can end while still waiting for a lane. */
export interface CallTiming { intent: string; enqueuedAt: number; admittedAt?: number; outcomeAt: number }

const emptyProjection = (): Projection => ({images: {}, pending: []});
const copyProjection = (p: Projection): Projection => ({
  ...p, pending: [...p.pending],
  images: Object.fromEntries(Object.entries(p.images).map(([handle, image]) => [handle, {value: image.value, rows: {...image.rows}}])),
});
const intentHex = (intent: bigint) => intent.toString(16).padStart(32, '0');
function forget(projection: Projection, intents?: readonly string[]): void {
  projection.pending = intents ? projection.pending.filter(id => !intents.includes(id)) : [];
}

/** Applies one published unit. CLIENT-SPEC §2: Complete replaces from empty, Delta edits, Gap and Ended drop. */
export function fold(projection: Projection, unit: Publication): void {
  if (unit.tag === 'Room' || unit.tag === 'Latest') return;
  for (const {intent} of unit.value.fates) {
    const at = projection.pending.indexOf(hex(intent));
    if (at >= 0) projection.pending.splice(at, 1);
  }
  if (unit.tag === 'Batch') {
    if (unit.value.version.tag === 'Some') projection.version = String(unit.value.version.value);
    for (const group of unit.value.groups) {
      const handle = String(group.values[0]);
      let image = projection.images[handle];
      if (group.tag === 'Complete') image = projection.images[handle] = {value: hex(group.values[1]), rows: {}};
      else if (!image) continue;
      else if (group.values[1].tag === 'Some') image.value = hex(group.values[1].value);
      for (const {slot, key, value} of group.values[2]) {
        const name = `${slot}:${hex(key)}`;
        if (value.tag === 'Some') image.rows[name] = hex(value.value);
        else delete image.rows[name];
      }
    }
  } else if (unit.tag === 'Gap') {
    for (const handle of unit.value.handles) delete projection.images[String(handle)];
  } else if (unit.value.reason.tag === 'Subscription') {
    delete projection.images[String(unit.value.reason.values[0])];
  } else {
    projection.ended = unit.value.reason.tag;
  }
}

function label(input: KernelEvent): string {
  switch (input.tag) {
    case 'Host': return `Host.${input.value.tag}`;
    case 'Received': return `Received.${input.values[1].tag}`;
    case 'Completed': return `Completed.${input.values[1].tag}`;
    case 'Phase': return `Phase.${input.event.tag}`;
    case 'Request': return `Request.${input.request.tag}`;
    case 'Offer': return `Offer.${input.unit.tag}`;
    default: return input.tag;
  }
}

function detail(input: KernelEvent): Record<string, string | number> | undefined {
  switch (input.tag) {
    case 'Host': {
      const command = input.value;
      if (command.tag === 'Call') return {intent: hex(command.values[0]), entry: hex(command.values[1].identity)};
      if (command.tag === 'Subscribe') return {handle: command.values[0], entry: hex(command.values[1].identity)};
      if (command.tag === 'Unsubscribe') return {handle: command.value};
      if (command.tag === 'Release') return {page: String(command.value)};
      return;
    }
    case 'Received': {
      const [attempt, frame] = input.values;
      return frame.tag === 'Batch' || frame.tag === 'Reset'
        ? {attempt: String(attempt), version: String(frame.values[0])} : {attempt: String(attempt)};
    }
    case 'Lost': return {attempt: String(input.values[0]), code: input.values[1]};
    case 'Completed': return {operation: String(input.values[0])};
    case 'LeaseLost': return {lease: String(input.value)};
    case 'Restore': return {intent: hex(input.intent.intent), entry: hex(input.intent.entry.identity)};
    case 'Forget': return input.intents && {intents: input.intents.map(intentHex).join(',')};
    case 'Phase': {
      const event = input.event;
      if (event.tag === 'Incompatible') return {code: event.code};
      if (event.tag === 'CredentialLost' || event.tag === 'Unbound') return {cause: event.cause};
      if (event.tag === 'Stop' && event.cause !== undefined) return {cause: String(event.cause)};
    }
  }
}

const isStepInput = (input: KernelEvent): input is StepInput =>
  input.tag === 'Host' || input.tag === 'Received' || input.tag === 'Lost' || input.tag === 'Completed' || input.tag === 'LeaseLost';

function outcomeName(fate: Extract<Publication, {tag: 'Batch'}>['value']['fates'][number]): string {
  return fate.outcome.tag === 'Runner' ? fate.outcome.values[0].tag : fate.outcome.tag;
}

function summary(id: bigint, unit: Publication): PageSummary {
  if (unit.tag === 'Room') return {id: String(id), unit: unit.tag, handles: unit.value.map(part => part.sub), fates: []};
  if (unit.tag === 'Latest') return {id: String(id), unit: unit.tag, handles: [], fates: []};
  const fates = unit.value.fates.map(fate => ({intent: hex(fate.intent), outcome: outcomeName(fate),
    ...(fate.outcome.tag === 'Runner' && {deliveryVersion: String(fate.outcome.values[1])})}));
  if (unit.tag === 'Batch') {
    const version = unit.value.version;
    return {id: String(id), unit: unit.tag, ...(version.tag === 'Some' && {version: String(version.value)}),
      handles: unit.value.groups.map(group => group.values[0]), fates};
  }
  if (unit.tag === 'Gap') return {id: String(id), unit: unit.tag, handles: [...unit.value.handles], fates};
  const reason = unit.value.reason;
  return {id: String(id), unit: unit.tag, handles: reason.tag === 'Subscription' ? [reason.values[0]] : [], fates};
}

type Intent = {entry: string; order: number; arguments?: string};

/** The recorder behind one tapped client. The host that opened it holds the only reference. */
export class Tap {
  readonly capture: Capture;
  private readonly ring: number;
  private readonly clock: {now(): number};
  private readonly entries: Entry[] = [];
  private readonly folds: (((projection: Projection) => void) | undefined)[] = [];
  private readonly checkpoint: {sequence: number; projection?: Projection};
  private readonly current = emptyProjection();
  private readonly lost: LostRange[] = [];
  private readonly redactions: Redaction[] = [];
  private readonly noted: Diagnostic[] = [];
  private readonly timings: CallTiming[] = [];
  private readonly open = new Map<string, {enqueuedAt: number; admittedAt?: number}>();
  private readonly intents = new Map<string, Intent>();
  private readonly handles = new Map<number, string>();
  private readonly listeners = new Set<(diagnostic: Diagnostic) => void>();
  private next = 0;
  private prior?: KernelState;
  private state: State = 'Connecting';
  private closeCode?: number;

  /** @internal */
  constructor(private readonly options: Options, {capture = 'metadata', ring = 4096}: TapOptions = {}) {
    if (capture !== 'metadata' && capture !== 'payload') throw new RangeError('Tap capture must be metadata or payload');
    if (!Number.isSafeInteger(ring) || ring < 1) throw new RangeError('Tap ring must be a positive integer');
    this.capture = capture; this.ring = ring;
    this.clock = options.clock ?? defaultClock;
    this.checkpoint = {sequence: 0, ...(capture === 'payload' && {projection: emptyProjection()})};
  }

  /** @internal Called by the tapped client after each kernel step. It never changes the result. */
  record(input: KernelEvent, result: Transition): void {
    const sequence = this.next++, at = this.clock.now(), prior = this.prior;
    this.prior = result.state;
    const entry: Entry = {sequence, at, input: label(input), effects: result.effects.map(({operation, request}) =>
      `${operation}:${request.tag}${request.tag === 'Send' ? '.' + request.value.tag : request.tag === 'Storage' ? '.' + request.value.tag : ''}`)};
    const about = detail(input);
    if (about) entry.detail = about;
    if (prior?.phase.tag !== result.state.phase.tag) entry.phase = result.state.phase.tag;
    if (result.refusal.tag === 'Some') entry.refusal = result.refusal.value.tag;
    const accepted = result.refusal.tag === 'None';
    const edits: ((projection: Projection) => void)[] = [];
    const then = (edit: (projection: Projection) => void) => { edits.push(edit); };

    if (input.tag === 'Host' && input.value.tag === 'Call' && accepted) {
      const [intent, entryWant, args] = input.value.values, id = hex(intent);
      this.open.set(id, {enqueuedAt: at});
      this.intents.set(id, {entry: hex(entryWant.identity), order: Number(result.state.order),
        ...(this.capture === 'payload' && {arguments: hex(args)})});
      then(projection => { projection.pending.push(id); });
    } else if (input.tag === 'Restore' && accepted) {
      const id = hex(input.intent.intent);
      this.intents.set(id, {entry: hex(input.intent.entry.identity), order: Number(input.intent.order),
        ...(this.capture === 'payload' && {arguments: hex(input.intent.arguments)})});
      then(projection => { projection.pending.push(id); });
    } else if (input.tag === 'Forget') {
      // Withdrawn intents, or every intent of a Caller the session no longer serves, leave the projection.
      const gone = input.intents?.map(intentHex) ?? [...this.intents.keys()];
      for (const id of gone) { this.intents.delete(id); this.open.delete(id); }
      then(projection => forget(projection, input.intents && gone));
    } else if (input.tag === 'Host' && input.value.tag === 'Subscribe' && accepted) {
      this.handles.set(input.value.values[0], hex(input.value.values[1].identity));
    } else if (input.tag === 'IntentPhases') {
      for (const {intent, phase} of input.updates) {
        const timing = this.open.get(intentHex(intent));
        if (timing && timing.admittedAt === undefined && (phase.tag === 'Persisted' || phase.tag === 'Sent')) timing.admittedAt = at;
      }
    }

    if (result.pull.tag === 'Some' && result.pull.value.tag === 'Page') {
      const {id, unit} = result.pull.value.value;
      entry.page = summary(id, unit);
      then(projection => fold(projection, unit));
      for (const {intent} of entry.page.fates) {
        const timing = this.open.get(intent);
        this.intents.delete(intent);
        if (!timing) continue;
        this.open.delete(intent);
        this.timings.push({intent, enqueuedAt: timing.enqueuedAt,
          ...(timing.admittedAt !== undefined && {admittedAt: timing.admittedAt}), outcomeAt: at});
        if (this.timings.length > this.ring) this.timings.shift();
      }
    }

    for (const action of result.actions) {
      if (action.tag === 'RecordLoss') this.closeCode = action.closeCode;
      if (action.tag === 'State') { entry.state = this.state = action.state; this.diagnoseState(sequence, action.state, input, prior, result); }
      if (action.tag === 'BindWelcome') this.diagnoseIdentity(sequence, action.frame.values);
      if (action.tag === 'WindowRefused') {
        const [, head, max] = action.frame.values;
        this.note(sequence, 'WindowRefused', `WindowRefused(${head}, ${max})`);
      }
    }

    if (this.capture === 'payload') {
      try { entry.payload = this.encode(sequence, input, result); }
      catch { this.lose(sequence, 'Unencodable'); edits.length = 0; }
    }
    const apply = edits.length ? (projection: Projection) => { for (const edit of edits) edit(projection); } : undefined;
    apply?.(this.current);
    this.entries.push(entry);
    this.folds.push(apply);
    while (this.entries.length > this.ring) this.evict();
  }

  private encode(sequence: number, input: KernelEvent, result: Transition): NonNullable<Entry['payload']> {
    const effects = result.effects.map((effect): StepEffect => {
      const request = effect.request;
      if (request.tag !== 'Send' || request.value.tag !== 'Hello' || request.value.values[0].tag === 'None') return effect;
      this.redactions.push({sequence, field: 'Hello.credential'});
      const [, wants, window, bookmark] = request.value.values;
      return {operation: effect.operation, request: {tag: 'Send', value: {tag: 'Hello', values: [{tag: 'None'}, wants, window, bookmark]}}};
    });
    const output = hex(StepOutput.encode({effects, pull: result.pull, refusal: result.refusal}));
    if (!isStepInput(input)) return {output};
    let typed: StepInput = input;
    if (input.tag === 'Completed' && input.values[1].tag === 'Credential' && input.values[1].value.tag === 'Some') {
      this.redactions.push({sequence, field: 'Completed.Credential'});
      typed = {tag: 'Completed', values: [input.values[0], {tag: 'Credential', value: {tag: 'None'}}]};
    }
    return {input: hex(StepInput.encode(typed)), output};
  }

  private lose(sequence: number, reason: LostRange['reason']): void {
    const last = this.lost.at(-1);
    if (last && last.reason === reason && last.to === sequence - 1) last.to = sequence;
    else this.lost.push({from: sequence, to: sequence, reason});
  }

  private evict(): void {
    const entry = this.entries.shift()!, apply = this.folds.shift();
    if (this.checkpoint.projection) apply?.(this.checkpoint.projection);
    else this.lose(entry.sequence, 'Evicted');
    this.checkpoint.sequence = entry.sequence + 1;
    while (this.redactions[0]?.sequence <= entry.sequence) this.redactions.shift();
    // A payload ring keeps holes that precede the checkpoint: its projection is missing their content.
  }

  private note(sequence: number, kind: Diagnostic['kind'], message: string): void {
    const diagnostic = {sequence, kind, message};
    this.noted.push(diagnostic);
    if (this.noted.length > this.ring) this.noted.shift();
    // A watcher runs after the step that produced the diagnostic, so it cannot change that step.
    for (const listen of [...this.listeners]) queueMicrotask(() => listen(diagnostic));
  }

  private diagnoseIdentity(sequence: number, welcome: Extract<Frame, {tag: 'Welcome'}>['values']): void {
    const expected = this.options.identity, digest = welcome[5], target = welcome[6], n_place = welcome[7];
    if (digest.length === 0) this.note(sequence, 'IdentityUnknown', 'identity unknown');
    else if (expected && expected.n_place !== n_place)
      this.note(sequence, 'IdentityMismatch', `launch identity mismatch: these bindings were generated with n_place ${expected.n_place} and the place serves ${n_place}; regenerate with hirsel sdk ts --set place.n_place=${n_place}`);
    else if (expected && (hex(expected.digest) !== hex(digest) || expected.target !== target))
      this.note(sequence, 'IdentityMismatch', 'launch identity mismatch');
  }

  private diagnoseState(sequence: number, state: State, input: KernelEvent, prior: KernelState | undefined, result: Transition): void {
    const cause = detail(input)?.cause ?? label(input);
    if (state === 'Unbound') {
      this.note(sequence, 'Unbound', result.state.bindings.hasCredentialSource
        ? `Unbound: the place refused the credential and one refresh did not recover (${cause})`
        : `Unbound: the place binds callers and needs a credential; pass \`credential\` to Client.open (${cause})`);
    } else if (state === 'BindingRevoked') {
      this.note(sequence, 'BindingRevoked', 'BindingRevoked: the place revoked this binding (4402); the credential source is not asked, reconnect explicitly to bind again');
    } else if (state === 'CredentialNeeded') {
      this.note(sequence, 'CredentialNeeded', `CredentialNeeded: the place refused the session credential (${cause}); refreshing once`);
    } else if (state === 'Incompatible') {
      const code = input.tag === 'Phase' && input.event.tag === 'Incompatible' ? input.event.code
        : prior?.phase.tag === 'Losing' && prior.phase.loss.tag === 'Incompatible' ? prior.phase.loss.code : 1008;
      this.note(sequence, 'Incompatible', code === 1009 ? 'Stored reply exceeds the server message limit (1009)'
        : `Incompatible (${code}); reload bindings or reconnect explicitly`);
    } else if (input.tag === 'Phase' && input.event.tag === 'Stop' && input.event.cause !== undefined) {
      this.note(sequence, 'Stopped', String(input.event.cause));
    }
  }

  /** A copy of the recording as plain JSON values. */
  recording(): Recording {
    const {place, history} = this.prior?.identity ?? {}, principal = this.prior?.scope?.principal;
    return structuredClone({
      format: recordingFormat,
      build: {package: '@hirsel/client', contract: clientContractDigest, subprotocol},
      scope: {place: place ? new TextDecoder().decode(place) : this.options.url, ...(history && {history: hex(history)}),
        ...(principal && {principal: {issuer: principal.issuer, subject: hex(principal.subject)}})},
      capture: this.capture, checkpoint: this.checkpoint, next: this.next,
      entries: this.entries, redactions: this.redactions, lost: this.lost,
    });
  }
  diagnostics(): Diagnostic[] { return this.noted.map(diagnostic => ({...diagnostic})); }
  /** Reports each later diagnostic. */
  watch(listener: (diagnostic: Diagnostic) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  callTimings(): CallTiming[] { return this.timings.map(timing => ({...timing})); }
  exportRepro(evidence?: Evidence): Repro { return exportRepro(this.recording(), evidence); }
  /** A read-only handle for a local reader, limited to `grant`. The grant never widens. */
  observe(grant: ObserveGrant): Observe {
    const entries = new Set(grant.entries.map(want => hex(want.identity))), fields = new Set(grant.fields);
    return new Observe(query => this.answer(entries, fields, query));
  }

  private answer(entries: ReadonlySet<string>, fields: ReadonlySet<ObserveField>, query: unknown): ObserveResult {
    const denied = (reason: Denial): ObserveResult => ({tag: 'Denied', reason});
    const ok = (value: unknown): ObserveResult => ({tag: 'Ok', value: structuredClone(value)});
    if (query === null || typeof query !== 'object' || typeof (query as {read?: unknown}).read !== 'string') return denied('Mutation');
    const ask = query as {read: string; handle?: unknown; after?: unknown; arguments?: unknown};
    if ('capture' in ask) return denied('CaptureEscalation');
    switch (ask.read) {
      case 'credential': return denied('Credential');
      case 'storage': return denied('StorageArguments');
      case 'input': case 'payload': case 'recording': return denied('PrivateField');
      case 'state':
        if (!fields.has('state')) return denied('PrivateField');
        return ok({state: this.state, ...(this.closeCode !== undefined && {lastCloseCode: this.closeCode}), next: this.next});
      case 'timeline': {
        if (!fields.has('timeline')) return denied('PrivateField');
        const after = typeof ask.after === 'number' ? ask.after : -1;
        return ok({entries: this.entries.filter(entry => entry.sequence > after).map(({sequence, at, input, phase, state}) =>
          ({sequence, at, input, ...(phase && {phase}), ...(state && {state})})), lost: this.lost});
      }
      case 'pending': {
        if (!fields.has('pending')) return denied('PrivateField');
        if (ask.arguments && !fields.has('arguments')) return denied('PrivateField');
        if (ask.arguments && this.capture !== 'payload') return denied('CaptureEscalation');
        const visible = [...this.intents].filter(([, intent]) => entries.has(intent.entry));
        return ok({intents: visible.map(([intent, {entry, order, arguments: args}]) =>
          ({intent, entry, order, ...(ask.arguments ? {arguments: args} : {})})), withheld: this.intents.size - visible.length});
      }
      case 'image': {
        if (!fields.has('images')) return denied('PrivateField');
        const entry = typeof ask.handle === 'number' ? this.handles.get(ask.handle) : undefined;
        if (entry === undefined || !entries.has(entry)) return denied('PrivateEntry');
        if (this.capture !== 'payload') return denied('CaptureEscalation');
        return ok({version: this.current.version, image: this.current.images[String(ask.handle)] ?? null});
      }
    }
    return denied('Mutation');
  }
}

export type ObserveField = 'state' | 'timeline' | 'pending' | 'arguments' | 'images';
export interface ObserveGrant { entries: readonly Want[]; fields: readonly ObserveField[] }
export type Denial = 'PrivateEntry' | 'PrivateField' | 'Credential' | 'StorageArguments' | 'CaptureEscalation' | 'Mutation';
export type ObserveResult = {tag: 'Ok'; value: unknown} | {tag: 'Denied'; reason: Denial};
export type ObserveQuery =
  | {read: 'state'} | {read: 'timeline'; after?: number} | {read: 'pending'; arguments?: boolean} | {read: 'image'; handle: number};

/** Observe reads and nothing else: it holds no client, command or credential, so it has no way to call. */
export class Observe {
  /** The whole tool surface a local server may list for this handle. */
  static readonly tools = Object.freeze(['read'] as const);
  readonly #answer: (query: unknown) => ObserveResult;
  /** @internal */
  constructor(answer: (query: unknown) => ObserveResult) { this.#answer = answer; Object.freeze(this); }
  read(query: ObserveQuery): ObserveResult { return this.#answer(query); }
}

export interface Hole { from: number; to: number; reason: LostRange['reason'] | 'MissingStart' | 'CaptureLevel' | 'Malformed' }
export type ProjectionVerdict =
  | {tag: 'Complete'; projection: Projection}
  | {tag: 'Partial'; holes: Hole[]; timeline: {sequence: number; input: string}[]};

/** Grade 1. Folds the checkpoint and every recorded page into a projection, or names what is missing. */
export function replay(recording: Recording): ProjectionVerdict {
  const holes: Hole[] = [], {checkpoint, entries, next} = recording;
  const first = entries[0]?.sequence ?? next;
  if (recording.capture !== 'payload' || !checkpoint.projection) holes.push({from: 0, to: next - 1, reason: 'CaptureLevel'});
  else if (checkpoint.sequence !== first) holes.push({from: checkpoint.sequence, to: first - 1, reason: 'MissingStart'});
  for (const range of recording.lost) holes.push({...range});
  const projection = copyProjection(checkpoint.projection ?? emptyProjection());
  let expected = first;
  for (const entry of holes.length ? [] : entries) {
    if (entry.sequence !== expected++ || !entry.payload) { holes.push({from: entry.sequence, to: entry.sequence, reason: 'Malformed'}); break; }
    try {
      const bytes = Uint8Array.from(entry.payload.output.match(/../g) ?? [], byte => parseInt(byte, 16));
      const {pull, refusal} = StepOutput.decode(bytes);
      const intent = entry.detail?.intent;
      if ((entry.input === 'Host.Call' || entry.input === 'Restore') && refusal.tag === 'None' && typeof intent === 'string')
        projection.pending.push(intent);
      if (entry.input === 'Forget') forget(projection, typeof entry.detail?.intents === 'string' ? entry.detail.intents.split(',') : undefined);
      if (pull.tag === 'Some' && pull.value.tag === 'Page') fold(projection, pull.value.value.unit);
    } catch { holes.push({from: entry.sequence, to: entry.sequence, reason: 'Malformed'}); break; }
  }
  if (holes.length === 0) return {tag: 'Complete', projection};
  return {tag: 'Partial', holes, timeline: entries.map(({sequence, input}) => ({sequence, input}))};
}

/** What only another party can supply. A client capture never produces either. */
export interface Evidence {
  /** Grade 2: the scenario verdict of a `sim.world` run of this capture over a starting Store fixture. */
  world?: {fixture: string; driver: string; verdict: string; concurrentWriters: 'Recorded' | 'Missing'};
  /** Grade 3: an operator-sealed serving tape and the verdict of its own replay. */
  serving?: {tape: string; verdict: string};
}
export type GradeVerdict<T> = ({tag: 'Established'} & T) | {tag: 'Unsupported'; reason: string};
export interface Repro {
  format: typeof reproFormat;
  /** The highest grade the attached evidence establishes. 0 is a partial timeline. */
  grade: 0 | 1 | 2 | 3;
  recording: Recording;
  projection: ProjectionVerdict;
  world: GradeVerdict<NonNullable<Evidence['world']>>;
  serving: GradeVerdict<NonNullable<Evidence['serving']>>;
}

export function exportRepro(recording: Recording, evidence: Evidence = {}): Repro {
  const projection = replay(recording), {world, serving} = evidence;
  const present = (...fields: (string | undefined)[]) => fields.every(field => typeof field === 'string' && field.length > 0);
  const worldVerdict: Repro['world'] = !world || !present(world.fixture, world.driver)
    ? {tag: 'Unsupported', reason: 'no starting Store fixture and deterministic driver attached'}
    : !present(world.verdict) ? {tag: 'Unsupported', reason: 'no sim.world scenario verdict attached'}
    : projection.tag !== 'Complete' ? {tag: 'Unsupported', reason: 'the client capture has holes'}
    : {tag: 'Established', ...world};
  const servingVerdict: Repro['serving'] = !serving || !present(serving.tape, serving.verdict)
    ? {tag: 'Unsupported', reason: 'no operator-sealed tape and separate replay verdict referenced'}
    : {tag: 'Established', ...serving};
  const grade = servingVerdict.tag === 'Established' ? 3 : worldVerdict.tag === 'Established' ? 2 : projection.tag === 'Complete' ? 1 : 0;
  return {format: reproFormat, grade, recording, projection, world: worldVerdict, serving: servingVerdict};
}

const taps = new WeakMap<Options, Tap>();

class TappedClient extends Client {
  protected override reduce(input: KernelEvent): Transition {
    const result = super.reduce(input);
    taps.get(this.options)!.record(input, result);
    return result;
  }
}

/** Opens a live client whose kernel step is recorded. The client behaves as `Client.open` makes it. */
export async function open(options: Options, tap: TapOptions = {}): Promise<{client: Client; tap: Tap}> {
  const recorder = new Tap(options, tap);
  taps.set(options, recorder);
  const client = await TappedClient.open(options);
  return {client, tap: recorder};
}
