import {resolveSettings} from './client-api.js';
import {ClientError, WindowRefused, connectionError, type EventTransport, type Options, type State} from './client-api.js';
export {Behind, ClientError, StorageVersion, SubjectTooLong, WindowRefused} from './client-api.js';
export type {EntryKind, EventTransport, Identity, Options, State, Transport} from './client-api.js';
import {afterTurn, listenForBrowserWake, openBrowserSocket, type Socket} from './browser.js';
import {copyWant, indexWants} from './bindings.js';
import {applyQueue, claimStream, leaseIdleStream, leaseStreams, sameCaller, emptyStream, fresh, hex, maxU64, randomGeneration, streamHex,
  replaceStream, RECOVERY_VERSION, u64, validCaller, validHttpRequest, type Caller, type HttpRequest, type Installation, type Lease, type QueueEdits, type StreamId, type StreamRecord} from './persistence.js';
export {CorruptState, RECOVERY_VERSION, intact, validCaller, validHttpRequest} from './persistence.js';
export type {Clock, Socket} from './browser.js';
export type {Caller, HttpRequest, Installation, Lease, Pending, QueueEdits, RetainedOutcome, Storage, Stored, StreamId, StreamRecord} from './persistence.js';
import {subscriptionReader, type CallOptions, type Sub, type Subscription, type SubscriptionCodec} from './image.js';
import type {Item} from './queues.js';
import type {Fate, PendingCall, Publication} from './publication.js';
export type {Fate, PendingCall, Publication, Publications} from './publication.js';
import {type LiveRoom, type RoomCodec, type RoomHandlers} from './room.js';
import {subscribeHttp} from './http-subscribe.js';
import {type DecodePayload} from './event.js';
import {intentBytes} from './publication-driver.js';
export type {DecodePayload, EventGap, Occurrence} from './event.js';
export type {LiveRoom, PeerId, RoomCodec, RoomFullReason, RoomHandlers, RoomPeer, RoomPeersChange, RoomPlayout, RoomSample, ValueCodec} from './room.js';
export {RoomPlayouts} from './room.js';
export type {Access, CallOptions, Change, Frozen, RowChange, Subscription, SubscriptionCodec, SubscriptionControl} from './image.js';
import {canReconnect, credential, current, laneOwed, ownsHttp, stableMs, type Phase} from './state.js';
import {Frame as protocolFrame, initialState, pendingIntents, step, type SessionAction} from './kernel.js';
import type {IntentPhase, Open, PendingIntent} from './protocol/step.js';
import {callHeader, encodeCall, SendWindow} from './credit.js';
import {LinkProbe} from './round-trip.js';
export type {RoundTrip} from './round-trip.js';
import {subprotocol} from './protocol/frame.js';
// Offered after `subprotocol`. A Place on another wire revision selects it, then sends Close 4405.
const neutralSubprotocol = 'hirsel';
// The fixed prefix of the subprotocol entry that carries a page's credential; the rest of the
// entry is the token in unpadded base64url.
const bearerEntry = 'hirsel.bearer.';
function base64url(bytes: Uint8Array): string {
  let binary = '';
  for (let at = 0; at < bytes.length; at += 8192) {
    binary += String.fromCharCode(...bytes.subarray(at, at + 8192));
  }
  return btoa(binary).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
}
import type {CallItem, Done, Frame, LocalItem, Refusal, Want} from './protocol/frame.js';
import type {Outcome} from './outcome.js';
export type {Done, Entry, Fault, Frame, Group, Part, Refusal, Room, Row as SlotRow, Want} from './protocol/frame.js';
export type {Option, Codec} from './protocol/codec.js';
export type {Outcome, SubscriptionEnd} from './outcome.js';
import {buildCallFrame, callDemand, deadlineRefused, expired, indexBindings, owner, pendingFor, loadLanes, mintStream, needsRemint, queueWaiter, readInstallation,
  recoverLanes, rejectLaneCall, settledRecord, storedAnswers, takeCalls, takeRecovery, type Binding, type Completion, type Lane, type QueuedCall, type Waiter} from './lanes.js';
import {Session} from './session.js';
import {credentialUsable, httpVerdict, recordHttpRefusal, sendHttp, type HttpAttempt, type HttpReply} from './delivery.js';
export type {HttpReply} from './delivery.js';
const futureSlackMs = 300000n;
const gone: Outcome<Uint8Array> = {tag: 'Failed', value: {tag: 'Gone'}};
const isError = (value: unknown) => value !== null && typeof value === 'object' && 'tag' in value && value.tag === 'Error';

export class Client extends Session implements EventTransport {
  static async open(options: Options): Promise<Client> {
    if (options.kinds.length !== options.wants.length || options.wants.some((want, i) =>
      (options.kinds[i] === 'transact') !== (want.recovery?.tag === 'Some')) ||
      (options.stubs !== undefined && options.stubs.length !== options.wants.length))
      throw new ClientError('InvalidBindings');
    if (Object.hasOwn(options, 'deadlineMs')) throw new RangeError('Unknown client option deadlineMs');
    // A driver that does not hold this version's three record kinds is refused (sdk.md "Storage records").
    if (options.storage.version !== RECOVERY_VERSION) throw new ClientError('StorageUnavailable');
    const settings = resolveSettings(options.settings);
    const config: Open = options.open ?? {required: [{tag: options.crashDurable ? 'CrashDurable' : 'SessionMemory'}],
      hard: {bytes: 8388608n, work: 1048576n}, reserve: {bytes: 1024n, work: 256n}};
    const lock = await options.storage.lock('install', true);
    if (!lock) throw new ClientError('StorageUnavailable');
    const leased: Array<[string, Lease]> = [];
    try {
      const {state, reset} = await readInstallation(options.storage);
      // A stored intent whose entry the loaded bindings do not name is sent as stored, so its
      // entry joins the Hello and the Place answers for it (CLIENT-SPEC §6 "Entries").
      const wants = options.wants.map(copyWant), kinds = [...options.kinds];
      for (const {want} of Object.values(state.queue)) if (indexWants(wants)(want) === undefined) {
        wants.push(copyWant(want)); kinds.push('transact');
      }
      const kernel = initialState({wants: wants.length, hasCredentialSource: options.credential !== undefined},
        ['SessionMemory', 'Live', ...(options.storage.durability === 'crash' ? ['CrashDurable' as const] : [])], wants, undefined,
        {bytes: BigInt(settings.queueBytes), work: BigInt(settings.queueIntents)});
      const bindingFor = indexBindings(kernel.findWant, kinds);
      const refusal = step(kernel, {tag: 'Host', value: {tag: 'Open', value: config}}).refusal;
      if (refusal.tag === 'Some') throw new ClientError(refusal.value.tag);
      const {lanes, lost} = await loadLanes(options, bindingFor, leased, state, reset);
      const client = new this(options, state, wants, bindingFor, lanes, settings, kernel);
      // The refusal check above ran the same pure step. This one is the session's first input.
      const opened = client.reduce({tag: 'Host', value: {tag: 'Open', value: config}});
      const {fates, changed} = await client.restore(state, leased);
      if (changed) await options.storage.write(state);
      // A new recovery scope keeps no snapshot of the old one (CLIENT-SPEC §6 "Image snapshot").
      if (reset) await options.storage.clearImages();
      await lock.release();
      // Calls a previous session left in flight without a stored key end here, in the session stream.
      // A reset installation lost every stored key, so its unknown work has no intent to name.
      for (const intent of lost) client.publications.record({fate: {intent: intent ?? (client.intentPrefix | ++client.nextIntent),
        outcome: {tag: 'LocallyUnknown'}}});
      for (const fate of fates) client.publications.record({fate});
      await client.effects(opened.state.phase, opened.actions);
      client.removeBrowserWake = listenForBrowserWake(() => {
        if (client.phase.tag === 'Backoff') client.post({tag: 'BackoffElapsed', epoch: client.phase.epoch});
      });
      return client;
    } catch (error) {
      for (const [, lease] of leased) await lease.release();
      await lock.release(); throw error;
    }
  }
  // Adopts the ownerless queues of the session's Caller and loads `pending` from storage.
  private async restore(state: Installation, leased: ReadonlyArray<readonly [string, ...unknown[]]>): Promise<{fates: Fate[]; changed: boolean}> {
    const {edits, restore, fates} = await this.queues.adopt(state, new Set(leased.map(([name]) => name)));
    applyQueue(state.queue, edits);
    for (const lane of this.lanes.values()) {
      const pending = lane.record.pending;
      if (pending && !this.queues.attach(lane)) this.reduce({tag: 'Restore', intent: {intent: intentBytes(pending.intent),
        queue: new Uint8Array(), order: pending.order, entry: pending.want, arguments: pending.args, phase: {tag: 'Persisted', value: pending.p}}});
    }
    for (const intent of restore) this.reduce({tag: 'Restore', intent});
    this.intentsChanged();
    return {fates, changed: Object.keys(edits).length > 0};
  }
  /** Resolves once the stored installation, queues and retained failures are loaded. It never waits for a connection. */
  whenOpen(): Promise<void> {
    return this.state === 'StorageUnavailable' ? Promise.reject(new ClientError('StorageUnavailable')) : Promise.resolve();
  }
  protected async effects(scope: Phase, actions: readonly SessionAction[]): Promise<void> {
    const {epoch} = scope;
    for (const action of actions) {
      if (!current(this.phase, scope)) return;
      switch (action.tag) {
        case 'State': this.setState(action.state); break;
        case 'CancelTimers':
          for (const timer of [this.timer, this.stableTimer, ...[...this.lanes.values()].map(lane => lane.retry)])
            if (timer !== undefined) this.clock.clear(timer);
          this.timer = this.stableTimer = undefined;
          for (const lane of this.lanes.values()) lane.retry = undefined;
          break;
        case 'ClearSubscriptions': this.publications.invalidate(); break;
        case 'CloseSocket': {
          const socket = this.socket;
          this.socket = undefined;
          this.probe?.stop();
          this.window = undefined;
          this.absent.clear();
          this.nextLocal = 0n;
          for (const [id, call] of this.local) {
            if (!call.queue) void this.finishLocal(id, {tag: 'LocallyUnknown'});
            else { this.local.delete(id); this.queues.lost(call); }
          }
          for (const lane of this.lanes.values()) { lane.abort?.abort(); lane.abort = undefined; }
          socket?.close();
          void this.complete(action.effect!.operation, {tag: 'Done'});
          break;
        }
        case 'OpenSocket': this.openSocket(action.effect!.operation, epoch); break;
        case 'SendHello': {
          const {request, operation} = action.effect!;
          if (request.tag !== 'Send' || request.value.tag !== 'Hello') break;
          this.helloWant = request.value.values[1];
          await this.installation(async () => this.writeFrame(request.value, epoch, operation));
          break;
        }
        case 'RefreshCredential': {
          const operation = action.effect!.operation;
          const complete = (bytes?: Uint8Array) => this.enqueue(() => this.complete(operation,
            {tag: 'Credential', value: bytes ? {tag: 'Some', value: bytes} : {tag: 'None'}}));
          void Promise.resolve().then(this.options.credential!).then(complete, () => complete()).catch(() => {});
          break;
        }
        case 'RecordLoss':
          this.closeCode = action.closeCode;
          void this.enqueue(async () => {
            if (!current(this.phase, scope)) return;
            await this.noteLost([...this.lanes.values()]);
            await this.run({tag: 'LossRecorded', epoch});
          }).catch(() => {});
          break;
        case 'Begin': this.post({tag: 'Begin', epoch}); break;
        case 'ResetReady':
          this.ready = new Promise((resolve, reject) => {this.readyResolve = resolve; this.readyReject = reject;});
          void this.ready.catch(() => {});
          break;
        case 'ArmBackoff':
          this.timer = this.arm(this.clock.random() * action.maxMs, () => this.post({tag: 'BackoffElapsed', epoch}));
          break;
        case 'ArmRetry': {
          const lane = this.lanes.get(action.lane);
          if (!lane) break;
          if (lane.retry !== undefined) this.clock.clear(lane.retry);
          lane.retry = this.arm(this.clock.random() * action.maxMs, () => this.post({tag: 'RetryElapsed', epoch, lane: lane.id}));
          break;
        }
        case 'BindWelcome': await this.bindWelcome(action.frame, epoch, action.effect!.operation); break;
        case 'ReadWelcomeClock':
          await this.complete(action.effect.operation, {tag: 'Time', value: BigInt(Math.floor(this.clock.now()))}); break;
        case 'Credit':
          if (this.window?.apply(...action.frame.values)) this.schedulePump();
          break;
        case 'WindowRefused': await this.refuseWindow(...action.frame.values); break;
        case 'Placed':
          if (action.entry.tag === 'Gone') this.absent.add(action.index);
          break;
        case 'BecomeReady':
          this.stableTimer = this.arm(Math.max(0, stableMs - (this.clock.now() - action.welcomedAt)),
            () => this.post({tag: 'StableElapsed', epoch, at: this.clock.now()}));
          this.probe?.start();
          // An ask the session did not answer is sent again; the read changes nothing.
          if (action.effect?.request.tag === 'Send')
            await this.send(action.effect.request.value, epoch, action.effect.operation);
          await this.startSession(epoch);
          break;
        case 'Update': await this.publications.receive(action.frame, epoch); break;
        // A lane freed its unit inside a storage step; the queue moves once that step is done.
        case 'SendPending': this.schedulePump(); break;
        case 'ContinueFrame': this.subscriptions.flushRooms(); this.schedulePump(); break;
        case 'RejectReady':
          this.publications.end(scope);
          this.readyReject(connectionError(this.phase, action.code)); break;
        case 'RejectCalls':
          for (const lane of this.lanes.values()) rejectLaneCall(lane, connectionError(this.phase, action.code));
          break;
        case 'Finish':
          for (const lane of this.lanes.values()) if (lane.record.pending) this.finish(lane, {tag: action.outcome});
          break;
      }
    }
  }
  private openSocket(attempt: bigint, epoch: number): void {
    let socket: Socket;
    // The neutral entry lets a Place on another wire revision answer Close 4405 instead of HTTP 400.
    // A page cannot set a header on its WebSocket upgrade, so the credential is one more
    // offered subprotocol entry (RUNNER-SPEC "Upgrade credential"). The Place selects only
    // the wire revision.
    const token = credential(this.phase);
    const offered = token ? [subprotocol, neutralSubprotocol, bearerEntry + base64url(token)] : [subprotocol, neutralSubprotocol];
    try { socket = (this.options.socket ?? openBrowserSocket)(this.options.url, offered); }
    catch { void this.apply({tag: 'Lost', values: [attempt, 1006]}); return; }
    this.socket = socket; socket.binaryType = 'arraybuffer';
    socket.onopen = () => { void this.enqueue(() => {
      if (current(this.phase, {epoch})) this.reduce({tag: 'Demand', value: this.callDemand()});
      return this.complete(attempt, {tag: 'Done'});
    }); };
    const {hard, reserve} = this.kernel.open!;
    const receive = this.inbox.receiver(epoch, this.options.frame ?? protocolFrame, hard.bytes - reserve.bytes, {
      schedule: drain => { void this.enqueue(drain).catch(() => {}); },
      capacity: bytes => { void this.enqueue(() => this.publications.rawCapacity(bytes, epoch)).catch(() => {}); },
      frame: frame => this.apply({tag: 'Received', values: [attempt, frame]}),
      invalid: () => this.incompatible(1007, epoch),
      settle: frames => this.publications.receiveAdjacent(frames, epoch),
    });
    const probe = this.probe = new LinkProbe(this.clock, this.options.frame ?? protocolFrame, bytes => socket.send(bytes));
    let open = true;
    socket.onmessage = event => { if (open && current(this.phase, {epoch}) && !probe.receive(event.data)) receive(event); };
    socket.onclose = ({code}) => {
      open = false;
      probe.stop();
      // A send that was waiting for the installation lock must not reach a closed socket.
      if (this.socket === socket) this.socket = undefined;
      // The images clear in the turn that observes the close. The loss itself is ordered
      // after the frames this socket delivered before it.
      if (current(this.phase, {epoch})) {
        this.reduce({tag: 'RetireInstances'});
        this.publications.invalidate();
      }
      void this.enqueue(() => this.apply({tag: 'Lost', values: [attempt, code]}));
    };
    // The Close event distinguishes a peer Close from browser status 1006.
    socket.onerror = () => {};
  }
  protected incompatible(code: number, epoch = this.phase.epoch): Promise<void> {
    return this.run({tag: 'Incompatible', code, epoch});
  }
  reconnect(): void {
    if (!canReconnect(this.phase)) throw connectionError(this.phase, this.state);
    void this.apply({tag: 'Host', value: {tag: 'Reconnect'}});
  }
  private async bindWelcome(frame: Extract<Frame, {tag: 'Welcome'}>, epoch: number, acquire: bigint): Promise<void> {
    const [caller, wireEpoch, grant, frameMax, , , , , now, retention] = frame.values;
    if (!validCaller(caller) || !u64(wireEpoch) || !Number.isInteger(frameMax) || frameMax < callHeader ||
        !u64(now) || !u64(retention)) { await this.incompatible(1007, epoch); return; }
    const previous = this.caller;
    if (!sameCaller(previous, caller)) {
      await this.installation(async state => {
        if (!current(this.phase, {epoch})) return;
        // No snapshot of the last bound Caller outlives the change (CLIENT-SPEC §6 "Image snapshot").
        await this.snapshots.clear();
        const lanes = [...this.lanes.values()];
        if (previous && (previous.issuer !== 1 || caller.issuer !== 1)) { await this.switchCaller(state, caller); return; }
        state.caller = caller;
        if (previous) {
          this.publications.emit({tag: 'Gap', handles: [], events: [], fates: [], scopeChanged: true});
          // The new Caller owns none of these streams: retire them all and go on with one fresh stream.
          for (const {stream} of lanes) state.streams[stream] = {...state.streams[stream], retired: true};
          const moved = this.queues.move(caller);
          applyQueue(state.queue, moved.edits);
          const [first, ...rest] = lanes, record = emptyStream(caller);
          await this.moveStream(first, state, 'pending-' + hex(randomGeneration(), 32), record, true);
          moved.applied();
          // Publish the committed stream even if the transport went away during the write.
          for (const lane of lanes) if (lane.record.pending) this.finish(lane, {tag: 'LocallyUnknown'});
          for (const lane of rest) await this.dropLane(lane);
          this.httpPending.replace(first, record);
        } else {
          for (const lane of lanes) state.streams[lane.stream] = {...lane.record, caller};
          const bound = this.queues.bind(caller);
          applyQueue(state.queue, bound.edits);
          this.caller = caller;
          await this.writeStorage(state);
          bound.applied();
          for (const lane of lanes) this.httpPending.replace(lane, state.streams[lane.stream]);
        }
        this.caller = caller;
      });
    }
    if (!current(this.phase, {epoch})) return;
    this.keyed.sample(now, retention);
    this.window = new SendWindow(wireEpoch, grant, frameMax, this.helloWant);
    await this.complete(acquire, {tag: 'Acquired', values: [acquire, {
      generation: acquire, streams: this.recovery.streams(this.lanes.values(), Object.fromEntries(
        [...this.lanes.values()].map(lane => [lane.stream, lane.record])), this.caller),
    }]});
  }
  // A Welcome named another Caller. The intents and streams of the previous one stay in storage
  // untouched, and the session goes on with the new Caller's own (CLIENT-SPEC §6 "Caller").
  private async switchCaller(state: Installation, caller: Caller): Promise<void> {
    const error = new ClientError('CallerChanged');
    this.publications.emit({tag: 'Gap', handles: [], events: [], fates: [], scopeChanged: true});
    for (const call of this.calls) call.reject(error);
    this.calls.clear();
    for (const lane of [...this.lanes.values()]) { rejectLaneCall(lane, error); await this.dropLane(lane); }
    await this.queues.release(error);
    this.reduce({tag: 'Forget'});
    state.caller = this.caller = caller;
    const leased = await leaseStreams(this.options.storage, state);
    if (leased.length === 0) throw new Error('stream lease unavailable');
    const lost: bigint[] = [];
    for (const [stream, lease, binding] of recoverLanes(state, leased, this.bindingFor, intent => lost.push(intent)).lanes)
      this.addLeased(stream, state.streams[stream], lease, binding);
    const {fates} = await this.restore(state, leased);
    await this.writeStorage(state);
    for (const intent of lost) this.publications.record({fate: {intent, outcome: {tag: 'LocallyUnknown'}}});
    for (const fate of fates) this.publications.record({fate});
  }
  /** The session Caller's intents, in every connection state. */
  pending(): Omit<PendingIntent, 'arguments'>[];
  pending(access: 'arguments'): PendingIntent[];
  pending(access?: 'arguments'): (PendingIntent | Omit<PendingIntent, 'arguments'>)[] {
    return pendingIntents(this.kernel, access === 'arguments');
  }
  /** The export key and decoded arguments of an intent whose entry, with its fingerprints and
   * recovery, is one the loaded bindings name; undefined if no canonical key is available. */
  decodeIntent(intent: Pick<PendingIntent, 'entry' | 'arguments'>): {key: string; args: unknown} | undefined {
    const slot = this.kernel.findWant(intent.entry), stub = slot === undefined ? undefined : this.options.stubs?.[slot];
    return typeof stub?.key === 'string' ? {key: stub.key, args: stub.args.decode(intent.arguments)} : undefined;
  }
  /** Deletes a retained intent. Rejects with `ClientError('NotRetained')` for any other. */
  acknowledge(intent: bigint): Promise<void> {
    return this.enqueue(() => this.queues.acknowledge(intent));
  }
  observe(listener: (unit: Publication) => void): () => void {
    return this.publications.observe(listener);
  }
  /**
   * Asks the Place for the latest completed position of the Caller's `stream`. The answer is
   * published as a `Latest` unit. One ask is outstanding at a time: a second throws
   * `ClientError('LatestOutstanding')`.
   */
  latest(stream: StreamId): void {
    const {refusal, effects} = this.reduce({tag: 'Host', value: {tag: 'Latest', value: stream}});
    if (refusal.tag === 'Some') throw new ClientError('LatestOutstanding');
    for (const {operation, request} of effects) {
      if (request.tag === 'Send') void this.send(request.value, this.phase.epoch, operation);
    }
  }

  private async startSession(epoch: number): Promise<void> {
    for (const lane of [...this.lanes.values()]) {
      // A recovered call whose entry the loaded bindings no longer name has no known kind, so
      // neither its re-send nor its position can be decided: report it unknown and retire its stream.
      const pending = lane.record.pending;
      if (pending && !pending.http && !lane.binding) await this.retire(lane, 'LocallyUnknown');
      else if (pending && lane.binding && this.absent.has(lane.binding.slot))
        await this.completeCalls([{lane, outcome: gone, advance: false, retire: true}]);
      else if (lane.remintOnWelcome) {
        lane.remintOnWelcome = false;
        await this.remint(lane, this.keyed.at);
      }
    }
    await this.pump();
    await this.subscribeAll();
    if (current(this.phase, {epoch})) this.readyResolve();
  }
  call<R>(want: Want, args: Uint8Array, decode: (bytes: Uint8Array) => R, options?: CallOptions): PendingCall<Outcome<R>> {
    let decoded: {bytes: Uint8Array; value: R} | undefined;
    const read = (bytes: Uint8Array) => decoded?.bytes === bytes ? decoded.value : decode(bytes);
    const work = this.queueCall(want, args, options, undefined, bytes => {
      decoded = {bytes, value: decode(bytes)};
    }, bytes => isError(read(bytes)));
    return Object.assign(work.then((outcome): Outcome<R> => outcome.tag === 'Returned'
      ? {tag: 'Returned', value: read(outcome.value)} : outcome),
      {intent: work.intent, domainError: () => isError(decoded?.value), stored: work.stored});
  }
  /** @internal Used by generated Subscribe bindings. */
  httpSubscribe(...args: Parameters<typeof subscribeHttp> extends [unknown, ...infer Rest] ? Rest : never) {
    return subscribeHttp(this, ...args);
  }

  /** @internal Used by generated Subscribe bindings to share session recovery. */
  httpSubscribeCredential(signal: AbortSignal) { return this.httpAuthority.credential(signal); }

  callHttp(want: Want, request: HttpRequest): Promise<Outcome<HttpReply>> & {readonly intent?: bigint} {
    if (!this.options.http || !validHttpRequest(request)) return Promise.reject(new ClientError('InvalidHttpRequest'));
    const work = this.queueCall(want, new Uint8Array(), undefined, {...request});
    return Object.assign(work.then((outcome): Outcome<HttpReply> => outcome.tag === 'Returned'
      ? {tag: 'Returned', value: JSON.parse(new TextDecoder().decode(outcome.value)) as HttpReply} : outcome),
      {intent: work.intent});
  }
  private queueCall(want: Want, args: Uint8Array, options?: CallOptions, http?: HttpRequest,
    validate?: (bytes: Uint8Array) => unknown, failed?: (bytes: Uint8Array) => boolean): PendingCall<Outcome<Uint8Array>> {
    const {signal, queue: key = ''} = options ?? {};
    const intent = this.intentPrefix | ++this.nextIntent;
    const refuse = (error: unknown) => Object.assign(Promise.reject<Outcome<Uint8Array>>(error), {intent});
    const binding = http ? undefined : this.bindingFor(want);
    // A transact call is a stored intent: it is accepted with or without a transport.
    const stored = binding?.kind === 'transact';
    if (stored && options?.queue !== undefined && (typeof key !== 'string' || key === '' || new TextEncoder().encode(key).length > 64))
      throw new RangeError('SDK call option queue must be a string of 1 through 64 UTF-8 bytes');
    if (signal?.aborted) return refuse(signal.reason);
    if (stored ? this.state === 'Closed' || this.state === 'Fenced' || this.state === 'StorageUnavailable' : !credentialUsable(this.state))
      return refuse(connectionError(this.phase, this.state));
    if (!http && !binding) return refuse(new ClientError('UnknownWant'));
    const deadlineMs = options?.deadlineMs ?? (stored || this.state === 'Ready' ? undefined : this.settings.deadlineMs);
    if (deadlineMs !== undefined && (!Number.isSafeInteger(deadlineMs) || deadlineMs < 0 || deadlineMs > 4294967295))
      return refuse(new ClientError('InvalidDeadline'));
    const copied = binding ? this.wants[binding.slot] : copyWant(want), arg = new Uint8Array(args);
    const wire = stored ? deadlineMs : deadlineMs ?? this.settings.deadlineMs;
    const host = this.reduce({tag: 'Host', value: {tag: 'Call', values: [intentBytes(intent), copied, arg,
      wire === undefined ? {tag: 'None'} : {tag: 'Some', value: wire}, stored ? intentBytes(this.queues.token(key)) : new Uint8Array()]}});
    if (host.refusal.tag === 'Some') {
      const code = host.refusal.value.tag === 'Capacity' ? 'CallQueueFull' : host.refusal.value.tag;
      return refuse(new ClientError(code));
    }
    const fields = {want: copied, args: arg, binding, http, intent, order: host.state.order, validate};
    this.inbox.seal();
    if (stored) {
      let call!: QueuedCall;
      const answer = new Promise<Outcome<Uint8Array>>((resolve, reject) => { call = {...fields, failed, resolve, reject}; });
      const stored = this.queues.submit(call, key, host.state.order, deadlineMs, signal);
      this.intentsChanged();
      return Object.assign(answer, {intent, stored});
    }
    const [call, answer] = queueWaiter(this.clock, fields, signal, deadlineMs,
      (call, why) => { void this.enqueue(() => this.drop(call, why)).catch(() => {}); });
    this.calls.add(call);
    this.schedulePump();
    return answer;
  }
  // Ends one call by its own deadline (no `error`) or its signal; other calls and lanes go on.
  // A key nothing was stored under is dropped, so the call is refused and its position stays
  // free. Otherwise the lane keeps recovering under its key and its Fate arrives in the session stream.
  private async drop(call: Waiter, why: {error?: unknown}, locked = false): Promise<void> {
    const end = (outcome: Outcome<Uint8Array>, settled = true) => {
      if (settled) this.publications.record({fate: {intent: call.intent, outcome}});
      if ('error' in why) call.reject(why.error); else call.resolve(outcome);
    };
    if (this.calls.delete(call as QueuedCall)) { end(deadlineRefused); return; }
    for (const [id, pending] of this.local) if (pending === call) {
      await this.finishLocal(id, {tag: 'LocallyUnknown'});
      return;
    }
    const lane = [...this.lanes.values()].find(lane => lane.call === call);
    if (!lane) return;
    const owed = laneOwed(this.phase, lane.id);
    const pending = lane.record.pending, stored = this.queues.item(call);
    if (!owed && pending && !pending.inflight && pending.untouched) {
      // The Place has not admitted this position, so a stored intent ends here with the refusal.
      const settled = this.queues.settle(pending.queue, {tag: 'LocalRefusal', value: 'Deadline'});
      await this.edit(lane, record => { delete record.pending; }, locked, settled.edits);
      if (lane.call !== call) return;
      settled.applied();
      lane.call = undefined;
      lane.binding = undefined;
      await this.run({tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id});
      end(deadlineRefused);
    } else if (stored) this.queues.unwait(stored);
    else {
      lane.call = undefined;
      end({tag: 'LocallyUnknown'}, false);
    }
  }
  protected async expire(item: Item): Promise<void> {
    if (item.lane) await this.drop(item.call, {}); else this.queues.unwait(item);
  }
  private waiting = () => [...this.queues.heads(), ...this.calls];
  private callDemand = () => callDemand(this.lanes.values(), this.local.values(), this.waiting());
  private async refuseWindow(wireEpoch: bigint, head: number, max: number): Promise<void> {
    if (wireEpoch !== this.window?.epoch || this.callDemand().head_bytes !== head) return;
    this.window.refused();
    const oldest = [...this.lanes.values()].find(lane => lane.record.pending &&
      !lane.record.pending.http && !lane.record.pending.inflight);
    if (oldest) {
      // Recovery may refer to work sent on a previous connection.
      await this.retire(oldest, 'LocallyUnknown');
    } else {
      const call = this.waiting().find(call => !call.http);
      call?.reject(new WindowRefused(head, max));
      if (call?.queue) await this.queues.refuse(call, 'WindowRefused');
      else if (call) this.calls.delete(call);
    }
    this.schedulePump();
  }
  private async pump(): Promise<void> {
    if (this.phase.tag !== 'Ready' || !this.window) return;
    const {epoch} = this.phase, window = this.window;
    await this.queues.sweep();
    for (const call of this.queues.heads()) if (this.absent.has(call.binding!.slot)) await this.queues.refuse(call, gone);
    for (const call of this.calls) {
      if (call.deadlineAt !== undefined && expired(call, this.clock.now())) {
        await this.drop(call, {});
      } else if (call.binding && this.absent.has(call.binding.slot)) {
        this.calls.delete(call);
        this.publications.record({fate: {intent: call.intent, outcome: gone}, call});
      } else if (call.http) {
        const recovered = this.httpPending.find(call.want, call.http);
        if (!recovered) continue;
        this.calls.delete(call);
        if (recovered.call) this.publications.reject(call, new ClientError('AlreadySending'));
        else {
          recovered.call = call;
          recovered.connectDenied = false;
        }
      }
    }
    for (const lane of this.lanes.values()) {
      if (lane.call?.deadlineAt !== undefined && expired(lane.call, this.clock.now())) await this.drop(lane.call, {});
    }
    if (!current(this.phase, {epoch}) || this.phase.tag !== 'Ready') return;
    const {ready, count, bytes} = takeRecovery(this.lanes.values(), window, this.phase);
    const {stored: take, local} = takeCalls(this.waiting(), window, count, bytes);
    // The one send of an unrecovered intent is recorded before it leaves.
    if (local.some(call => call.queue) && !await this.installationLock(() => this.queues.sending(local))) return;
    if (!current(this.phase, {epoch})) return;
    if (take.length || ready.length) {
      // A queue keeps its stream while it holds an intent, and no other call takes that stream.
      const kept = this.queues.reserved();
      const idle = [...this.lanes.values()].filter(lane => !lane.record.pending && !lane.call && !kept.has(lane));
      const free = take.map(call => { const own = this.queues.laneOf(call); return own && !own.record.pending ? own : idle.shift(); });
      const now = this.keyed.now(), age = this.keyed.retention / 2n - futureSlackMs - BigInt(this.settings.deadlineMs) - 1n;
      const refresh = (lane: Lane) => needsRemint(lane.record, this.installationId, now, age);
      const needsDirectory = free.some(lane => !lane?.record.id || refresh(lane)) || ready.some(refresh);
      const send = async (state?: Installation) => {
        if (take.length > 0) {
          const dispatched = await this.dispatch(take, free, state);
          if (!dispatched) return;
          ready.push(...dispatched);
        }
        if (current(this.phase, {epoch})) await this.prepareLanes(ready, local, epoch, now, refresh, state);
      };
      if (needsDirectory) await this.installation(send);
      else await this.installationLock(send);
    } else if (local.length > 0) {
      this.sendCallFrame(epoch, [], local);
    }
    if (!current(this.phase, {epoch})) return;
    // Spend existing credit first, then report the remaining demand and return excess.
    const update = window.request(this.callDemand());
    if (update) this.writeFrame(update, epoch);
  }
  protected schedulePump(): void {
    if (this.pumpQueued) return;
    this.pumpQueued = true;
    afterTurn(() => {
      void this.enqueue(() => { this.pumpQueued = false; return this.pump(); }).catch(() => {});
    });
  }
  private async dispatch(take: readonly QueuedCall[], free: readonly (Lane | undefined)[], state?: Installation): Promise<Lane[] | undefined> {
    if (this.phase.tag !== 'Ready') return;
    for (const call of take) this.calls.delete(call);
    this.reduce({tag: 'IntentPhases', updates: take.map(({intent}) => ({intent, phase: {tag: 'Preparing'}}))});
    const claimed: Array<{lane: Lane; stream: string; lease: Lease}> = [];
    try {
      const used: Lane[] = [], edits: Record<string, StreamRecord> = {};
      for (const [index, call] of take.entries()) {
        const lane = free[index] ?? await this.addLane(state!);
        const before = state?.streams[lane.stream] ?? lane.record;
        if (before.id === undefined) {
          const id = mintStream(this.keyed.now()), stream = streamHex(id);
          const record = {...before, id, minter: this.installationId};
          record.pending = pendingFor(record, call, this.installationId);
          claimed.push({lane, stream, lease: await claimStream(this.options.storage, state!, lane.stream, stream, record, false)});
        } else edits[lane.stream] = {...before, pending: pendingFor(before, call, this.installationId)};
        used.push(lane);
      }
      if (state) {
        Object.assign(state.streams, edits);
        await this.writeStorage(state);
      } else if (!await this.patchStorage(edits)) {
        for (const call of take) this.publications.reject(call, new ClientError('Fenced'));
        return;
      }
      for (const {lane, stream, lease} of claimed.splice(0)) await this.swapLease(lane, stream, lease);
      for (const [index, lane] of used.entries()) {
        const call = take[index];
        lane.call = call;
        lane.binding = call.binding;
        this.queues.bound(call, lane);
        this.httpPending.replace(lane, (state?.streams ?? edits)[lane.stream]);
      }
      this.reduce({tag: 'IntentPhases', updates: used.map(({record: {pending}}) =>
        ({intent: pending!.intent, phase: {tag: 'Persisted', value: pending!.p}}))});
      return used;
    } catch (error) {
      for (const {lease} of claimed) await lease.release();
      for (const call of take) call.reject(error);
      throw error;
    }
  }
  private async addLane(state: Installation): Promise<Lane> {
    const [stream, lease] = await leaseIdleStream(this.options.storage, state, this.caller, this.streams);
    return this.addLeased(stream, state.streams[stream], lease);
  }
  private async prepareLanes(lanes: readonly Lane[], local: readonly QueuedCall[], epoch: number,
    now: bigint, refresh: (lane: Lane) => boolean, state?: Installation): Promise<void> {
    const wire = this.settings.deadlineMs, edits: Record<string, StreamRecord> = {}, prepared: Lane[] = [];
    for (const lane of lanes) {
      if (lane.call?.deadlineAt !== undefined && expired(lane.call, this.clock.now())) {
        await this.drop(lane.call, {}, true);
        if (state) state.streams[lane.stream] = lane.record;
      }
      if (!current(this.phase, {epoch})) return;
      if (!lane.record.pending) continue;
      await this.run({tag: 'PrepareCall', epoch, lane: lane.id});
      let record = lane.record;
      if (state && refresh(lane)) {
        const id = mintStream(now);
        record = {...record, id, next: 0n, pending: {...record.pending!, p: 0n}};
        await this.moveStream(lane, state, streamHex(id), record);
      }
      const pending = record.pending!;
      const slot = pending.http ? pending.slot : lane.binding!.slot;
      edits[lane.stream] = {...record, sent: true,
        pending: {...pending, slot, inflight: true, untouched: pending.untouched && !pending.inflight}};
      prepared.push(lane);
    }
    if (prepared.length > 0 && !await this.patchStorage(edits)) return;
    const calls: CallItem[] = [];
    const updates: Array<{intent: bigint; phase: IntentPhase}> = [];
    for (const lane of prepared) {
      const record = edits[lane.stream], pending = record.pending!, id = record.id!;
      this.httpPending.replace(lane, record);
      updates.push({intent: pending.intent, phase: {tag: 'Sent', value: pending.p}});
      const delivery = pending.http ? {tag: 'Http', p: pending.p} as const : {tag: 'WebSocket'} as const;
      // Each send carries its own call's remaining time, so the place refuses or abandons it alone.
      const until = lane.call?.deadlineAt ?? this.queues.deadlineAt(lane.call);
      const left = until === undefined ? wire : Math.ceil(until - this.clock.now());
      await this.run({tag: 'SendCall', epoch, lane: lane.id, delivery});
      if (!current(this.phase, {epoch})) continue;
      if (pending.http) this.startHttp(lane, pending.http, id, pending.p, record.caller!, epoch);
      else calls.push({stream: id, p: pending.p, slot: pending.slot,
        deadline_ms: Math.max(1, Math.min(wire, left)), arg: pending.args, trace: {tag: 'None'}});
    }
    this.sendCallFrame(epoch, calls, local, updates);
  }
  private sendCallFrame(epoch: number, calls: CallItem[], waiting: readonly QueuedCall[],
    updates: Array<{intent: bigint; phase: IntentPhase}> = []): void {
    if (!current(this.phase, {epoch}) || !this.window) return;
    const local: LocalItem[] = [];
    const defaultDeadline = this.settings.deadlineMs;
    for (const call of waiting) {
      const item = this.queues.item(call);
      if (!item && !this.calls.delete(call)) continue;
      const remaining = call.deadlineAt === undefined ? defaultDeadline : Math.ceil(call.deadlineAt - this.clock.now());
      if (remaining <= 0) {
        this.publications.record({call, fate: {intent: call.intent, outcome: deadlineRefused}});
        continue;
      }
      if (this.nextLocal === maxU64) {
        this.publications.reject(call, new ClientError('CallIdExhausted'));
        continue;
      }
      const id = ++this.nextLocal;
      this.local.set(id, call);
      if (item) item.local = id;
      updates.push({intent: call.intent, phase: {tag: 'Sent', value: 0n}});
      local.push({id, slot: call.binding!.slot, deadline_ms: Math.min(defaultDeadline, remaining), arg: call.args, trace: {tag: 'None'}});
    }
    if (updates.length) this.reduce({tag: 'IntentPhases', updates});
    const frame = buildCallFrame(this.window, calls, local);
    if (frame) this.writeFrame(frame, epoch);
  }
  private startHttp(lane: Lane, request: HttpRequest, id: StreamId, p: bigint, caller: Caller, epoch: number): void {
    const abort = new AbortController();
    lane.abort = abort;
    const complete = (reply?: HttpAttempt) => { void this.enqueue(async () => {
      if (!current(this.phase, {epoch}) || !ownsHttp(this.phase, lane.id, p)) return;
      lane.abort = undefined;
      if (reply) await this.httpOutcome(lane, p, reply, epoch);
      else await this.retryPending(lane, false, epoch);
    }); };
    void sendHttp(this.options.http!, credential(this.phase), request, id, p, caller, abort.signal).then(complete, () => complete());
  }
  private edit(lane: Lane, fn: (record: StreamRecord) => void, locked = false, queue?: QueueEdits): Promise<boolean> {
    const write = async () => {
      const record = {...lane.record};
      fn(record);
      if (!await this.patchStorage({[lane.stream]: record}, queue)) return false;
      this.httpPending.replace(lane, record);
      return true;
    };
    return locked ? write() : this.installationLock(write);
  }
  private async moveStream(lane: Lane, state: Installation, stream: string, record: StreamRecord, keepOld = false): Promise<void> {
    await this.swapLease(lane, stream, await replaceStream(this.options.storage, state, lane.stream, stream, record, keepOld));
  }
  private async swapLease(lane: Lane, stream: string, lease: Lease): Promise<void> {
    const previous = lane.lease;
    this.streams.delete(lane.stream);
    lane.stream = stream;
    this.streams.set(stream, lane);
    lane.lease = lease;
    this.watchLease(lane, lease);
    await previous.release();
  }
  // Each attempt these lanes had in flight may have been delivered. A granted one may have run
  // its body, and nothing is stored to dedup a re-send, so its call ends LocallyUnknown and the
  // position stays where it was; any other is re-sent under its key.
  private async noteLost(lanes: readonly Lane[]): Promise<void> {
    const lost = lanes.filter(lane => lane.record.pending?.inflight);
    if (lost.length === 0) return;
    await this.installationLock(async () => {
      const granted: Lane[] = [], edits: Record<string, StreamRecord> = {};
      for (const lane of lost) {
        const record = {...lane.record};
        if (lane.binding?.kind === 'granted') {
          granted.push(lane);
          delete record.pending;
        } else record.pending = {...record.pending!, inflight: false, untouched: false};
        edits[lane.stream] = record;
      }
      if (!await this.patchStorage(edits)) return;
      for (const lane of lost) this.httpPending.replace(lane, edits[lane.stream]);
      for (const lane of granted) this.finish(lane, {tag: 'LocallyUnknown'});
    });
  }
  private async remint(lane: Lane, at: bigint): Promise<void> {
    await this.installation(async state => {
      const old = state.streams[lane.stream], pending = old.pending;
      if (!pending?.untouched || pending.remintsLeft !== 1 || old.minter !== state.installation) return;
      const id = mintStream(at);
      const record: StreamRecord = {
        ...emptyStream(old.caller), id, minter: state.installation,
        pending: {...pending, p: 0n, inflight: false, remintsLeft: 0},
      };
      await this.moveStream(lane, state, streamHex(id), record);
      this.httpPending.replace(lane, record);
      await this.run({tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id});
    });
  }
  private async httpOutcome(lane: Lane, p: bigint, attempt: HttpAttempt, epoch: number): Promise<void> {
    const pending = lane.record.pending;
    if (pending?.p !== p || !pending.http || !pending.inflight) return;
    const {refusal, at, retention, ...reply} = attempt;
    if (at !== undefined) this.keyed.sample(at, retention);
    const verdict = httpVerdict(reply, refusal);
    switch (verdict.tag) {
      case 'CredentialLost':
        // Nothing was recorded, so the call stays pending, not in flight, for the same Caller
        // after a fresh credential binds.
        await this.edit(lane, record => { record.pending = {...record.pending!, inflight: false}; });
        if (current(this.phase, {epoch})) await this.run({tag: 'CredentialLost', cause: 'HTTP 401'});
        return;
      case 'SubjectTooLong':
      case 'ConnectDenied': {
        // Binding refused this delivery before dispatch. The subject refusal ends recovery.
        if (!await this.edit(lane, record => recordHttpRefusal(record, verdict.tag === 'SubjectTooLong'))) return;
        lane.connectDenied = verdict.tag === 'ConnectDenied';
        await this.run({tag: 'CallFinished', epoch, lane: lane.id});
        rejectLaneCall(lane, verdict.tag === 'SubjectTooLong' ? verdict.error : new ClientError('ConnectDenied'));
        if (verdict.tag === 'SubjectTooLong' && lane.record.retired) await this.dropLane(lane);
        break;
      }
      case 'Committed': {
        const outcome = {tag: 'Returned' as const, value: new TextEncoder().encode(JSON.stringify(reply))};
        await this.completeCalls([{lane, outcome, advance: true, http: reply}]);
        break;
      }
      case 'Fenced': await this.fence('LocallyUnknown'); break;
      case 'RequestMismatch': await this.fence('RequestMismatch', lane); break;
      case 'HistoryUnavailable': await this.retire(lane, 'LocallyUnknown'); break;
      case 'Retry': await this.retryPending(lane, verdict.proven); break;
      case 'Refused': await this.finishRefusal(lane, verdict.refusal); break;
    }
    await this.pump();
  }
  // `proven`: the place answered that this delivery was not run, so the call stays untouched.
  private async retryPending(lane: Lane, proven: boolean, epoch = this.phase.epoch): Promise<void> {
    if (!proven) await this.noteLost([lane]);
    else await this.edit(lane, record => { record.pending = {...record.pending!, inflight: false}; });
    if (!lane.record.pending) return;
    await this.run({tag: 'RetryCall', epoch, lane: lane.id});
    if (lane.call && expired(lane.call, this.clock.now())) await this.drop(lane.call, {});
  }
  // Settles many lanes' answers in one storage write.
  protected async completeCalls(done: readonly Completion[]): Promise<void> {
    if (done.length === 0) return;
    await this.installationLock(async () => {
      // The stream advance and the intent's deletion or retention are one write.
      const edits: Record<string, StreamRecord> = {}, settled = done.map(completion => {
        edits[completion.lane.stream] = settledRecord(completion);
        return this.queues.settle(completion.lane.record.pending?.queue, completion.outcome, completion.deliveryVersion);
      });
      if (!await this.patchStorage(edits, Object.assign({}, ...settled.map(({edits}) => edits)))) return;
      for (const {applied} of settled) applied();
      for (const {lane, outcome, deliveryVersion} of done) {
        const intent = lane.record.pending?.intent;
        this.httpPending.replace(lane, edits[lane.stream]);
        this.finish(lane, outcome, deliveryVersion, intent);
        if (lane.record.retired) await this.dropLane(lane);
      }
    });
  }
  private async finishRefusal(lane: Lane, refusal: Refusal, deliveryVersion?: bigint): Promise<void> {
    if (lane.record.pending!.untouched) await this.completeCalls([{lane, outcome: {tag: 'Refused', value: refusal}, advance: false, deliveryVersion}]);
    else await this.retire(lane, 'LocallyUnknown');
  }
  protected async outcomes(rows: readonly Done[], deliveryVersion: bigint): Promise<void> {
    await this.completeCalls(storedAnswers(this.streams, rows, deliveryVersion));
    for (const row of rows) {
      const lane = owner(this.streams, row);
      if (!lane) continue;
      const pending = lane.record.pending!, outcome = row.outcome;
      if (outcome.tag === 'Abandoned') await this.retryPending(lane, false);
      else if (outcome.tag === 'Refused') {
        const refusal = outcome.value;
        const future = refusal.tag === 'StreamFuture';
        if (refusal.tag === 'RequestMismatch') await this.fence('RequestMismatch', lane, this.phase.epoch, deliveryVersion);
        else if (refusal.tag === 'HistoryUnavailable' || future) {
          if (!pending.untouched) {
            if (future) await this.retryPending(lane, true);
            else await this.retire(lane, 'LocallyUnknown');
          } else if (pending.remintsLeft === 1 && lane.record.minter === this.installationId) {
            if (future) {
              this.keyed.sample(refusal.value);
              await this.remint(lane, refusal.value);
            } else {
              lane.remintOnWelcome = true;
              await this.run({tag: 'Transient', epoch: this.phase.epoch});
            }
          } else await this.completeCalls([{lane, outcome, advance: false, retire: true, deliveryVersion}]);
        } else if (refusal.tag === 'Overloaded' || refusal.tag === 'Deadline' || refusal.tag === 'Budget') {
          await this.retryPending(lane, true);
        } else await this.finishRefusal(lane, refusal, deliveryVersion);
      } else await this.incompatible(1008);
    }
  }
  protected async finishLocal(id: bigint, outcome: Outcome<Uint8Array>, deliveryVersion?: bigint): Promise<void> {
    const call = this.local.get(id);
    if (!call) return;
    this.local.delete(id);
    if (call.queue) await this.queues.refuse(call, outcome.tag === 'Abandoned' || outcome.tag === 'InDoubt' ? {tag: 'LocallyUnknown'} : outcome, deliveryVersion);
    else this.publications.record({call, fate: {intent: call.intent, outcome, ...(deliveryVersion !== undefined && {deliveryVersion})}});
  }
  private finish(lane: Lane, outcome: Outcome<Uint8Array>, deliveryVersion?: bigint, storedIntent = lane.record.pending?.intent): void {
    void this.run({tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id});
    const call = lane.call;
    const intent = call?.intent ?? storedIntent ?? (this.intentPrefix | ++this.nextIntent);
    lane.call = undefined;
    lane.binding = undefined;
    this.publications.record({call, fate: {intent, outcome, ...(deliveryVersion !== undefined && {deliveryVersion})}});
  }
  // A stream whose history is gone ends its own call and lane; the client and other lanes go on.
  private async retire(lane: Lane, outcome: 'LocallyUnknown'): Promise<void> {
    const settled = this.queues.settle(lane.record.pending?.queue, {tag: outcome});
    if (!await this.edit(lane, record => {
      record.retired = true;
      if (record.pending) record.pending = {...record.pending, inflight: false, untouched: false};
    }, false, settled.edits)) return;
    settled.applied();
    this.finish(lane, {tag: outcome});
    await this.dropLane(lane);
  }
  private async dropLane(lane: Lane): Promise<void> {
    this.lanes.delete(lane.id);
    this.streams.delete(lane.stream);
    this.httpPending.remove(lane);
    this.queues.dropped(lane);
    if (lane.retry !== undefined) this.clock.clear(lane.retry);
    lane.abort?.abort();
    await lane.lease.release();
  }
  // `lane` sent the mismatching request: its call learns why, and every other call is unknown.
  private async fence(outcome: 'LocallyUnknown' | 'RequestMismatch', lane?: Lane, epoch = this.phase.epoch, deliveryVersion?: bigint): Promise<void> {
    await this.installation(async state => {
      if (!current(this.phase, {epoch})) return;
      await this.writeStorage(fresh(state.installation));
      await this.snapshots.clear();
      if (lane?.record.pending && outcome === 'RequestMismatch') {
        this.finish(lane, {tag: 'Refused', value: {tag: 'RequestMismatch'}}, deliveryVersion);
        const {pending, ...record} = lane.record;
        this.httpPending.replace(lane, record);
      }
      await this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'});
    });
  }
  subscribe(want: Want, args: Uint8Array): Subscription;
  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    decode: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    decode?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys> {
    const handle = this.subscriptions.subscribe(want, args, decode);
    this.restoreImage(subscriptionReader(handle)!.state as Sub);
    return handle;
  }
  // A new handle's stored image becomes its image, held and not current, and is published as one
  // replacement with no Fate, unless the instance's own content or a deletion came first.
  private restoreImage(sub: Sub): void {
    void this.snapshots.read(sub).then(found => found && this.enqueue(async () => {
      if (!found.valid()) return;
      const content = this.subscriptions.restore(sub, found.snapshot);
      if (content) this.publications.emit({tag: 'Batch', content: [content], events: [], fates: []});
    })).catch(() => {});
  }
  subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array,
    payload: DecodePayload<P>, codec?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys> {
    if (this.bindingFor(want)?.kind !== 'event') throw new ClientError('UnknownEvent');
    return this.subscriptions.subscribe(want, topic, codec, payload);
  }
  room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys> {
    return this.subscriptions.room(want, args, handlers, decode, live);
  }
  protected roomFrame(frame: Frame): void {
    if (frame.tag !== 'Set' && frame.tag !== 'Send') return;
    const {effects} = this.reduce({tag: 'Host', value: frame});
    for (const {operation, request} of effects) {
      if (request.tag === 'Send') this.writeFrame(request.value, this.phase.epoch, operation);
    }
  }
  protected subscribeAll(): Promise<void> {
    return this.subscriptions.sendPending(() => this.phase.tag === 'Ready',
      sub => this.reduce({tag: 'Host', value: {tag: 'Subscribe', values: [sub.handle, sub.want, sub.args]}}).effects[0],
      (frame, operation) => this.send(frame, this.phase.epoch, operation), () => this.incompatible(1008));
  }
  private writeFrame(frame: Frame, epoch: number, operation?: bigint): void {
    if (!this.socket || !current(this.phase, {epoch})) return;
    operation ??= this.request({tag: 'Send', value: frame});
    try {
      const codec = this.options.frame ?? protocolFrame;
      this.socket.send(frame.tag === 'Call' && codec === protocolFrame
        ? encodeCall(...frame.values) : codec.encode(frame));
      void this.complete(operation, {tag: 'Done'});
    } catch {
      void this.complete(operation, {tag: 'Failed', value: 'transport send failed'});
      void this.run({tag: 'Transient', epoch});
    }
  }
  protected async send(frame: Frame, epoch: number, operation?: bigint): Promise<void> {
    await this.installation(async () => {
      if (current(this.phase, {epoch})) this.writeFrame(frame, epoch, operation);
    });
  }
  async close(): Promise<void> {
    this.removeBrowserWake?.(); this.removeBrowserWake = undefined;
    await this.enqueue(async () => {
      await this.apply({tag: 'Host', value: {tag: 'Close'}});
      const lease = this.kernel.lease;
      const operation = lease === undefined ? undefined : this.request({tag: 'Storage', value: {tag: 'Release', value: lease}});
      for (const lane of this.lanes.values()) await lane.lease.release();
      await this.queues.close();
      if (operation !== undefined) await this.complete(operation, {tag: 'Done'});
    });
  }
}
