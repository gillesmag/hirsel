import {ClientError, connectionError, type BoundSettings, type Options, type State} from './client-api.js';
import {defaultClock, type Clock, type Socket} from './browser.js';
import {maxU64, randomGeneration, type Caller, type Installation,
  type Lease, type QueueEdits, type StreamEdits, type StreamId, type StreamRecord} from './persistence.js';
import {Subscriptions} from './subscriptions.js';
import {Snapshots} from './snapshots.js';
import {eventCallback} from './event.js';
import {PublicationDriver, intentBytes} from './publication-driver.js';
import {credential, type Event, type Phase} from './state.js';
import {step, type KernelEvent, type KernelState, type SessionAction, type Transition} from './kernel.js';
import type {Completion as DriverCompletion, DriverRequest, StepEffect} from './protocol/step.js';
import {RecoveryDriver} from './recovery-driver.js';
import {Inbox} from './inbox.js';
import type {Done, Frame, Want, WindowWant} from './protocol/frame.js';
import {HttpWaiters, owedRecoveries, storedAnswers, inspectOutcomes,
  KeyedTime, type Binding, type Completion, type FindBinding, type Lane, type Leased, type QueuedCall} from './lanes.js';
import {Queues, type Item} from './queues.js';
import {credentialUsable, HttpAuthority} from './delivery.js';
import type {Outcome} from './outcome.js';

// The state of one open client and the plumbing every part of it shares: the serialized work
// queue, the kernel step, storage writes under the installation lock, and timers. `Client` in
// live.ts adds the session's behaviour.
// The checked JavaScript build has no abstract members, so `Client` overrides these bodies.
function absent(): never { throw new Error('Session member not provided'); }

export abstract class Session {
  state: State = 'Connecting';
  protected closeCode?: number;
  get lastCloseCode(): number | undefined { return this.closeCode; }
  readonly generation: bigint;
  // The version of an earlier client's stored state that this open deleted, or undefined.
  readonly discardedStorage: number | undefined;
  protected readonly installationId: bigint;
  protected readonly recovery: RecoveryDriver;
  protected readonly httpAuthority: HttpAuthority;
  protected caller: Caller | null;
  protected lanes = new Map<number, Lane>();
  protected readonly streams = new Map<string, Lane>();
  protected readonly httpPending = new HttpWaiters();
  protected nextLane = 0;
  protected kernel: KernelState;
  protected get phase(): Phase { return this.kernel.phase; }
  protected socket?: Socket;
  protected probe?: import('./round-trip.js').LinkProbe;
  protected window?: import('./credit.js').SendWindow;
  protected helloWant: WindowWant = {calls: 0, byte_count: 0n, head_bytes: 0};
  protected absent = new Set<number>();
  protected local = new Map<bigint, QueuedCall>();
  protected nextLocal = 0n;
  protected readonly inbox = new Inbox();
  protected work: Promise<void> = Promise.resolve();
  protected pumpQueued = false;
  protected readonly keyed: KeyedTime;
  protected timer?: unknown;
  protected stableTimer?: unknown;
  protected clock: Clock;
  protected removeBrowserWake?: () => void;
  protected subscriptions: Subscriptions;
  protected publications: PublicationDriver;
  protected readonly intentPrefix = randomGeneration() & (maxU64 << 64n);
  protected readonly stateListeners = new Set<(state: State, lastCloseCode?: number) => void>();
  protected readonly intentListeners = new Set<() => void>();
  protected nextIntent = 0n;
  protected makeSubscriptions(): Subscriptions {
    return new Subscriptions(this.kernel.findWant, {
      ready: () => this.phase.tag === 'Ready' && this.socket !== undefined,
      pacing: this.settings,
      backlog: () => this.socket?.bufferedAmount ?? 0,
      write: frame => this.roomFrame(frame),
      clock: this.clock,
      roundTrip: () => this.roundTrip,
    }, () => { void this.enqueue(() => this.subscribeAll()); }, handle => {
      const {effects} = this.reduce({tag: 'Host', value: {tag: 'Unsubscribe', value: handle}});
      for (const {operation, request} of effects) if (request.tag === 'Send') {
        void this.enqueue(() => this.send(request.value, this.phase.epoch, operation));
      }
    });
  }
  protected calls = new Set<QueuedCall>();
  protected readonly queues: Queues;
  protected readonly snapshots: Snapshots;
  protected readyResolve!: () => void;
  protected readyReject!: (error: unknown) => void;
  protected ready: Promise<void>;
  protected constructor(protected readonly options: Options, state: Installation, protected readonly wants: Want[],
    protected readonly bindingFor: FindBinding, leased: readonly Leased[], protected readonly settings: BoundSettings, opened: KernelState) {
    this.generation = state.generation; this.installationId = state.installation;
    this.discardedStorage = options.storage.discarded;
    this.recovery = new RecoveryDriver(options.storage, {installation: state.installation, generation: state.generation});
    this.caller = state.caller;
    for (const [stream, lease, binding] of leased) this.addLeased(stream, state.streams[stream], lease, binding);
    this.clock = options.clock ?? defaultClock;
    this.keyed = new KeyedTime(this.clock);
    this.queues = new Queues({storage: options.storage, scope: {installation: state.installation, generation: state.generation},
      clock: this.clock, ageMs: settings.queueAgeMs, caller: () => this.caller, bindingFor, returnedError: options.returnedError,
      locked: fn => this.installationLock(fn), patch: (streams, queue) => this.patchStorage(streams, queue),
      reduce: event => this.reduce(event), record: delivery => this.publications.record(delivery),
      withdrawn: () => this.intentsChanged(),
      enqueue: fn => this.enqueue(fn), pump: () => this.schedulePump(), expired: item => this.expire(item),
      leaseLost: () => this.apply({tag: 'LeaseLost', value: this.kernel.lease ?? 0n})});
    this.httpAuthority = new HttpAuthority(() => this.state, () => credential(this.phase), options.credential !== undefined,
      (cause, retried) => this.run({tag: retried ? 'Unbound' : 'CredentialLost', cause}),
      work => this.enqueue(work));
    this.snapshots = new Snapshots(options.storage, settings.imagesBytes, () => this.caller,
      sub => bindingFor(sub.want)?.kind === 'query');
    this.kernel = {...opened, identity: {place: new TextEncoder().encode(options.url), history: intentBytes(state.installation)}};
    this.subscriptions = this.makeSubscriptions();
    this.publications = new PublicationDriver(this.subscriptions, {
      phase: () => this.phase, state: () => this.kernel,
      owed: () => owedRecoveries(this.lanes.values(), this.kernel.scope),
      run: event => this.run(event),
      reduce: input => this.reduce(input),
      inspectOutcomes: (done, local) => inspectOutcomes(this.streams, this.local, done, local),
      storedAnswers: (rows, version, seen) => storedAnswers(this.streams, rows, version, seen),
      complete: done => this.completeCalls(done),
      outcomes: (rows, version) => this.outcomes(rows, version),
      finishLocal: (id, outcome, version) => this.finishLocal(id, outcome, version),
      incompatible: (code, epoch) => this.incompatible(code, epoch),
      resubscribe: () => this.subscribeAll(),
      pump: () => this.schedulePump(),
      published: subs => this.snapshots.published(subs),
    });
    if (options.onPublication) this.publications.observe(options.onPublication);
    this.ready = new Promise((resolve, reject) => {this.readyResolve = resolve; this.readyReject = reject;});
    void this.ready.catch(() => {});
  }
  protected addLeased(stream: string, record: StreamRecord, lease: Lease, binding?: Binding): Lane {
    const lane: Lane = {id: this.nextLane++, stream, record, lease, binding};
    this.lanes.set(lane.id, lane);
    this.streams.set(stream, lane);
    this.httpPending.add(lane);
    this.watchLease(lane, lease);
    return lane;
  }
  protected watchLease(lane: Lane, lease: Lease): void {
    void lease.lost.then(() => this.enqueue(async () => {
      if (this.lanes.get(lane.id) === lane && lane.lease === lease && this.state !== 'Closed') await this.apply({tag: 'LeaseLost', value: this.kernel.lease ?? 0n});
    }));
  }
  whenReady(): Promise<void> { return this.ready; }
  // The session's round trip; undefined until its first Pong. A new session starts a new estimate.
  get roundTrip(): import('./round-trip.js').RoundTrip | undefined { return this.probe?.estimate; }
  protected enqueue(fn: () => Promise<void>): Promise<void> {
    this.inbox.seal();
    const next = this.work.then(fn);
    this.work = next.catch(error => error instanceof ClientError ? undefined : this.unavailable(error));
    return next;
  }
  protected setState(state: State): void {
    this.state = state;
    this.httpAuthority.stateChanged(state);
    if (state !== 'CredentialNeeded' && !credentialUsable(state)) {
      for (const call of this.calls) this.publications.reject(call, connectionError(this.phase, state));
      this.calls.clear();
    }
    // A stored intent waits through every other state (CLIENT-SPEC §6 "Open").
    if (state === 'Closed' || state === 'Fenced' || state === 'StorageUnavailable') this.queues.detachAll(connectionError(this.phase, state));
    // The snapshots go when the binding ends (CLIENT-SPEC §6 "Image snapshot").
    if (state === 'Unbound' || state === 'BindingRevoked') void this.enqueue(() => this.snapshots.clear()).catch(() => {});
    for (const listen of [...this.stateListeners]) eventCallback(() => listen(state, this.closeCode));
  }
  /** Reports each later change of `state`, with the close code that caused it when there is one. */
  observeState(listener: (state: State, lastCloseCode?: number) => void): () => void {
    this.stateListeners.add(listener);
    return () => this.stateListeners.delete(listener);
  }
  /** Reports each stored intent the host submits or withdraws and each set of intents loaded from
   * storage, before the call returns. A Fate reaches observers in its publication instead. */
  observeIntents(listener: () => void): () => void {
    this.intentListeners.add(listener);
    return () => this.intentListeners.delete(listener);
  }
  protected intentsChanged(): void {
    for (const listen of [...this.intentListeners]) eventCallback(listen);
  }
  protected async unavailable(error: unknown): Promise<void> {
    if (this.phase.tag === 'Closed') return;
    await this.run({tag: 'Stop', state: 'StorageUnavailable', cause: error});
  }
  protected async installation<T>(fn: (state: Installation) => Promise<T>): Promise<T | undefined> {
    return this.installationLock(async () => {
      const state = await this.recovery.current([...this.lanes.values()].map(lane => lane.stream), this.caller);
      if (!state) {
        await this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'}); return;
      }
      return fn(state);
    });
  }
  protected async installationLock<T>(fn: () => Promise<T>): Promise<T> {
    const lock = await this.recovery.acquire(true);
    if (!lock) {
      const error = new ClientError('StorageUnavailable');
      await this.unavailable(error);
      throw error;
    }
    try { return await fn(); } finally { await lock.release(); }
  }
  /** Every kernel input passes through here. The Tap build overrides it; this build has no other seam. */
  protected reduce(input: KernelEvent): Transition {
    const result = step(this.kernel, input);
    this.kernel = result.state;
    return result;
  }
  protected apply(input: KernelEvent): Promise<void> {
    const {state, actions} = this.reduce(input);
    return this.effects(state.phase, actions);
  }
  protected run(event: Event): Promise<void> {
    return this.apply({tag: 'Phase', event});
  }
  protected effect(request: DriverRequest): StepEffect {
    const {effects: [effect]} = this.reduce({tag: 'Request', request});
    return effect;
  }
  protected request(request: DriverRequest): bigint { return this.effect(request).operation; }

  protected async writeStorage(state: Installation): Promise<void> {
    await this.recovery.commit({state, lease: this.kernel.lease ?? 0n,
      streams: this.recovery.streams(this.lanes.values(), state.streams, this.caller),
      issue: request => this.effect(request), complete: (id, value) => this.complete(id, value)});
  }
  protected async patchStorage(patch: StreamEdits, queue: QueueEdits = {}): Promise<boolean> {
    const committed = await this.recovery.patch(patch, queue);
    if (!committed) await this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'});
    return committed;
  }
  protected complete(operation: bigint, completion: DriverCompletion): Promise<void> {
    return this.apply({tag: 'Completed', values: [operation, completion]});
  }
  protected arm(ms: number, expired: () => void): unknown {
    const read = this.request({tag: 'Clock'});
    const now = BigInt(Math.max(0, Math.floor(this.clock.now())));
    this.reduce({tag: 'Completed', values: [read, {tag: 'Time', value: now}]});
    const operation = this.request({tag: 'WaitUntil', value: now + BigInt(Math.ceil(ms))});
    return this.clock.set(() => {
      if (this.reduce({tag: 'Completed', values: [operation, {tag: 'Done'}]}).completed) expired();
    }, ms);
  }
  protected post(event: Event): void {
    void this.enqueue(() => this.run(event)).catch(() => {});
  }
  protected effects(_scope: Phase, _actions: readonly SessionAction[]): Promise<void> { return absent(); }
  protected completeCalls(_done: readonly Completion[]): Promise<void> { return absent(); }
  protected outcomes(_rows: readonly Done[], _deliveryVersion: bigint): Promise<void> { return absent(); }
  protected finishLocal(_id: bigint, _outcome: Outcome<Uint8Array>, _deliveryVersion?: bigint): Promise<void> { return absent(); }
  protected incompatible(_code: number, _epoch?: number): Promise<void> { return absent(); }
  protected roomFrame(_frame: Frame): void { return absent(); }
  protected subscribeAll(): Promise<void> { return absent(); }
  protected send(_frame: Frame, _epoch: number, _operation?: bigint): Promise<void> { return absent(); }
  protected schedulePump(): void { return absent(); }
  protected expire(_item: Item): Promise<void> { return absent(); }
}
