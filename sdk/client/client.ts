import {resolveSettings, type BoundSettings} from './client-api.js';
import {ClientError, WindowRefused, compareIdentity, type EntryKind, type EventTransport, type Options, type State} from './client-api.js';
export {ClientError, WindowRefused} from './client-api.js';
export type {CallTiming, EntryKind, EventTransport, Identity, Options, State, Transport} from './client-api.js';
import {defaultClock, listenForBrowserWake, type Clock, type Socket} from './browser.js';
import {claimStream, CorruptState, recover, sameCaller, emptyStream, fresh, hex, intact, maxU64, randomGeneration, streamHex, replaceStream,
  streamLock, u64, validCaller, validHttpRequest, replaceRecords, type Caller, type HttpRequest, type Installation,
  type Lease, type Storage, type StreamId, type StreamRecord} from './persistence.js';
export {CorruptState, RECOVERY_VERSION, intact, validCaller, validHttpRequest} from './persistence.js';
export type {Clock, Socket} from './browser.js';
export type {Caller, HttpRequest, Installation, Lease, Pending, Storage, StreamId, StreamRecord} from './persistence.js';
import {applyBatchImages, stagePlainBatch, type CallOptions, type Change, type StagedBatch, type Overlay,
  type Subscription, type SubscriptionCodec} from './image.js';
import {type LiveRoom, type RoomCodec, type RoomHandlers} from './room.js';
import {Subscriptions} from './subscriptions.js';
import {EventDelivery, type DecodeEventGroup, type EventHandlers} from './event.js';
export type {DecodeEventGroup, EventGap, EventHandlers, Occurrence} from './event.js';
export type {LiveRoom, PeerId, RoomCodec, RoomHandlers, RoomPeer, RoomPeersChange, ValueCodec} from './room.js';
export type {Access, CallOptions, Change, Draft, Frozen, RowChange, Subscription, SubscriptionCodec, SubscriptionControl} from './image.js';
import {canReconnect, credential, current, initialPhase, laneOwed, stableMs, step, type Action, type Event, type Phase} from './state.js';
import {callHeader, callItemBytes, callsMax, Inbox, localItemBytes, SendWindow,
  type CallItem, type Done, type Frame, type LocalDone, type LocalItem, type Option, type Outcome,
  type Refusal, type SlotRow, type SubscriptionEnd, type Want, type WindowWant} from './wire.js';
export type {Codec, Done, Entry, Fault, Frame, Group, Option, Outcome, Part, Refusal, Room, SlotRow, SubscriptionEnd, Want} from './wire.js';
import {buildCallFrame, callDemand, copyWant, deadlineRefused, expired, owner, ownsLanes, pendingFor, loadLanes, resolveBinding, sameWant, settle, takeCalls, timeCall,
  type Binding, type Completion, type Lane, type Leased, type QueuedCall, type Waiter} from './lanes.js';
import {authorization, httpVerdict, sendHttp, type HttpAttempt, type HttpReply} from './delivery.js';
export type {HttpReply} from './delivery.js';
const futureSlackMs = 300000n;
const credentialUsable = (state: State) => state === 'Ready' || state === 'Connecting' || state === 'Backoff';
const gone: Outcome<Uint8Array> = {tag: 'Failed', value: {tag: 'Gone'}};
type Update = Extract<Frame, {tag: 'Batch' | 'Reset' | 'Live' | 'Ended'}>;

export class Client implements EventTransport {
  state: State = 'Connecting';
  readonly generation: bigint;
  private readonly installationId: bigint;
  private httpAuthority = new AbortController();
  private readonly credentialWaiters = new Set<() => void>();
  private caller: Caller | null;
  private lanes = new Map<number, Lane>();
  private nextLane = 0;
  private phase: Phase = initialPhase;
  private socket?: Socket;
  private window?: SendWindow;
  private helloWant: WindowWant = {calls: 0, byte_count: 0n, head_bytes: 0};
  private absent = new Set<number>();
  private local = new Map<bigint, QueuedCall>();
  private nextLocal = 0n;
  private readonly inbox = new Inbox();
  private work: Promise<void> = Promise.resolve();
  private pumpQueued = false;
  private keyedAt = 0n;
  private keyedAtClock = 0;
  private retention = 0n;
  private timer?: unknown;
  private stableTimer?: unknown;
  private clock: Clock;
  private removeBrowserWake?: () => void;
  private subscriptions: Subscriptions;
  private readonly prepareBatch: typeof stagePlainBatch;
  private readonly clearSubscriptions: () => void;
  private readonly showOptimistic: () => boolean;
  private makeSubscriptions(events?: EventDelivery): Subscriptions {
    return new Subscriptions(this.wants, {
      ready: () => this.phase.tag === 'Ready' && this.socket !== undefined,
      pacing: this.settings,
      backlog: () => this.socket?.bufferedAmount ?? 0,
      write: frame => this.writeFrame(frame, this.phase.epoch),
      clock: {set: (fn, ms) => this.clock.set(fn, ms), clear: id => this.clock.clear(id)},
    }, () => { void this.enqueue(() => this.subscribeAll()); }, id => {
      const {epoch} = this.phase;
      void this.enqueue(async () => {
        this.recompute();
        if (id !== undefined && this.state === 'Ready') await this.send({tag: 'Unsubscribe', value: id}, epoch);
      });
    }, events && (remove => {
      if (events.dispatching) this.post({tag: 'Resume', epoch: this.phase.epoch, run: remove});
      else remove();
    }));
  }
  private overlays = new Map<symbol, Overlay>();
  private earlyOverlays = new Set<symbol>();
  private notifications?: Array<() => void>;
  private calls = new Set<QueuedCall>();
  private readyResolve!: () => void;
  private readyReject!: (error: unknown) => void;
  private ready: Promise<void>;
  private constructor(private options: Options, state: Installation, private readonly wants: Want[],
    private readonly kinds: readonly EntryKind[], leased: readonly Leased[], private readonly settings: BoundSettings) {
    this.generation = state.generation; this.installationId = state.installation;
    this.caller = state.streams[leased[0][0]].caller;
    for (const [stream, lease, binding] of leased) this.addLeased(stream, state.streams[stream], lease, binding);
    this.clock = options.clock ?? defaultClock;
    const events = kinds.includes('event') ? new EventDelivery(options) : undefined;
    this.subscriptions = this.makeSubscriptions(events);
    this.prepareBatch = events?.prepare ?? stagePlainBatch;
    this.clearSubscriptions = events ? () => events.clear(this.subscriptions) : () => this.subscriptions.clear();
    this.showOptimistic = events ? () => this.state === 'Ready' && !events.dispatching : () => this.state === 'Ready';
    this.ready = new Promise((resolve, reject) => {this.readyResolve = resolve; this.readyReject = reject;});
    void this.ready.catch(() => {});
  }
  private addLeased(stream: string, record: StreamRecord, lease: Lease, binding?: Binding): Lane {
    const lane: Lane = {id: this.nextLane++, stream, record, lease, binding};
    this.lanes.set(lane.id, lane);
    this.watchLease(lane, lease);
    return lane;
  }
  private watchLease(lane: Lane, lease: Lease): void {
    void lease.lost.then(() => this.enqueue(async () => {
      if (this.lanes.get(lane.id) === lane && lane.lease === lease && this.state !== 'Closed') await this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'});
    }));
  }
  static async open(options: Options): Promise<Client> {
    if (options.kinds.length !== options.wants.length || options.wants.some((want, i) =>
      (options.kinds[i] === 'transact') !== (want.recovery?.tag === 'Some')))
      throw new ClientError('InvalidBindings');
    if (Object.hasOwn(options, 'deadlineMs')) throw new RangeError('Unknown client option deadlineMs');
    const settings = resolveSettings(options.settings);
    const wants = options.wants.map(copyWant), kinds = options.kinds.slice();
    const lock = await options.storage.lock('install', true);
    if (!lock) throw new ClientError('StorageUnavailable');
    const leased: Array<[string, Lease]> = [];
    try {
      const {state, lanes} = await loadLanes(options, wants, kinds, leased);
      const client = new Client(options, state, wants, kinds, lanes, settings);
      await lock.release();
      await client.run({tag: 'Start'});
      client.removeBrowserWake = listenForBrowserWake(() => client.wakeBackoff());
      return client;
    } catch (error) {
      for (const [, lease] of leased) await lease.release();
      await lock.release(); throw error;
    }
  }
  whenReady(): Promise<void> { return this.ready; }
  private enqueue(fn: () => Promise<void>): Promise<void> {
    this.inbox.seal();
    const next = this.work.then(fn);
    this.work = next.catch(error => error instanceof ClientError ? undefined : this.unavailable(error));
    return next;
  }
  private setState(state: State): void {
    this.state = state;
    if (state === 'CredentialNeeded' || !credentialUsable(state)) this.httpAuthority.abort(new ClientError(state));
    else if (this.httpAuthority.signal.aborted) this.httpAuthority = new AbortController();
    for (const wake of this.credentialWaiters) wake();
    if (state !== 'CredentialNeeded' && !credentialUsable(state)) {
      for (const call of this.calls) {
        if (call.overlay) this.overlays.delete(call.overlay);
        call.reject(new ClientError(state));
      }
      this.calls.clear();
    }
    this.options.onState?.(state);
  }
  private async unavailable(error: unknown): Promise<void> {
    if (this.phase.tag === 'Closed') return;
    await this.run({tag: 'Stop', state: 'StorageUnavailable', diagnostic: String(error)});
  }
  private async installation<T>(fn: (state: Installation) => Promise<T>): Promise<T | undefined> {
    const lock = await this.options.storage.lock('install', true);
    if (!lock) {
      const error = new ClientError('StorageUnavailable');
      await this.unavailable(error);
      throw error;
    }
    try {
      let state: Installation | null;
      try { state = await this.options.storage.read(replaceRecords); }
      catch (e) { if (!(e instanceof CorruptState)) throw e; state = null; }
      if (!state || !intact(state)) {
        await this.options.storage.write(fresh(state?.installation), replaceRecords);
        await this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'}); return;
      }
      if (state.installation !== this.installationId || state.generation !== this.generation ||
          !ownsLanes(state.streams, this.lanes.values(), this.caller)) {
        await this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'}); return;
      }
      return await fn(state);
    } finally { await lock.release(); }
  }
  private run(event: Event): Promise<void> {
    const {phase, actions} = step(this.phase, event, {
      wants: this.wants.length, hasCredentialSource: this.options.credential !== undefined,
    });
    this.phase = phase;
    return this.effects(phase, actions);
  }
  private post(event: Event): void {
    void this.enqueue(() => this.run(event)).catch(() => {});
  }
  private async effects(scope: Phase, actions: readonly Action[]): Promise<void> {
    const {epoch} = scope;
    for (const action of actions) {
      if (!current(this.phase, scope)) return;
      switch (action.tag) {
        case 'State': this.setState(action.state); break;
        case 'Diagnostic': this.options.onDiagnostic?.(action.message); break;
        case 'ClearOverlays': this.overlays.clear(); break;
        case 'CancelTimers':
          for (const timer of [this.timer, this.stableTimer, ...[...this.lanes.values()].map(lane => lane.retry)])
            if (timer !== undefined) this.clock.clear(timer);
          this.timer = this.stableTimer = undefined;
          for (const lane of this.lanes.values()) lane.retry = undefined;
          break;
        case 'ClearSubscriptions': this.clearSubscriptions(); break;
        case 'CloseSocket': {
          const socket = this.socket;
          this.socket = undefined;
          this.window = undefined;
          this.absent.clear();
          this.nextLocal = 0n;
          for (const [id] of this.local) this.finishLocal(id, {tag: 'LocallyUnknown'});
          for (const lane of this.lanes.values()) { lane.abort?.abort(); lane.abort = undefined; }
          socket?.close();
          break;
        }
        case 'OpenSocket': this.openSocket(epoch); break;
        case 'SendHello':
          this.helloWant = this.callDemand();
          await this.send({tag: 'Hello', values: [this.helloCredential(), this.wants, this.helloWant]}, epoch);
          break;
        case 'RefreshCredential':
          void Promise.resolve().then(this.options.credential!).then(
            bytes => this.post({tag: 'CredentialResult', epoch, bytes}),
            () => this.post({tag: 'CredentialResult', epoch}),
          );
          break;
        case 'RecordLoss':
          void this.enqueue(async () => {
            await this.run({tag: 'Resume', epoch, run: async () => {
              await this.noteLost([...this.lanes.values()]);
              await this.run({tag: 'LossRecorded', epoch});
            }});
          }).catch(() => {});
          break;
        case 'Begin': this.post({tag: 'Begin', epoch}); break;
        case 'ResetReady':
          this.ready = new Promise((resolve, reject) => {this.readyResolve = resolve; this.readyReject = reject;});
          void this.ready.catch(() => {});
          break;
        case 'ArmBackoff':
          this.timer = this.clock.set(() => this.post({tag: 'BackoffElapsed', epoch}), this.clock.random() * action.maxMs);
          break;
        case 'ArmRetry': {
          const lane = this.lanes.get(action.lane);
          if (!lane) break;
          if (lane.retry !== undefined) this.clock.clear(lane.retry);
          lane.retry = this.clock.set(() => this.post({tag: 'RetryElapsed', epoch, lane: lane.id}), this.clock.random() * action.maxMs);
          break;
        }
        case 'BindWelcome': await this.bindWelcome(action.frame, epoch); break;
        case 'Credit':
          if (this.window?.apply(...action.frame.values)) this.schedulePump();
          break;
        case 'WindowRefused': await this.refuseWindow(...action.frame.values); break;
        case 'Placed':
          if (action.entry.tag === 'Gone') this.absent.add(action.index);
          break;
        case 'BecomeReady':
          this.stableTimer = this.clock.set(() => this.post({tag: 'StableElapsed', epoch, at: this.clock.now()}),
            Math.max(0, stableMs - (this.clock.now() - action.welcomedAt)));
          await this.startSession(epoch);
          break;
        case 'Update': await this.receive(action.frame, epoch); break;
        // A lane freed its unit inside a storage step; the queue moves once that step is done.
        case 'SendPending': this.schedulePump(); break;
        case 'ContinueFrame': this.subscriptions.flushRooms(); this.schedulePump(); break;
        case 'RejectReady': this.readyReject(new ClientError(action.code)); break;
        case 'RejectCalls':
          for (const lane of this.lanes.values()) {
            const call = lane.call;
            if (!call) continue;
            lane.call = undefined;
            if (call.overlay) this.overlays.delete(call.overlay);
            call.reject(new ClientError(action.code));
          }
          break;
        case 'Finish':
          for (const lane of this.lanes.values()) if (lane.record.pending) this.finish(lane, {tag: action.outcome});
          break;
        case 'Run': await action.run(); break;
      }
    }
  }
  private helloCredential(): Option<Uint8Array> {
    const bytes = credential(this.phase);
    return bytes ? {tag: 'Some', value: bytes} : {tag: 'None'};
  }
  private openSocket(epoch: number): void {
    let socket: Socket;
    try { socket = (this.options.socket ?? ((url, protocol) => new WebSocket(url, protocol) as unknown as Socket))(this.options.url, 'hirsel.5'); }
    catch { void this.run({tag: 'Transient', epoch}); return; }
    this.socket = socket; socket.binaryType = 'arraybuffer';
    socket.onopen = () => this.post({tag: 'SocketOpen', epoch});
    socket.onmessage = this.inbox.receiver(epoch, this.options.frame, {
      schedule: run => this.post({tag: 'Resume', epoch, run}),
      frame: frame => this.run({tag: 'Frame', frame, epoch}),
      invalid: () => this.incompatible(1007, epoch),
      unobserved: () => this.phase.tag === 'Ready' && !this.options.onBatch && !this.subscriptions.entries.size && !this.overlays.size,
    });
    socket.onclose = ({code}) => { void this.run({tag: 'SocketLost', epoch, code}); };
    socket.onerror = () => { void this.run({tag: 'SocketLost', epoch}); };
  }
  private wakeBackoff(): void {
    if (this.phase.tag === 'Backoff') this.post({tag: 'BackoffElapsed', epoch: this.phase.epoch});
  }
  private incompatible(code: number, epoch = this.phase.epoch): Promise<void> {
    return this.run({tag: 'Incompatible', code, epoch});
  }
  reconnect(): void {
    if (!canReconnect(this.phase)) throw new ClientError(this.state);
    void this.run({tag: 'Reconnect'});
  }
  private async bindWelcome(frame: Extract<Frame, {tag: 'Welcome'}>, epoch: number): Promise<void> {
    const [caller, wireEpoch, grant, frameMax, , digest, target, n_place, now, retention] = frame.values;
    if (!validCaller(caller) || !u64(wireEpoch) || !Number.isInteger(frameMax) || frameMax < callHeader ||
        !u64(now) || !u64(retention)) { await this.incompatible(1007, epoch); return; }
    compareIdentity(this.options, {digest, target, n_place});
    const previous = this.caller;
    if (previous && !sameCaller(previous, caller) && (previous.issuer !== 1 || caller.issuer !== 1)) {
      await this.fence('LocallyUnknown', undefined, epoch); return;
    }
    if (!sameCaller(previous, caller)) {
      await this.installation(state => this.run({tag: 'Resume', epoch, run: async () => {
        const lanes = [...this.lanes.values()];
        if (previous) {
          // The new Caller owns none of these streams: retire them all and go on with one fresh stream.
          for (const {stream} of lanes) state.streams[stream] = {...state.streams[stream], retired: true};
          const [first, ...rest] = lanes, record = emptyStream(caller);
          await this.moveStream(first, state, 'pending-' + hex(randomGeneration(), 32), record, true);
          // Publish the committed stream even if the transport went away during the write.
          this.overlays.clear();
          for (const lane of lanes) if (lane.record.pending) this.finish(lane, {tag: 'LocallyUnknown'});
          for (const lane of rest) await this.dropLane(lane);
          first.record = record;
        } else {
          for (const lane of lanes) state.streams[lane.stream] = {...lane.record, caller};
          await this.options.storage.write(state, replaceRecords);
          for (const lane of lanes) lane.record = state.streams[lane.stream];
        }
        this.caller = caller;
      }}));
    }
    await this.run({tag: 'Resume', epoch, run: () => {
      this.sampleTime(now, retention);
      this.window = new SendWindow(wireEpoch, grant, frameMax, this.helloWant);
      return this.run({tag: 'WelcomeBound', epoch, at: this.clock.now()});
    }});
  }
  private async receive(frame: Update, epoch: number): Promise<void> {
    if (frame.tag === 'Batch') {
      const [version, , , outcomes, local] = frame.values;
      let batch: ReturnType<typeof stagePlainBatch>;
      try { batch = this.prepareBatch(this.subscriptions.entries, frame); }
      catch { await this.incompatible(1007); return; }
      if (!batch) { await this.incompatible(1008); return; }
      const {staged, dispatch} = batch;
      this.notifications = [];
      await this.outcomes(outcomes);
      this.localOutcomes(local);
      await this.run({tag: 'AdvanceVersion', epoch, version, apply: async () => {
        applyBatchImages(staged);
        this.recompute(staged);
        await this.run({tag: 'Resume', epoch, run: () =>
          dispatch(notify => this.publish(notify), () => this.options.onBatch?.(version))});
      }});
      this.publish();
    } else if (frame.tag === 'Reset') {
      const [version, outcomes, local] = frame.values;
      this.clearSubscriptions();
      this.notifications = [];
      await this.outcomes(outcomes);
      this.localOutcomes(local);
      await this.run({tag: 'AdvanceVersion', epoch, version, apply: async () => {
        this.recompute();
        this.publish();
        await this.subscribeAll();
      }});
      this.publish();
    } else if (frame.tag === 'Live') {
      const code = this.subscriptions.receiveLive(frame.value);
      if (code !== undefined) await this.incompatible(code);
    } else if (frame.tag === 'Ended') {
      const [id, reason] = frame.values;
      const sub = this.subscriptions.find(id);
      if (sub) {
        this.subscriptions.remove(sub);
        this.recompute();
        sub.onEnd?.(reason);
      }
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
        await this.remint(lane, this.keyedAt);
      }
    }
    await this.pump();
    await this.subscribeAll();
    await this.run({tag: 'Resume', epoch, run: () => this.readyResolve()});
  }
  call<R>(want: Want, args: Uint8Array, decode: (bytes: Uint8Array) => R, options?: CallOptions): Promise<Outcome<R>> {
    return this.queueCall(want, args, options)
      .then(outcome => outcome.tag === 'Returned' ? {tag: 'Returned', value: decode(outcome.value)} : outcome);
  }
  /** @internal Used by generated Subscribe bindings to share session recovery. */
  async httpSubscribeCredential(signal: AbortSignal) {
    while (true) {
      signal.throwIfAborted();
      if (credentialUsable(this.state) && (!this.options.credential || credential(this.phase))) break;
      if (this.state !== 'CredentialNeeded' && !credentialUsable(this.state)) throw new ClientError(this.state);
      await new Promise<void>(resolve => {
        const wake = () => {
          this.credentialWaiters.delete(wake);
          signal.removeEventListener('abort', wake);
          resolve();
        };
        this.credentialWaiters.add(wake);
        signal.addEventListener('abort', wake, {once: true});
      });
    }
    const authority = this.httpAuthority;
    return {
      authorization: authorization(credential(this.phase)),
      signal: authority.signal,
      refused: (cause: string, retried: boolean) => this.enqueue(async () => {
        if (signal.aborted || authority.signal.aborted) return;
        await this.run({tag: retried ? 'Unbound' : 'CredentialLost', cause});
      }),
    };
  }

  callHttp(want: Want, request: HttpRequest): Promise<Outcome<HttpReply>> {
    if (!this.options.http || !validHttpRequest(request)) return Promise.reject(new ClientError('InvalidHttpRequest'));
    return this.queueCall(want, new Uint8Array(), undefined, {...request})
      .then(outcome => outcome.tag === 'Returned'
        ? {tag: 'Returned', value: JSON.parse(new TextDecoder().decode(outcome.value)) as HttpReply} : outcome);
  }
  private queueCall(want: Want, args: Uint8Array, options?: CallOptions, http?: HttpRequest): Promise<Outcome<Uint8Array>> {
    const {optimistic, signal, deadlineMs} = options ?? {};
    if (signal?.aborted) return Promise.reject(signal.reason);
    const binding = http ? undefined : resolveBinding(this.wants, this.kinds, want);
    const copied = binding ? this.wants[binding.slot] : copyWant(want), arg = new Uint8Array(args);
    const timing = this.options.onCallTiming && timeCall(this.clock, this.options.onCallTiming);
    // Shown on the calling tick when Ready; the queued step still decides whether the call is sent.
    let overlay = optimistic && binding && this.showOptimistic() ? this.addOverlay(optimistic) : undefined;
    let queued = false;
    return new Promise((resolve, reject) => {
      let timer: unknown;
      const done = () => {
        if (timer !== undefined) this.clock.clear(timer);
        signal?.removeEventListener('abort', cancel);
        timing?.settle();
      };
      const call: QueuedCall = {want: copied, args: arg, binding, http, timing,
        resolve: outcome => { done(); resolve(outcome); }, reject: error => { done(); reject(error); }};
      const cancel = () => void this.enqueue(() => this.drop(call, {error: signal!.reason})).catch(() => {});
      signal?.addEventListener('abort', cancel, {once: true});
      if (deadlineMs !== undefined) {
        call.deadlineAt = this.clock.now() + deadlineMs;
        timer = this.clock.set(() => void this.enqueue(() => this.drop(call, {})).catch(() => {}), deadlineMs);
      }
      void this.enqueue(async () => {
        if (overlay) this.earlyOverlays.delete(overlay);
        if (this.state !== 'Ready') throw new ClientError(this.state);
        if (!http && !binding) throw new ClientError('UnknownWant');
        if (binding && this.absent.has(binding.slot)) {
          if (overlay && this.overlays.delete(overlay)) this.recompute();
          call.resolve(gone);
          return;
        }
        const recovered = http && [...this.lanes.values()].find(({record: {pending}}) => pending?.http && sameWant(pending.want, copied)
          && pending.http.path === http.path && pending.http.body === http.body);
        if (recovered) {
          if (recovered.call) throw new ClientError('AlreadySending');
          recovered.call = call;
          recovered.connectDenied = false;
          timing?.admit();
          await this.pump();
          return;
        }
        overlay ??= optimistic && this.addOverlay(optimistic, true);
        call.overlay = overlay;
        this.calls.add(call); queued = true;
        this.schedulePump();
      }).catch(error => {
        if (!queued && overlay && this.overlays.delete(overlay)) this.recompute();
        call.reject(error);
      });
    });
  }
  // Overlays apply in call order: a queued one goes before later calls' overlays already shown early.
  private addOverlay(run: NonNullable<CallOptions['optimistic']>, queued = false): symbol {
    const id = Symbol(), later = queued ? [...this.overlays].filter(([k]) => this.earlyOverlays.has(k)) : [];
    for (const [k] of later) this.overlays.delete(k);
    this.overlays.set(id, {run, writes: new Set(), done: false});
    for (const [k, v] of later) this.overlays.set(k, v);
    if (queued) { this.recompute(); return id; }
    // A commit holding notifications has queued only call outcomes so far, so the
    // caller's change can go out now without passing any image change.
    const held = this.notifications; this.notifications = undefined;
    this.earlyOverlays.add(id); this.recompute(); this.notifications = held;
    return id;
  }
  // Ends one call by its own deadline (no `error`) or its signal; other calls and lanes go on.
  // A key nothing was stored under is dropped, so the call is refused and its position stays
  // free. Otherwise the lane keeps recovering under its key and the outcome goes to onRecovered.
  private async drop(call: Waiter, why: {error?: unknown}, state?: Installation): Promise<void> {
    const end = (outcome: Outcome<Uint8Array>) => {
      if (call.overlay && this.overlays.delete(call.overlay)) this.recompute();
      if ('error' in why) call.reject(why.error); else call.resolve(outcome);
    };
    if (this.calls.delete(call as QueuedCall)) { end(deadlineRefused); return; }
    for (const [id, pending] of this.local) if (pending === call) {
      this.finishLocal(id, {tag: 'LocallyUnknown'});
      this.recompute();
      return;
    }
    const lane = [...this.lanes.values()].find(lane => lane.call === call);
    if (!lane) return;
    const owed = laneOwed(this.phase, lane.id);
    const pending = lane.record.pending;
    if (!owed && pending && !pending.inflight && pending.untouched) {
      await this.edit(lane, record => { delete record.pending; }, state);
      if (lane.call !== call) return;
      lane.call = undefined;
      lane.binding = undefined;
      await this.run({tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id});
      end(deadlineRefused);
    } else {
      lane.call = undefined;
      end({tag: 'LocallyUnknown'});
    }
  }
  private callDemand(): WindowWant {
    return callDemand(this.lanes.values(), this.local.values(), this.calls);
  }
  private async refuseWindow(wireEpoch: bigint, head: number, max: number): Promise<void> {
    if (wireEpoch !== this.window?.epoch || this.callDemand().head_bytes !== head) return;
    this.window.refused();
    const error = new WindowRefused(head, max);
    const oldest = [...this.lanes.values()].find(lane => lane.record.pending &&
      !lane.record.pending.http && !lane.record.pending.inflight);
    if (oldest) {
      // Recovery may refer to work sent on a previous connection.
      this.options.onDiagnostic?.(`${error.code}(${head}, ${max})`);
      await this.retire(oldest, 'LocallyUnknown');
    } else {
      const call = [...this.calls].find(call => !call.http);
      if (call && this.calls.delete(call)) {
        if (call.overlay && this.overlays.delete(call.overlay)) this.recompute();
        call.reject(error);
      }
    }
    this.schedulePump();
  }
  private async pump(): Promise<void> {
    if (this.phase.tag !== 'Ready' || !this.window) return;
    const {epoch} = this.phase, window = this.window;
    await this.sendLanes();
    if (!current(this.phase, {epoch})) return;
    for (const call of this.calls) {
      if (call.deadlineAt !== undefined && expired(call, this.clock.now())) await this.drop(call, {});
    }
    const {stored: take, local} = takeCalls(this.calls, window);
    if (take.length > 0) {
      await this.installation(async state => {
        await this.dispatch(state, take);
        await this.sendLanes(state, local);
      });
    } else if (local.length > 0) {
      this.sendCallFrame(epoch, [], local);
    }
    if (!current(this.phase, {epoch})) return;
    // Spend existing credit first, then report the remaining demand and return excess.
    const update = window.request(this.callDemand());
    if (update) this.writeFrame(update, epoch);
  }
  // One pump runs after the work already queued, so calls and answers arriving together share its writes.
  private schedulePump(): void {
    if (!this.pumpQueued) void this.enqueue(() => { this.pumpQueued = false; return this.pump(); }).catch(() => {});
    this.pumpQueued = true;
  }
  private async dispatch(state: Installation, take: readonly QueuedCall[]): Promise<void> {
    if (this.phase.tag !== 'Ready') return;
    for (const call of take) this.calls.delete(call);
    const claimed: Array<{lane: Lane; stream: string; lease: Lease}> = [];
    try {
      const free = [...this.lanes.values()].filter(lane => !lane.record.pending && !lane.call), used: Lane[] = [];
      for (const call of take) {
        const lane = free.shift() ?? await this.addLane(state);
        const before = state.streams[lane.stream];
        if (before.id === undefined) {
          const id = this.mint(this.keyedTime()), stream = streamHex(id);
          const record = {...before, id, minter: state.installation};
          record.pending = pendingFor(record, call, state.installation);
          claimed.push({lane, stream, lease: await claimStream(this.options.storage, state, lane.stream, stream, record, false)});
        } else state.streams[lane.stream] = {...before, pending: pendingFor(before, call, state.installation)};
        lane.call = call;
        lane.binding = call.binding;
        used.push(lane);
      }
      await this.options.storage.write(state, replaceRecords);
      if (this.options.onCallTiming) for (const call of take) call.timing?.admit();
      for (const {lane, stream, lease} of claimed.splice(0)) await this.swapLease(lane, stream, lease);
      for (const lane of used) lane.record = state.streams[lane.stream];
    } catch (error) {
      for (const {lease} of claimed) await lease.release();
      for (const call of take) {
        if (call.overlay && this.overlays.delete(call.overlay)) this.recompute();
        call.reject(error);
      }
      throw error;
    }
  }
  // A new lane takes a free stream of this Caller from the directory, else a new one.
  private async addLane(state: Installation): Promise<Lane> {
    const ours = new Set([...this.lanes.values()].map(lane => lane.stream));
    for (const n of state.directory) {
      const record = state.streams[n];
      if (ours.has(n) || record.retired || record.pending || !sameCaller(record.caller, this.caller)) continue;
      const lease = await this.options.storage.lock(streamLock(state, n), false);
      if (!lease) continue;
      recover(state, n, false, () => this.options.onRecovered?.({tag: 'LocallyUnknown'}));
      return this.addLeased(n, state.streams[n], lease);
    }
    let stream: string;
    do { stream = 'pending-' + hex(randomGeneration(), 32); } while (Object.hasOwn(state.streams, stream));
    const record = emptyStream(this.caller);
    return this.addLeased(stream, record, await claimStream(this.options.storage, state, undefined, stream, record, true));
  }
  private async sendLanes(state?: Installation, local: readonly QueuedCall[] = []): Promise<void> {
    const {epoch} = this.phase, ready: Lane[] = [], window = this.window;
    if (!window) return;
    const room = window.available();
    let count = local.length, bytes = local.reduce((sum, call) => sum + localItemBytes(call.args), 0);
    for (const lane of this.lanes.values()) {
      if (lane.call?.deadlineAt !== undefined && expired(lane.call, this.clock.now())) await this.drop(lane.call, {}, state);
      const pending = lane.record.pending;
      if (!pending || lane.connectDenied || (this.phase.tag === 'Ready' &&
          (this.phase.attempts.get(lane.id)?.attempt.tag ?? 'Idle') !== 'Idle')) continue;
      const cost = pending.http ? 0 : callItemBytes(pending.args);
      if (cost && (count === callsMax || BigInt(count + 1) > room.calls || BigInt(bytes + cost) > room.bytes ||
          bytes + cost + callHeader > window.frameMax)) break;
      const prior = ready.length;
      await this.run({tag: 'PrepareCall', epoch, lane: lane.id, prepare: () => { ready.push(lane); }});
      if (cost && ready.length !== prior) { count++; bytes += cost; }
    }
    if (ready.length === 0) {
      if (local.length > 0) this.sendCallFrame(epoch, [], local);
      return;
    }
    const prepare = (state: Installation) =>
      this.run({tag: 'Resume', epoch, run: () => this.prepareLanes(state, ready, local, epoch)});
    if (state) await prepare(state);
    else await this.installation(prepare);
  }
  private async prepareLanes(state: Installation, lanes: readonly Lane[], local: readonly QueuedCall[], epoch: number): Promise<void> {
    const now = this.keyedTime(), wire = this.settings.deadlineMs, margin = futureSlackMs + BigInt(wire) + 1n;
    for (const lane of lanes) {
      let record = state.streams[lane.stream];
      if (!record.sent && record.minter === state.installation &&
          now - record.id!.t > this.retention / 2n - margin) {
        const id = this.mint(now);
        record = {...record, id, next: 0n, pending: {...record.pending!, p: 0n}};
        await this.moveStream(lane, state, streamHex(id), record);
      }
      const pending = record.pending!;
      const slot = pending.http ? pending.slot : lane.binding!.slot;
      state.streams[lane.stream] = {...record, sent: true,
        pending: {...pending, slot, inflight: true, untouched: pending.untouched && !pending.inflight}};
    }
    await this.options.storage.write(state, replaceRecords);
    const calls: CallItem[] = [];
    for (const lane of lanes) {
      const record = lane.record = state.streams[lane.stream], pending = record.pending!, id = record.id!;
      const delivery = pending.http ? {tag: 'Http', p: pending.p} as const : {tag: 'WebSocket'} as const;
      // Each send carries its own call's remaining time, so the place refuses or abandons it alone.
      const left = lane.call?.deadlineAt === undefined ? wire : Math.ceil(lane.call.deadlineAt - this.clock.now());
      await this.run({tag: 'SendCall', epoch, lane: lane.id, delivery, send: () => {
        if (pending.http) this.startHttp(lane, pending.http, id, pending.p, record.caller!, epoch);
        else calls.push({stream: id, p: pending.p, slot: pending.slot,
          deadline_ms: Math.max(1, Math.min(wire, left)), arg: pending.args});
      }});
    }
    this.sendCallFrame(epoch, calls, local);
  }
  private sendCallFrame(epoch: number, calls: CallItem[], waiting: readonly QueuedCall[]): void {
    if (!current(this.phase, {epoch}) || !this.window) return;
    const local: LocalItem[] = [];
    const defaultDeadline = this.settings.deadlineMs;
    for (const call of waiting) {
      if (!this.calls.delete(call)) continue;
      const remaining = call.deadlineAt === undefined ? defaultDeadline : Math.ceil(call.deadlineAt - this.clock.now());
      if (remaining <= 0) {
        if (call.overlay && this.overlays.delete(call.overlay)) this.recompute();
        call.resolve(deadlineRefused);
        continue;
      }
      const id = ++this.nextLocal;
      this.local.set(id, call);
      call.timing?.admit();
      local.push({id, slot: call.binding!.slot, deadline_ms: Math.min(defaultDeadline, remaining), arg: call.args});
    }
    const frame = buildCallFrame(this.window, calls, local);
    if (frame) this.writeFrame(frame, epoch);
  }
  private startHttp(lane: Lane, request: HttpRequest, id: StreamId, p: bigint, caller: Caller, epoch: number): void {
    const abort = new AbortController();
    lane.abort = abort;
    const complete = (reply?: HttpAttempt) => this.post({tag: 'HttpComplete', epoch, lane: lane.id, p, complete: async () => {
      lane.abort = undefined;
      if (reply) await this.httpOutcome(lane, p, reply, epoch);
      else await this.retryPending(lane, false, epoch);
    }});
    void sendHttp(this.options.http!, credential(this.phase), request, id, p, caller, abort.signal).then(complete, () => complete());
  }
  private sampleTime(at: bigint, retention: bigint): void {
    this.keyedAt = at;
    this.keyedAtClock = this.clock.now();
    this.retention = retention;
  }
  private keyedTime(): bigint {
    const at = this.keyedAt + BigInt(Math.max(0, Math.floor(this.clock.now() - this.keyedAtClock)));
    return at > maxU64 ? maxU64 : at;
  }
  private mint(t: bigint): StreamId {
    return {t, n: crypto.getRandomValues(new BigUint64Array(1))[0]};
  }
  private async edit(lane: Lane, fn: (record: StreamRecord) => void, state?: Installation): Promise<boolean> {
    const write = async (installation: Installation) => {
      const record = {...installation.streams[lane.stream]};
      fn(record);
      installation.streams[lane.stream] = record;
      await this.options.storage.write(installation, replaceRecords);
      lane.record = record;
      return true;
    };
    return state ? write(state) : !!await this.installation(write);
  }
  private async moveStream(lane: Lane, state: Installation, stream: string, record: StreamRecord, keepOld = false): Promise<void> {
    await this.swapLease(lane, stream, await replaceStream(this.options.storage, state, lane.stream, stream, record, keepOld));
  }
  private async swapLease(lane: Lane, stream: string, lease: Lease): Promise<void> {
    const previous = lane.lease;
    lane.stream = stream;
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
    await this.installation(async state => {
      const granted = lost.filter(lane => lane.binding?.kind === 'granted');
      for (const lane of lost) {
        const record = {...state.streams[lane.stream]};
        if (granted.includes(lane)) delete record.pending;
        else record.pending = {...record.pending!, inflight: false, untouched: false};
        state.streams[lane.stream] = record;
      }
      await this.options.storage.write(state, replaceRecords);
      for (const lane of lost) lane.record = state.streams[lane.stream];
      for (const lane of granted) this.finish(lane, {tag: 'LocallyUnknown'});
    });
  }
  private async remint(lane: Lane, at: bigint): Promise<void> {
    await this.installation(async state => {
      const old = state.streams[lane.stream], pending = old.pending;
      if (!pending?.untouched || pending.remintsLeft !== 1 || old.minter !== state.installation) return;
      const id = this.mint(at);
      const record: StreamRecord = {
        ...emptyStream(old.caller), id, minter: state.installation,
        pending: {...pending, p: 0n, inflight: false, remintsLeft: 0},
      };
      await this.moveStream(lane, state, streamHex(id), record);
      lane.record = record;
      await this.run({tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id});
    });
  }
  private async httpOutcome(lane: Lane, p: bigint, attempt: HttpAttempt, epoch: number): Promise<void> {
    const pending = lane.record.pending;
    if (pending?.p !== p || !pending.http || !pending.inflight) return;
    const {refusal, at, retention, ...reply} = attempt;
    if (at !== undefined) this.sampleTime(at, retention ?? this.retention);
    const verdict = httpVerdict(reply, refusal);
    switch (verdict.tag) {
      case 'CredentialLost':
        // Nothing was recorded, so the call stays pending, not in flight, for the same Caller
        // after a fresh credential binds.
        await this.edit(lane, record => { record.pending = {...record.pending!, inflight: false}; });
        await this.run({tag: 'Resume', epoch, run: () => this.run({tag: 'CredentialLost', cause: 'HTTP 401'})});
        return;
      case 'ConnectDenied': {
        // This request never reached dispatch. Leave the durable key available
        // for an explicit new request, including when an older attempt is uncertain.
        if (!await this.edit(lane, record => { record.pending = {...record.pending!, inflight: false}; })) return;
        lane.connectDenied = true;
        await this.run({tag: 'CallFinished', epoch, lane: lane.id});
        const call = lane.call;
        lane.call = undefined;
        call?.reject(new ClientError('ConnectDenied'));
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
  private async completeCalls(done: readonly Completion[]): Promise<void> {
    await this.installation(async state => {
      for (const completion of done) settle(state, completion);
      await this.options.storage.write(state, replaceRecords);
      for (const {lane, outcome, http} of done) {
        lane.record = state.streams[lane.stream];
        if (http && !lane.call && this.options.onHttpRecovered) {
          await this.run({tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id});
          this.options.onHttpRecovered(http);
        } else this.finish(lane, outcome);
        if (lane.record.retired) await this.dropLane(lane);
      }
    });
  }
  private async finishRefusal(lane: Lane, refusal: Refusal): Promise<void> {
    if (lane.record.pending!.untouched) await this.completeCalls([{lane, outcome: {tag: 'Refused', value: refusal}, advance: false}]);
    else await this.retire(lane, 'LocallyUnknown');
  }
  private async outcomes(rows: Done[]): Promise<void> {
    // Answers that only settle their call share one storage write; the rest step one by one.
    const plain: Completion[] = [], rest: Array<[Lane, Done]> = [];
    for (const row of rows) {
      const lane = owner(this.lanes.values(), row);
      if (!lane || plain.some(done => done.lane === lane)) continue;
      const {outcome} = row;
      // Only a transact call's reply is stored at p (STORE-SPEC §1.8 P1); a compute or
      // granted answer leaves the position for the next stored call.
      if (outcome.tag === 'Returned' || outcome.tag === 'Failed')
        plain.push({lane, outcome, advance: lane.binding?.kind === 'transact'});
      else rest.push([lane, row]);
    }
    if (plain.length > 0) await this.completeCalls(plain);
    for (const [lane, row] of rest) {
      if (owner(this.lanes.values(), row) !== lane) continue;
      const pending = lane.record.pending!, outcome = row.outcome;
      if (outcome.tag === 'Abandoned') await this.retryPending(lane, false);
      else if (outcome.tag === 'Refused') {
        const refusal = outcome.value;
        const future = refusal.tag === 'StreamFuture';
        if (refusal.tag === 'RequestMismatch') await this.fence('RequestMismatch', lane);
        else if (refusal.tag === 'HistoryUnavailable' || future) {
          if (!pending.untouched) {
            if (future) await this.retryPending(lane, true);
            else await this.retire(lane, 'LocallyUnknown');
          } else if (pending.remintsLeft === 1 && lane.record.minter === this.installationId) {
            if (future) {
              this.sampleTime(refusal.value, this.retention);
              await this.remint(lane, refusal.value);
            } else {
              lane.remintOnWelcome = true;
              await this.run({tag: 'Transient', epoch: this.phase.epoch});
            }
          } else await this.completeCalls([{lane, outcome, advance: false, retire: true}]);
        } else if (refusal.tag === 'Overloaded' || refusal.tag === 'Deadline' || refusal.tag === 'Budget') {
          await this.retryPending(lane, true);
        } else await this.finishRefusal(lane, refusal);
      } else await this.incompatible(1008);
    }
  }
  private localOutcomes(rows: LocalDone[]): void {
    for (const {id, outcome} of rows)
      this.finishLocal(id, outcome.tag === 'Abandoned' ? {tag: 'LocallyUnknown'} : outcome);
  }
  private finishLocal(id: bigint, outcome: Outcome<Uint8Array>): void {
    const call = this.local.get(id);
    if (!call) return;
    this.local.delete(id);
    if (call.overlay) {
      const overlay = this.overlays.get(call.overlay);
      if (outcome.tag === 'Returned' && overlay) overlay.done = true;
      else this.overlays.delete(call.overlay);
    }
    this.notify(() => call.resolve(outcome));
  }
  private notify(fn: () => void): void {
    if (this.notifications) this.notifications.push(fn); else fn();
  }
  private publish(notify: (callback: () => void) => void = callback => callback()): void {
    const notifications = this.notifications ?? []; this.notifications = undefined;
    for (const fn of notifications) notify(fn);
  }
  private finish(lane: Lane, outcome: Outcome<Uint8Array>): void {
    void this.run({tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id});
    const call = lane.call; lane.call = undefined;
    lane.binding = undefined;
    if (call?.overlay) {
      const overlay = this.overlays.get(call.overlay);
      if (outcome.tag === 'Returned' && overlay) overlay.done = true;
      else this.overlays.delete(call.overlay);
    }
    this.notify(() => { if (call) call.resolve(outcome); else this.options.onRecovered?.(outcome); });
  }
  private recompute(staged?: StagedBatch['staged']): void {
    this.subscriptions.recompute(this.overlays, fn => this.notify(fn), this.options.onDiagnostic, staged);
  }
  // A stream whose history is gone ends its own call and lane; the client and other lanes go on.
  private async retire(lane: Lane, outcome: 'LocallyUnknown'): Promise<void> {
    if (!await this.edit(lane, record => {
      record.retired = true;
      if (record.pending) record.pending = {...record.pending, inflight: false, untouched: false};
    })) return;
    this.finish(lane, {tag: outcome});
    await this.dropLane(lane);
  }
  private async dropLane(lane: Lane): Promise<void> {
    this.lanes.delete(lane.id);
    if (lane.retry !== undefined) this.clock.clear(lane.retry);
    lane.abort?.abort();
    await lane.lease.release();
  }
  // `lane` sent the mismatching request: its call learns why, and every other call is unknown.
  private async fence(outcome: 'LocallyUnknown' | 'RequestMismatch', lane?: Lane, epoch = this.phase.epoch): Promise<void> {
    await this.installation(state => this.run({tag: 'Resume', epoch, run: async () => {
      await this.options.storage.write(fresh(state.installation), replaceRecords);
      if (lane?.record.pending && outcome === 'RequestMismatch') {
        this.finish(lane, {tag: outcome});
        delete lane.record.pending;
      }
      await this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'});
    }}));
  }
  subscribe(want: Want, args: Uint8Array, onChange: (sub: Subscription, change: Change<Uint8Array, Record<number, SlotRow>>) => void,
    onEnd?: (reason: SubscriptionEnd) => void): Subscription;
  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    onChange: (sub: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void,
    onEnd: ((reason: SubscriptionEnd) => void) | undefined,
    decode: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    onChange: (sub: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void,
    onEnd?: (reason: SubscriptionEnd) => void, decode?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys> {
    return this.subscriptions.subscribe(want, args, onChange, onEnd, decode);
  }
  subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array,
    handlers: EventHandlers<P, V, Slots, Keys>, envelope: DecodeEventGroup<P>,
    codec?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys> {
    if (resolveBinding(this.wants, this.kinds, want)?.kind !== 'event') throw new ClientError('UnknownEvent');
    return this.subscriptions.subscribeEvent(want, topic, handlers, envelope, codec);
  }
  room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    handlers: RoomHandlers<S, M, V, Slots, Keys>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys> {
    return this.subscriptions.room(want, args, handlers, decode, live);
  }
  private subscribeAll(): Promise<void> {
    return this.subscriptions.sendPending(() => this.phase.tag === 'Ready',
      frame => this.send(frame, this.phase.epoch), () => this.incompatible(1008));
  }
  private writeFrame(frame: Frame, epoch: number): void {
    try { this.socket?.send(this.options.frame.encode(frame)); }
    catch { void this.run({tag: 'Transient', epoch}); }
  }
  private async send(frame: Frame, epoch: number): Promise<void> {
    await this.installation(() => this.run({tag: 'Resume', epoch, run: () => this.writeFrame(frame, epoch)}));
  }
  async close(): Promise<void> {
    this.removeBrowserWake?.(); this.removeBrowserWake = undefined;
    await this.enqueue(async () => {
      await this.run({tag: 'Stop', state: 'Closed', outcome: 'LocallyUnknown'});
      for (const lane of this.lanes.values()) await lane.lease.release();
    });
  }
}
