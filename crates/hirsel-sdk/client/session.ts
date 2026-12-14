import {OrderedDispatch} from './ordered.js';
import {ClientError, connectionError, type BoundSettings, type Options, type State} from './client-api.js';
import {defaultClock, type Clock, type Socket} from './browser.js';
import {fresh, runMemoryInstallation, tryMemoryLock, unlockMemoryLock, maxU64, randomGeneration, type Caller, type Installation, type InstallationRows,
  type Lease, type MemoryLedger, type MemorySlot, type QueueEdits, type Stored, type StreamEdits, type StreamId, type StreamRecord} from './persistence.js';
import {Subscriptions} from './subscriptions.js';
import {Snapshots} from './snapshots.js';
import type {Basis, KeptImages, PinResult} from './kept.js';
import {eventCallback} from './event.js';
import {PublicationDriver} from './publication-driver.js';
import {credential, type Event, type Phase} from './state.js';
import {pendingIntents, setSentPhase, step, type KernelEvent, type KernelState, type SessionAction, type Transition} from './kernel.js';
import type {Completion as DriverCompletion, DriverRequest, PendingIntent, StepEffect} from './protocol/step.js';
import type {Codec} from './protocol/codec.js';
import {RecoveryDriver} from './recovery-driver.js';
import {Fifo} from './fifo.js';
import {Inbox} from './inbox.js';
import {Frame as protocolFrame, type Done, type Frame, type Want, type WindowWant} from './protocol/frame.js';
import {CallWriter, type OrderedFrameScratch} from './credit.js';
import {LeasedStreams, PendingLanes, owedRecoveries, collectAnswers, inspectOutcomes,
  KeyedTime, type Binding, type Completion, type FindBinding, type Lane, type Leased, type QueuedCall} from './lanes.js';
import {Queues, type Item} from './queues.js';
import {credentialUsable, HttpAuthority, ReleaseObserver} from './delivery.js';
import type {Outcome} from './outcome.js';

// The state of one open client and the plumbing every part of it shares: the serialized work
// queue, the kernel step, storage writes under the installation lock, and timers. `Client` in
// live.ts adds the session's behaviour.
// The checked JavaScript build has no abstract members, so `Client` overrides these bodies.
const completed = Promise.resolve();
const silent = () => {};
function absent(): never { throw new Error('Session member not provided'); }

export abstract class Session {
  state: State = 'Connecting';
  protected closeCode?: number;
  get lastCloseCode(): number | undefined { return this.closeCode; }
  readonly generation: bigint;
  protected readonly installationId: bigint;
  protected readonly recovery: RecoveryDriver;
  protected readonly httpAuthority: HttpAuthority;
  protected caller: Caller | null;
  protected lanes = new Map<number, Lane>();
  protected readonly lanesList: Lane[] = [];
  protected lanesEpoch = 0;
  protected readonly streams = new LeasedStreams();
  protected readonly pendingLanes = new PendingLanes();
  protected nextLane = 0;
  protected readonly kernel: KernelState;
  protected readonly frameCodec: Codec<Frame>;
  protected get phase(): Phase { return this.kernel.phase; }
  protected socket?: Socket;
  protected probe?: import('./round-trip.js').LinkProbe;
  protected window?: import('./credit.js').SendWindow;
  protected helloWant: WindowWant = {calls: 0, byte_count: 0n, head_bytes: 0};
  protected absent = new Set<number>();
  protected local = new Map<bigint, QueuedCall>();
  protected nextLocal = 0n;
  protected readonly inbox = new Inbox();
  protected readonly callWriter = new CallWriter();
  protected readonly plainReduce: boolean;
  private readonly workFns: Array<(() => void | Promise<void>) | undefined> = [];
  private readonly workPromises: Array<Promise<void> | undefined> = [];
  private readonly workResolves: Array<(() => void) | undefined> = [];
  private readonly workRejects: Array<((error: unknown) => void) | undefined> = [];
  private workHead = 0;
  private workTail = 0;
  private workRunning = false;
  private workScheduled = false;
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
    }, () => { this.enqueueVoid(() => this.subscribeAll()); }, handle => {
      const {effects} = this.reduce({tag: 'Host', value: {tag: 'Unsubscribe', value: handle}});
      for (const {operation, request} of effects) if (request.tag === 'Send') {
        this.enqueueVoid(() => this.send(request.value, this.phase.epoch, operation));
      }
    });
  }
  protected calls = new Fifo<QueuedCall>();
  protected readonly queues: Queues;
  protected readonly ordered: OrderedDispatch;
  protected readonly release = new ReleaseObserver();
  protected readonly snapshots: Snapshots;
  /** The installation's kept images: durable pins and their offline reopen policy. */
  get kept(): KeptImages { return this.snapshots.kept; }
  private basis(): Basis | undefined {
    const phase = this.phase, domain = this.kernel.positionDomain;
    if (phase.tag !== 'Ready' || !this.socket || !domain || this.release.deployment?.length !== 32) return;
    return {deployment: this.release.deployment!, history: domain.store, branch: domain.branch, version: phase.version};
  }
  /** Pins the image the handle's interest holds now, at most `maxBytes` of content, or refuses it
   * when null: the query's declaration does not permit a durable pin. A released handle pins nothing. */
  pin(handle: object, maxBytes: number | null): Promise<PinResult> {
    const sub = this.subscriptions.held(handle);
    if (!sub) return Promise.resolve({tag: 'Refused', reason: 'Released'});
    return this.snapshots.pin(sub, maxBytes);
  }
  protected readyResolve!: () => void;
  protected readyReject!: (error: unknown) => void;
  protected ready: Promise<void>;
  protected constructor(protected readonly options: Options, state: Installation, protected readonly wants: Want[],
    protected readonly bindingFor: FindBinding, leased: readonly Leased[], protected readonly settings: BoundSettings, opened: KernelState) {
    this.generation = state.generation; this.installationId = state.installation;
    this.frameCodec = options.frame ?? protocolFrame;
    const nativeCodec = this.frameCodec === protocolFrame;
    this.plainReduce = this.reduce === Session.prototype.reduce;
    // The kernel copies the request at admission. MemoryStorage can preserve
    // that copy while the request bytes and want stay inside the client.
    this.recovery = new RecoveryDriver(options.storage, {installation: state.installation, generation: state.generation},
      () => this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'}), nativeCodec && options.returnedError === undefined);
    this.caller = state.caller;
    for (const [stream, lease, binding] of leased) this.addLeased(stream, state.streams[stream], lease, binding);
    this.clock = options.clock ?? defaultClock;
    this.keyed = new KeyedTime(this.clock);
    this.queues = new Queues({storage: options.storage, scope: {installation: state.installation, generation: state.generation},
      clock: this.clock, ageMs: settings.queueAgeMs, caller: () => this.caller, bindingFor, returnedError: options.returnedError,
      locked: fn => this.installationLock(fn), patch: (streams, queue) => this.patchStorage(streams, queue),
      admitMemory: (records, slots, count) => this.admitMemory(records, slots, count),
      admitMemoryLocked: (records, slots, count) => this.admitMemoryLocked(records, slots, count),
      admitMemoryOneLocked: record => this.admitMemoryOneLocked(record),
      noteSent: this.plainReduce ? (intent, position, row) => setSentPhase(this.kernel, intent, position, row) : undefined,
      reduce: event => this.reduce(event), record: delivery => this.publications.record(delivery),
      recordOrdered: (call, intent, outcome, version, position) => this.publications.recordOrdered(call, intent, outcome, version, position),
      withdrawn: () => this.intentsChanged(),
      enqueue: fn => this.enqueue(fn), enqueueVoid: fn => this.enqueueVoid(fn),
      pump: () => this.schedulePump(), expired: item => this.expire(item),
      timeout: call => this.drop(call, {}),
      leaseLost: () => this.apply({tag: 'LeaseLost', value: this.kernel.lease ?? 0n})});
    this.ordered = new OrderedDispatch({
      fence: async () => {
        await this.writeStorage(fresh(this.installationId));
        await this.snapshots.clear();
        await this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'});
      },
      capacity: (stream, p, request, reply) => eventCallback(() => options.onQueueCapacity?.(stream, p, request, reply)),
      recovered: items => this.publications.recovered(items), resubscribe: () => this.subscribeAll(),
      undecided: queue => this.publications.undecided(queue),
      gone: slot => this.absent.has(slot),
      queues: this.queues, caller: () => this.caller, now: () => this.keyed.now(),
      clock: () => this.clock.now(), deadline: () => this.settings.deadlineMs,
      current: () => this.phase.tag === 'Ready' && this.socket !== undefined,
      transact: fn => this.installation(fn), rows: fn => this.installationRows(fn),
      acquireLedger: () => this.acquireMemoryLedger(), releaseLedger: () => this.releaseMemoryLedger(),
      shareRequest: () => this.recovery.shareRequest,
      save: state => this.writeStorage(state),
      patch: (records, intents) => this.patchStorage(records, intents),
      send: frame => this.writeFrame(frame, this.phase.epoch),
      sendOrdered: this.plainReduce && nativeCodec
        ? (scratch, count, cursorCount) => this.sendOrdered(scratch, count, cursorCount) : undefined,
      sendOrderedOne: this.plainReduce && nativeCodec
        ? (handle, epoch, key, position, slot, deadline, arg, once, cursors, cursorCount) =>
            this.sendOrderedOne(handle, epoch, key, position, slot, deadline, arg, once, cursors, cursorCount) : undefined,
      pump: () => this.schedulePump(),
      retry: (ms, fn) => this.clock.set(fn, ms), fail: () => this.incompatible(1008),
    }, nativeCodec);
    this.httpAuthority = new HttpAuthority(() => this.state, () => credential(this.phase), options.credential !== undefined,
      (cause, retried) => this.run({tag: retried ? 'Unbound' : 'CredentialLost', cause}),
      work => this.enqueue(work));
    this.snapshots = new Snapshots(options.storage, settings.imagesBytes, () => this.caller,
      sub => bindingFor(sub.want)?.kind === 'query', () => ({caller: this.caller, generation: this.generation}),
      {release: options.offline?.release ?? [], basis: () => this.basis()});
    this.kernel = opened;
    this.subscriptions = this.makeSubscriptions();
    this.publications = new PublicationDriver(this.subscriptions, {
      plainReduce: this.plainReduce,
      phase: () => this.phase, state: () => this.kernel,
      owed: () => owedRecoveries(this.lanes.values(), this.kernel.scope),
      run: event => this.run(event),
      reduce: input => this.reduce(input),
      publishVersion: (epoch, version) => this.publishVersion(epoch, version),
      inspectOutcomes: (done, local) => inspectOutcomes(this.streams, this.local, done, local),
      collectAnswers: (rows, version, seen, out) => collectAnswers(this.streams, rows, version, seen, out, true),
      complete: done => this.completeCalls(done),
      outcomes: (rows, version) => this.outcomes(rows, version),
      adjacent: (frames, publish) => this.ordered.adjacent(frames, publish),
      handoff: publish => this.ordered.handoff(publish),
      ordered: (rows, version) => this.ordered.answers(rows, version),
      finishLocal: (id, outcome, version) => this.finishLocal(id, outcome, version),
      incompatible: (code, epoch) => this.incompatible(code, epoch),
      resubscribe: () => this.subscribeAll(),
      applyCredit: grant => { if (this.window?.apply(this.window.epoch, grant)) this.schedulePump(); },
      pump: () => this.schedulePump(),
      queueOf: handle => this.ordered.queueOf(handle),
      published: subs => this.snapshots.published(subs),
      suspend: () => this.snapshots.kept.suspend(this.caller),
    });
    if (options.onPublication) this.publications.observe(options.onPublication);
    this.ready = new Promise((resolve, reject) => {this.readyResolve = resolve; this.readyReject = reject;});
    void this.ready.catch(() => {});
  }
  protected addLeased(stream: string, record: StreamRecord, lease: Lease, binding?: Binding): Lane {
    const lane: Lane = {id: this.nextLane++, stream, record, lease, binding};
    this.lanes.set(lane.id, lane);
    this.lanesList.push(lane);
    this.lanesEpoch++;
    this.streams.set(stream, lane);
    this.pendingLanes.add(lane);
    this.watchLease(lane, lease);
    return lane;
  }
  protected removeLeased(lane: Lane): void {
    this.lanes.delete(lane.id);
    const idx = this.lanesList.indexOf(lane);
    if (idx >= 0) {
      const last = this.lanesList.pop()!;
      if (idx < this.lanesList.length) this.lanesList[idx] = last;
    }
    this.lanesEpoch++;
    this.streams.delete(lane.stream);
    this.pendingLanes.remove(lane);
    this.queues.dropped(lane);
  }
  protected watchLease(lane: Lane, lease: Lease): void {
    void lease.lost.then(() => this.enqueue(async () => {
      if (this.lanes.get(lane.id) === lane && lane.lease === lease && this.state !== 'Closed') await this.apply({tag: 'LeaseLost', value: this.kernel.lease ?? 0n});
    }));
  }
  whenReady(): Promise<void> { return this.ready; }
  // The session's round trip; undefined until its first Pong. A new session starts a new estimate.
  get roundTrip(): import('./round-trip.js').RoundTrip | undefined { return this.probe?.estimate; }
  protected enqueue(fn: () => void | Promise<void>): Promise<void> {
    this.inbox.seal();
    this.queues.sealSubmissions();
    let resolve!: () => void;
    let reject!: (error: unknown) => void;
    const next = new Promise<void>((ok, fail) => { resolve = ok; reject = fail; });
    const i = this.workTail++;
    this.workFns[i] = fn;
    this.workPromises[i] = next;
    this.workResolves[i] = resolve;
    this.workRejects[i] = reject;
    this.scheduleWork();
    return next;
  }
  protected enqueueVoid(fn: () => void | Promise<void>): void {
    this.inbox.seal();
    this.queues.sealSubmissions();
    const i = this.workTail++;
    this.workFns[i] = fn;
    this.workPromises[i] = undefined;
    this.workResolves[i] = undefined;
    this.workRejects[i] = undefined;
    this.scheduleWork();
  }
  private scheduleWork(): void {
    if (!this.workRunning && !this.workScheduled) {
      this.workScheduled = true;
      void completed.then(this.drainWork);
    }
  }
  private readonly resumeWork = (): void => {
    this.workRunning = false;
    if (this.workHead < this.workTail) this.drainWork();
  };
  private failTask(promise: Promise<void> | undefined, reject: ((error: unknown) => void) | undefined, error: unknown): boolean {
    if (reject) {
      reject(error);
      promise?.catch(silent);
    }
    if (error instanceof ClientError) return false;
    const stopped = this.unavailable(error);
    if (stopped !== undefined && stopped instanceof Promise) {
      stopped.then(this.resumeWork, this.resumeWork);
      return true;
    }
    return false;
  }
  private readonly drainWork = (): void => {
    this.workScheduled = false;
    if (this.workRunning) return;
    this.workRunning = true;
    const fns = this.workFns, promises = this.workPromises, resolves = this.workResolves, rejects = this.workRejects;
    while (this.workHead < this.workTail) {
      const i = this.workHead++;
      const fn = fns[i]!, promise = promises[i], resolve = resolves[i], reject = rejects[i];
      fns[i] = undefined;
      if (resolve !== undefined) { promises[i] = undefined; resolves[i] = undefined; rejects[i] = undefined; }
      if (this.workHead === this.workTail) this.workHead = this.workTail = 0;
      let result: void | Promise<void>;
      try {
        result = fn();
      } catch (error) {
        if (this.failTask(promise, reject, error)) return;
        continue;
      }
      if (result !== undefined && result instanceof Promise) {
        result.then(() => {
          resolve?.();
          this.resumeWork();
        }, error => {
          if (!this.failTask(promise, reject, error)) this.resumeWork();
        });
        return;
      }
      resolve?.();
    }
    this.workRunning = false;
  };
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
    if (state === 'Unbound' || state === 'BindingRevoked') {
      // The kept records are revoked now, before any queued work can commit a pin.
      void this.snapshots.kept.revoke().catch(() => {});
      void this.enqueue(() => this.snapshots.clear()).catch(() => {});
    }
    if (this.stateListeners.size !== 0) {
      for (const listen of [...this.stateListeners]) eventCallback(() => listen(state, this.closeCode));
    }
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
    if (this.intentListeners.size === 0) return;
    for (const listen of [...this.intentListeners]) eventCallback(listen);
  }
  protected async unavailable(error: unknown): Promise<void> {
    if (this.phase.tag === 'Closed') return;
    await this.run({tag: 'Stop', state: 'StorageUnavailable', cause: error});
  }
  protected async installation<T>(fn: (state: Installation) => Promise<T>): Promise<T | undefined> {
    return this.installationLock(async () => {
      const state = await this.recovery.current([...this.lanes.values()].map(lane => lane.stream), this.caller);
      return state ? fn(state) : this.installationFenced();
    });
  }
  private installationRows<T>(fn: (rows: InstallationRows) => T | Promise<T>): T | undefined | Promise<T | undefined> {
    return this.installationLock<T | undefined>(() => {
      const rows = this.recovery.currentRows(this.lanes, this.caller);
      if (rows !== undefined && rows instanceof Promise) return rows.then(current => current ? fn(current) : this.installationFenced());
      return rows ? fn(rows) : this.installationFenced();
    });
  }
  private acquireMemoryLedger(): MemoryLedger | Promise<undefined> | undefined {
    const storage = this.options.storage;
    if (!storage[tryMemoryLock]?.()) return undefined;
    const ledger = this.recovery.currentLedger(this.lanes, this.caller, this.lanesEpoch);
    if (ledger === undefined) {
      storage[unlockMemoryLock]!();
      return undefined;
    }
    if (ledger === false) {
      return this.installationFenced().finally(() => storage[unlockMemoryLock]!());
    }
    return ledger;
  }
  private releaseMemoryLedger(): void {
    this.options.storage[unlockMemoryLock]!();
  }
  protected admitMemory(records: readonly Stored[], slots: (MemorySlot | undefined)[], count?: number): true | undefined {
    const ledger = this.recovery.ledger();
    if (!ledger) return;
    ledger.admit(records, slots, this.recovery.shareRequest, count);
    return true;
  }
  protected admitMemoryLocked(records: readonly Stored[], slots: (MemorySlot | undefined)[], count: number): true | undefined {
    const storage = this.options.storage;
    if (!storage[tryMemoryLock]?.()) return undefined;
    try {
      const ledger = this.recovery.ledger();
      if (!ledger) return undefined;
      ledger.admit(records, slots, this.recovery.shareRequest, count);
      return true;
    } finally {
      storage[unlockMemoryLock]!();
    }
  }
  protected admitMemoryOneLocked(record: Stored): MemorySlot | undefined {
    const storage = this.options.storage;
    if (!storage[tryMemoryLock]?.()) return undefined;
    try {
      const ledger = this.recovery.ledger();
      if (!ledger) return undefined;
      return ledger.admitOne(record, this.recovery.shareRequest);
    } finally {
      storage[unlockMemoryLock]!();
    }
  }
  private publishVersion(epoch: number, version: bigint): void {
    if (!this.plainReduce) {
      this.reduce({tag: 'Phase', event: {tag: 'PublishedVersion', epoch, version}});
      return;
    }
    const phase = this.kernel.phase;
    if (phase.epoch !== epoch || phase.tag !== 'Ready') return;
    phase.version = version;
    const domain = this.kernel.positionDomain;
    if (domain) {
      const bookmark = this.kernel.bookmark;
      if (bookmark && bookmark.store === domain.store && bookmark.branch === domain.branch) {
        bookmark.version = version;
      } else {
        this.kernel.bookmark = {store: domain.store, branch: domain.branch, version};
      }
    }
  }
  private async installationFenced(): Promise<undefined> {
    await this.run({tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown'});
    return undefined;
  }
  protected installationLock<T>(fn: () => Promise<T>): Promise<T>;
  protected installationLock<T>(fn: () => T | Promise<T>): T | Promise<T>;
  protected installationLock<T>(fn: () => T | Promise<T>): T | Promise<T> {
    const owned = this.options.storage[runMemoryInstallation]?.(fn);
    return owned ? owned.value : this.waitForInstallation(fn);
  }
  private async waitForInstallation<T>(fn: () => T | Promise<T>): Promise<T> {
    const lock = await this.recovery.acquire(true);
    if (!lock) {
      const error = new ClientError('StorageUnavailable');
      await this.unavailable(error);
      throw error;
    }
    try { return await fn(); } finally { await lock.release(); }
  }
  /** Every kernel input passes through here. The Tap build overrides it; this build has no other seam. */
  protected reduce(input: KernelEvent, callKey?: bigint): Transition {
    return step(this.kernel, input, callKey);
  }
  protected advance(input: KernelEvent): Promise<void> | undefined {
    const {state, actions} = this.reduce(input);
    const first = actions[0];
    if (actions.length === 1 && first.tag === 'Credit') {
      if (this.window?.apply(...first.frame.values)) this.schedulePump();
      return;
    }
    if (actions.length) return this.effects(state.phase, actions);
  }
  protected apply(input: KernelEvent): Promise<void> {
    return this.advance(input) ?? completed;
  }
  protected run(event: Event): Promise<void> {
    if (event.tag === 'CallFinished' || event.tag === 'RetryElapsed') {
      const lane = this.lanes.get(event.lane);
      if (lane?.record.pending) this.pendingLanes.candidates.add(lane);
    }
    return this.apply({tag: 'Phase', event});
  }
  protected effect(request: DriverRequest): StepEffect {
    const {effects: [effect]} = this.reduce({tag: 'Request', request});
    return effect;
  }
  protected request(request: DriverRequest): bigint { return this.effect(request).operation; }

  protected writeRaw(bytes: Uint8Array, epoch: number): void {
    if (!this.socket || this.phase.epoch !== epoch) return;
    if (this.kernel.operation === maxU64) throw new RangeError('Driver operation IDs exhausted');
    this.kernel.operation++;
    // WebSocket.send snapshots before returning. An injected socket may retain its argument.
    try { this.socket.send(this.options.socket ? bytes.slice() : bytes); }
    catch { void this.run({tag: 'Transient', epoch}); }
  }
  protected sendOrdered(scratch: OrderedFrameScratch, count: number, cursorCount: number): void {
    this.writeRaw(this.callWriter.encodeOrdered(scratch, count, cursorCount), this.phase.epoch);
  }
  protected sendOrderedOne(handle: bigint, epoch: bigint, key: Uint8Array, position: bigint, slot: number,
    deadline: number, arg: Uint8Array, once: boolean, cursors: readonly import('./protocol/frame.js').SettledCursor[], cursorCount: number): void {
    this.writeRaw(this.callWriter.encodeOrderedOne(handle, epoch, key, position, slot, deadline, arg, once, cursors, cursorCount), this.phase.epoch);
  }
  protected writeFrame(frame: Frame, epoch: number, operation?: bigint): void {
    if (!this.socket || this.phase.epoch !== epoch) return;
    operation ??= this.request({tag: 'Send', value: frame});
    try {
      const codec = this.frameCodec;
      if (codec === protocolFrame && (frame.tag === 'Call' || frame.tag === 'Window')) {
        const bytes = frame.tag === 'Call' ? this.callWriter.encode(...frame.values)
          : this.callWriter.encodeWindow(frame.values[0], frame.values[1].calls, frame.values[1].byte_count,
            frame.values[1].head_bytes, frame.values[2], frame.values[3], frame.values[4]);
        // WebSocket.send snapshots before returning. An injected socket may retain its argument.
        this.socket.send(this.options.socket ? bytes.slice() : bytes);
      } else this.socket.send(codec.encode(frame));
      void this.complete(operation, {tag: 'Done'});
    } catch {
      void this.complete(operation, {tag: 'Failed', value: 'transport send failed'});
      void this.run({tag: 'Transient', epoch});
    }
  }
  protected async writeStorage(state: Installation): Promise<void> {
    await this.recovery.commit({state, lease: this.kernel.lease ?? 0n,
      streams: this.recovery.streams(this.lanes.values(), state.streams, this.caller),
      issue: request => this.effect(request), complete: (id, value) => this.complete(id, value)});
  }
  protected patchStorage(patch: StreamEdits, queue?: QueueEdits): true | Promise<boolean> {
    return this.recovery.patch(patch, queue);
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
    this.enqueueVoid(() => this.run(event));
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
  protected drop(_call: QueuedCall, _why: {error?: unknown}): Promise<void> { return absent(); }
  protected expire(_item: Item): Promise<void> { return absent(); }
}
