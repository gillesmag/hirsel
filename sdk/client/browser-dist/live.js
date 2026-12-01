/**
 * @import {BoundSettings} from './client-api.js'
 */
import { resolveSettings } from './client-api.js';
/**
 * @import {EventTransport, Options, State} from './client-api.js'
 */
import { ClientError, WindowRefused, connectionError } from './client-api.js';
export { ClientError, SubjectTooLong, WindowRefused } from './client-api.js';
/**
 * @import {Clock, Socket} from './browser.js'
 */
import { afterTurn, defaultClock, listenForBrowserWake } from './browser.js';
import { copyWant } from './bindings.js';
/**
 * @import {Caller, HttpRequest, Installation, Lease, Storage, StreamEdits, StreamId, StreamRecord} from './persistence.js'
 */
import { claimStream, leaseIdleStream, sameCaller, emptyStream, fresh, hex, maxU64, randomGeneration, streamHex, replaceStream, u64, validCaller, validHttpRequest } from './persistence.js';
export { CorruptState, RECOVERY_VERSION, intact, validCaller, validHttpRequest } from './persistence.js';
/**
 * @import {CallOptions, Subscription, SubscriptionCodec} from './image.js'
 */
/**
 * @import {PendingCall, Publication} from './publication.js'
 */
/**
 * @import {LiveRoom, RoomCodec, RoomHandlers} from './room.js'
 */
import { Subscriptions } from './subscriptions.js';
import { subscribeHttp } from './http-subscribe.js';
/**
 * @import {DecodePayload} from './event.js'
 */
import { eventCallback } from './event.js';
import { PublicationDriver, intentBytes } from './publication-driver.js';
export { RoomPlayouts } from './room.js';
/**
 * @import {Event, Phase} from './state.js'
 */
import { canReconnect, credential, current, laneOwed, ownsHttp, stableMs } from './state.js';
/**
 * @import {KernelEvent, KernelState, SessionAction, Transition} from './kernel.js'
 */
import { Frame as protocolFrame, initialState, pendingIntents, step } from './kernel.js';
/**
 * @import {Completion as DriverCompletion, DriverRequest, IntentPhase, Open, PendingIntent, StepEffect} from './protocol/step.js'
 */
import { callHeader, encodeCall, SendWindow } from './credit.js';
import { RecoveryDriver } from './recovery-driver.js';
import { Inbox } from './inbox.js';
/**
 * @import {RoundTrip} from './round-trip.js'
 */
import { LinkProbe } from './round-trip.js';
import { subprotocol } from './protocol/frame.js';
/**
 * @import {CallItem, Done, Frame, LocalItem, Refusal, Row as SlotRow, Want, WindowWant} from './protocol/frame.js'
 */
/**
 * @import {Outcome, SubscriptionEnd} from './outcome.js'
 */
/**
 * @import {Binding, Completion, FindBinding, Lane, Leased, QueuedCall, Waiter} from './lanes.js'
 */
import { buildCallFrame, callDemand, deadlineRefused, expired, HttpWaiters, indexBindings, owner, owedRecoveries, pendingFor, KeyedTime, loadLanes, mintStream, needsRemint, queueWaiter, rejectLaneCall, settledRecord, storedAnswers, takeCalls, takeRecovery, inspectOutcomes } from './lanes.js';
/**
 * @import {HttpAttempt, HttpReply} from './delivery.js'
 */
import { credentialUsable, HttpAuthority, httpVerdict, recordHttpRefusal, sendHttp } from './delivery.js';
const futureSlackMs = 300000n;
/**
 * @type {Outcome<Uint8Array>}
 */
const gone = { tag: 'Failed', value: { tag: 'Gone' } };
/**
 * @implements {EventTransport}
 */
export class Client {
    options;
    wants;
    bindingFor;
    settings;
    /**
     * @type {State}
     */
    state = 'Connecting';
    /**
     * @type {(number) | undefined}
     */
    closeCode;
    /**
     * @returns {number | undefined}
     */
    get lastCloseCode() { return this.closeCode; }
    /**
     * @type {bigint}
     */
    generation;
    /**
     * @type {bigint}
     */
    installationId;
    /**
     * @type {RecoveryDriver}
     */
    recovery;
    /**
     * @type {HttpAuthority}
     */
    httpAuthority;
    /**
     * @type {Caller | null}
     */
    caller;
    lanes = (/**
     * @type {Map<number, Lane>}
     */
    (new Map()));
    streams = (/**
     * @type {Map<string, Lane>}
     */
    (new Map()));
    httpPending = new HttpWaiters();
    nextLane = 0;
    /**
     * @type {KernelState}
     */
    kernel;
    /**
     * @returns {Phase}
     */
    get phase() { return this.kernel.phase; }
    /**
     * @type {(Socket) | undefined}
     */
    socket;
    /**
     * @type {(LinkProbe) | undefined}
     */
    probe;
    /**
     * @type {(SendWindow) | undefined}
     */
    window;
    /**
     * @type {WindowWant}
     */
    helloWant = { calls: 0, byte_count: 0n, head_bytes: 0 };
    absent = (/**
     * @type {Set<number>}
     */
    (new Set()));
    local = (/**
     * @type {Map<bigint, QueuedCall>}
     */
    (new Map()));
    nextLocal = 0n;
    inbox = new Inbox();
    /**
     * @type {Promise<void>}
     */
    work = Promise.resolve();
    pumpQueued = false;
    /**
     * @type {KeyedTime}
     */
    keyed;
    /**
     * @type {(unknown) | undefined}
     */
    timer;
    /**
     * @type {(unknown) | undefined}
     */
    stableTimer;
    /**
     * @type {Clock}
     */
    clock;
    /**
     * @type {(() => void) | undefined}
     */
    removeBrowserWake;
    /**
     * @type {Subscriptions}
     */
    subscriptions;
    /**
     * @type {PublicationDriver}
     */
    publications;
    intentPrefix = randomGeneration() & (maxU64 << 64n);
    stateListeners = (/**
     * @type {Set<(state: State, lastCloseCode?: number) => void>}
     */
    (new Set()));
    nextIntent = 0n;
    /**
     * @returns {Subscriptions}
     */
    makeSubscriptions() {
        return new Subscriptions(this.kernel.findWant, {
            ready: () => this.phase.tag === 'Ready' && this.socket !== undefined,
            pacing: this.settings,
            backlog: () => this.socket?.bufferedAmount ?? 0,
            write: frame => this.roomFrame(frame),
            clock: this.clock,
            roundTrip: () => this.roundTrip,
        }, () => { void this.enqueue(() => this.subscribeAll()); }, handle => {
            const { effects } = this.reduce({ tag: 'Host', value: { tag: 'Unsubscribe', value: handle } });
            for (const { operation, request } of effects)
                if (request.tag === 'Send') {
                    void this.enqueue(() => this.send(request.value, this.phase.epoch, operation));
                }
        });
    }
    calls = (/**
     * @type {Set<QueuedCall>}
     */
    (new Set()));
    /**
     * @type {() => void}
     */
    readyResolve = (/**
     * @type {() => void}
     */
    ((/**
     * @type {unknown}
     */
    (undefined))));
    /**
     * @type {(error: unknown) => void}
     */
    readyReject = (/**
     * @type {(error: unknown) => void}
     */
    ((/**
     * @type {unknown}
     */
    (undefined))));
    /**
     * @type {Promise<void>}
     */
    ready;
    /**
     * @param {Options} options
     * @param {Installation} state
     * @param {Want[]} wants
     * @param {FindBinding} bindingFor
     * @param {readonly Leased[]} leased
     * @param {BoundSettings} settings
     * @param {KernelState} opened
     */
    constructor(options, state, wants, bindingFor, leased, settings, opened) {
        this.options = options;
        this.wants = wants;
        this.bindingFor = bindingFor;
        this.settings = settings;
        this.generation = state.generation;
        this.installationId = state.installation;
        this.recovery = new RecoveryDriver(options.storage, { installation: state.installation, generation: state.generation });
        this.caller = state.streams[leased[0][0]].caller;
        for (const [stream, lease, binding] of leased)
            this.addLeased(stream, state.streams[stream], lease, binding);
        this.clock = options.clock ?? defaultClock;
        this.keyed = new KeyedTime(this.clock);
        this.httpAuthority = new HttpAuthority(() => this.state, () => credential(this.phase), options.credential !== undefined, (cause, retried) => this.run({ tag: retried ? 'Unbound' : 'CredentialLost', cause }), work => this.enqueue(work));
        this.kernel = { ...opened, identity: { place: new TextEncoder().encode(options.url), history: intentBytes(state.installation) } };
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
        });
        if (options.onPublication)
            this.publications.observe(options.onPublication);
        this.ready = new Promise((resolve, reject) => { this.readyResolve = resolve; this.readyReject = reject; });
        void this.ready.catch(() => { });
    }
    /**
     * @param {string} stream
     * @param {StreamRecord} record
     * @param {Lease} lease
     * @param {Binding} [binding]
     * @returns {Lane}
     */
    addLeased(stream, record, lease, binding) {
        /**
         * @type {Lane}
         */
        const lane = { id: this.nextLane++, stream, record, lease, binding };
        this.lanes.set(lane.id, lane);
        this.streams.set(stream, lane);
        this.httpPending.add(lane);
        this.watchLease(lane, lease);
        return lane;
    }
    /**
     * @param {Lane} lane
     * @param {Lease} lease
     * @returns {void}
     */
    watchLease(lane, lease) {
        void lease.lost.then(() => this.enqueue(async () => {
            if (this.lanes.get(lane.id) === lane && lane.lease === lease && this.state !== 'Closed')
                await this.apply({ tag: 'LeaseLost', value: this.kernel.lease ?? 0n });
        }));
    }
    /**
     * @param {Options} options
     * @returns {Promise<Client>}
     */
    static async open(options) {
        if (options.kinds.length !== options.wants.length || options.wants.some((want, i) => (options.kinds[i] === 'transact') !== (want.recovery?.tag === 'Some')))
            throw new ClientError('InvalidBindings');
        if (Object.hasOwn(options, 'deadlineMs'))
            throw new RangeError('Unknown client option deadlineMs');
        const settings = resolveSettings(options.settings);
        const wants = options.wants.map(copyWant);
        /**
         * @type {Open}
         */
        const config = options.open ?? { required: [{ tag: options.crashDurable ? 'CrashDurable' : 'SessionMemory' }],
            hard: { bytes: 8388608n, work: 1048576n }, reserve: { bytes: 1024n, work: 256n } };
        const kernel = initialState({ wants: wants.length, hasCredentialSource: options.credential !== undefined }, ['SessionMemory', 'Live', ...(options.storage.durability === 'crash' ? [(/**
                 * @type {const}
                 */
                ('CrashDurable'))] : [])], wants);
        const bindingFor = indexBindings(kernel.findWant, options.kinds);
        const refusal = step(kernel, { tag: 'Host', value: { tag: 'Open', value: config } }).refusal;
        if (refusal.tag === 'Some')
            throw new ClientError(refusal.value.tag);
        const lock = await options.storage.lock('install', true);
        if (!lock)
            throw new ClientError('StorageUnavailable');
        /**
         * @type {Array<[string, Lease]>}
         */
        const leased = [];
        try {
            const { state, lanes, lost } = await loadLanes(options, bindingFor, leased);
            const client = new this(options, state, wants, bindingFor, lanes, settings, kernel);
            // The refusal check above ran the same pure step. This one is the session's first input.
            const opened = client.reduce({ tag: 'Host', value: { tag: 'Open', value: config } });
            await lock.release();
            // Calls a previous session left in flight without a stored key end here, in the session stream.
            // A reset installation lost every stored key, so its unknown work has no intent to name.
            for (const intent of lost)
                client.publications.record({ fate: { intent: intent ?? (client.intentPrefix | ++client.nextIntent),
                        outcome: { tag: 'LocallyUnknown' } } });
            for (const lane of client.lanes.values()) {
                const pending = lane.record.pending;
                if (!pending)
                    continue;
                client.reduce({ tag: 'Restore', intent: { intent: intentBytes(pending.intent), order: pending.order, entry: pending.want,
                        arguments: pending.args, phase: { tag: 'Persisted', value: pending.p } } });
            }
            await client.effects(opened.state.phase, opened.actions);
            client.removeBrowserWake = listenForBrowserWake(() => {
                if (client.phase.tag === 'Backoff')
                    client.post({ tag: 'BackoffElapsed', epoch: client.phase.epoch });
            });
            return client;
        }
        catch (error) {
            for (const [, lease] of leased)
                await lease.release();
            await lock.release();
            throw error;
        }
    }
    /**
     * @returns {Promise<void>}
     */
    whenReady() { return this.ready; }
    // The session's round trip; undefined until its first Pong. A new session starts a new estimate.
    /**
     * @returns {RoundTrip | undefined}
     */
    get roundTrip() { return this.probe?.estimate; }
    /**
     * @param {() => Promise<void>} fn
     * @returns {Promise<void>}
     */
    enqueue(fn) {
        this.inbox.seal();
        const next = this.work.then(fn);
        this.work = next.catch(error => error instanceof ClientError ? undefined : this.unavailable(error));
        return next;
    }
    /**
     * @param {State} state
     * @returns {void}
     */
    setState(state) {
        this.state = state;
        this.httpAuthority.stateChanged(state);
        if (state !== 'CredentialNeeded' && !credentialUsable(state)) {
            for (const call of this.calls)
                this.publications.reject(call, connectionError(this.phase, state));
            this.calls.clear();
        }
        for (const listen of [...this.stateListeners])
            eventCallback(() => listen(state, this.closeCode));
    }
    /** Reports each later change of `state`, with the close code that caused it when there is one. */
    /**
     * @param {(state: State, lastCloseCode?: number) => void} listener
     * @returns {() => void}
     */
    observeState(listener) {
        this.stateListeners.add(listener);
        return () => this.stateListeners.delete(listener);
    }
    /**
     * @param {unknown} error
     * @returns {Promise<void>}
     */
    async unavailable(error) {
        if (this.phase.tag === 'Closed')
            return;
        await this.run({ tag: 'Stop', state: 'StorageUnavailable', cause: error });
    }
    /**
     * @template T
     * @param {(state: Installation) => Promise<T>} fn
     * @returns {Promise<T | undefined>}
     */
    async installation(fn) {
        return this.installationLock(async () => {
            const state = await this.recovery.current([...this.lanes.values()].map(lane => lane.stream), this.caller);
            if (!state) {
                await this.run({ tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown' });
                return;
            }
            return fn(state);
        });
    }
    /**
     * @template T
     * @param {() => Promise<T>} fn
     * @returns {Promise<T>}
     */
    async installationLock(fn) {
        const lock = await this.recovery.acquire(true);
        if (!lock) {
            const error = new ClientError('StorageUnavailable');
            await this.unavailable(error);
            throw error;
        }
        try {
            return await fn();
        }
        finally {
            await lock.release();
        }
    }
    /** Every kernel input passes through here. The Tap build overrides it; this build has no other seam. */
    /**
     * @param {KernelEvent} input
     * @returns {Transition}
     */
    reduce(input) {
        const result = step(this.kernel, input);
        this.kernel = result.state;
        return result;
    }
    /**
     * @param {KernelEvent} input
     * @returns {Promise<void>}
     */
    apply(input) {
        const { state, actions } = this.reduce(input);
        return this.effects(state.phase, actions);
    }
    /**
     * @param {Event} event
     * @returns {Promise<void>}
     */
    run(event) {
        return this.apply({ tag: 'Phase', event });
    }
    /**
     * @param {DriverRequest} request
     * @returns {StepEffect}
     */
    effect(request) {
        const { effects: [effect] } = this.reduce({ tag: 'Request', request });
        return effect;
    }
    /**
     * @param {DriverRequest} request
     * @returns {bigint}
     */
    request(request) { return this.effect(request).operation; }
    /**
     * @param {Installation} state
     * @returns {Promise<void>}
     */
    async writeStorage(state) {
        await this.recovery.commit({ state, lease: this.kernel.lease ?? 0n,
            streams: this.recovery.streams(this.lanes.values(), state.streams, this.caller),
            issue: request => this.effect(request), complete: (id, value) => this.complete(id, value) });
    }
    /**
     * @param {StreamEdits} patch
     * @returns {Promise<boolean>}
     */
    async patchStorage(patch) {
        const committed = await this.recovery.patch(patch);
        if (!committed)
            await this.run({ tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown' });
        return committed;
    }
    /**
     * @param {bigint} operation
     * @param {DriverCompletion} completion
     * @returns {Promise<void>}
     */
    complete(operation, completion) {
        return this.apply({ tag: 'Completed', values: [operation, completion] });
    }
    /**
     * @param {number} ms
     * @param {() => void} expired
     * @returns {unknown}
     */
    arm(ms, expired) {
        const read = this.request({ tag: 'Clock' });
        const now = BigInt(Math.max(0, Math.floor(this.clock.now())));
        this.reduce({ tag: 'Completed', values: [read, { tag: 'Time', value: now }] });
        const operation = this.request({ tag: 'WaitUntil', value: now + BigInt(Math.ceil(ms)) });
        return this.clock.set(() => {
            if (this.reduce({ tag: 'Completed', values: [operation, { tag: 'Done' }] }).completed)
                expired();
        }, ms);
    }
    /**
     * @param {Event} event
     * @returns {void}
     */
    post(event) {
        void this.enqueue(() => this.run(event)).catch(() => { });
    }
    /**
     * @param {Phase} scope
     * @param {readonly SessionAction[]} actions
     * @returns {Promise<void>}
     */
    async effects(scope, actions) {
        const { epoch } = scope;
        for (const action of actions) {
            if (!current(this.phase, scope))
                return;
            switch (action.tag) {
                case 'State':
                    this.setState(action.state);
                    break;
                case 'CancelTimers':
                    for (const timer of [this.timer, this.stableTimer, ...[...this.lanes.values()].map(lane => lane.retry)])
                        if (timer !== undefined)
                            this.clock.clear(timer);
                    this.timer = this.stableTimer = undefined;
                    for (const lane of this.lanes.values())
                        lane.retry = undefined;
                    break;
                case 'ClearSubscriptions':
                    this.publications.invalidate();
                    break;
                case 'CloseSocket': {
                    const socket = this.socket;
                    this.socket = undefined;
                    this.probe?.stop();
                    this.window = undefined;
                    this.absent.clear();
                    this.nextLocal = 0n;
                    for (const [id] of this.local)
                        this.finishLocal(id, { tag: 'LocallyUnknown' });
                    for (const lane of this.lanes.values()) {
                        lane.abort?.abort();
                        lane.abort = undefined;
                    }
                    socket?.close();
                    void this.complete((/**
                     * @type {StepEffect}
                     */
                    (action.effect)).operation, { tag: 'Done' });
                    break;
                }
                case 'OpenSocket':
                    this.openSocket((/**
                     * @type {StepEffect}
                     */
                    (action.effect)).operation, epoch);
                    break;
                case 'SendHello': {
                    const { request, operation } = (/**
                     * @type {StepEffect}
                     */
                    (action.effect));
                    if (request.tag !== 'Send' || request.value.tag !== 'Hello')
                        break;
                    this.helloWant = request.value.values[2];
                    await this.installation(async () => this.writeFrame(request.value, epoch, operation));
                    break;
                }
                case 'RefreshCredential': {
                    const operation = (/**
                     * @type {StepEffect}
                     */
                    (action.effect)).operation;
                    const complete = (/**
                     * @param {Uint8Array} [bytes]
                     */
                    (bytes) => this.enqueue(() => this.complete(operation, { tag: 'Credential', value: bytes ? { tag: 'Some', value: bytes } : { tag: 'None' } })));
                    void Promise.resolve().then((/**
                     * @type {() => Promise<Uint8Array | undefined>}
                     */
                    (this.options.credential))).then(complete, () => complete()).catch(() => { });
                    break;
                }
                case 'RecordLoss':
                    this.closeCode = action.closeCode;
                    void this.enqueue(async () => {
                        if (!current(this.phase, scope))
                            return;
                        await this.noteLost([...this.lanes.values()]);
                        await this.run({ tag: 'LossRecorded', epoch });
                    }).catch(() => { });
                    break;
                case 'Begin':
                    this.post({ tag: 'Begin', epoch });
                    break;
                case 'ResetReady':
                    this.ready = new Promise((resolve, reject) => { this.readyResolve = resolve; this.readyReject = reject; });
                    void this.ready.catch(() => { });
                    break;
                case 'ArmBackoff':
                    this.timer = this.arm(this.clock.random() * action.maxMs, () => this.post({ tag: 'BackoffElapsed', epoch }));
                    break;
                case 'ArmRetry': {
                    const lane = this.lanes.get(action.lane);
                    if (!lane)
                        break;
                    if (lane.retry !== undefined)
                        this.clock.clear(lane.retry);
                    lane.retry = this.arm(this.clock.random() * action.maxMs, () => this.post({ tag: 'RetryElapsed', epoch, lane: lane.id }));
                    break;
                }
                case 'BindWelcome':
                    await this.bindWelcome(action.frame, epoch, (/**
                     * @type {StepEffect}
                     */
                    (action.effect)).operation);
                    break;
                case 'ReadWelcomeClock':
                    await this.complete(action.effect.operation, { tag: 'Time', value: BigInt(Math.floor(this.clock.now())) });
                    break;
                case 'Credit':
                    if (this.window?.apply(...action.frame.values))
                        this.schedulePump();
                    break;
                case 'WindowRefused':
                    await this.refuseWindow(...action.frame.values);
                    break;
                case 'Placed':
                    if (action.entry.tag === 'Gone')
                        this.absent.add(action.index);
                    break;
                case 'BecomeReady':
                    this.stableTimer = this.arm(Math.max(0, stableMs - (this.clock.now() - action.welcomedAt)), () => this.post({ tag: 'StableElapsed', epoch, at: this.clock.now() }));
                    this.probe?.start();
                    await this.startSession(epoch);
                    break;
                case 'Update':
                    await this.publications.receive(action.frame, epoch);
                    break;
                // A lane freed its unit inside a storage step; the queue moves once that step is done.
                case 'SendPending':
                    this.schedulePump();
                    break;
                case 'ContinueFrame':
                    this.subscriptions.flushRooms();
                    this.schedulePump();
                    break;
                case 'RejectReady':
                    this.publications.end(scope);
                    this.readyReject(connectionError(this.phase, action.code));
                    break;
                case 'RejectCalls':
                    for (const lane of this.lanes.values())
                        rejectLaneCall(lane, connectionError(this.phase, action.code));
                    break;
                case 'Finish':
                    for (const lane of this.lanes.values())
                        if (lane.record.pending)
                            this.finish(lane, { tag: action.outcome });
                    break;
            }
        }
    }
    /**
     * @param {bigint} attempt
     * @param {number} epoch
     * @returns {void}
     */
    openSocket(attempt, epoch) {
        /**
         * @type {Socket}
         */
        let socket;
        try {
            socket = (this.options.socket ?? ((url, protocol) => (/**
             * @type {Socket}
             */
            ((/**
             * @type {unknown}
             */
            (new WebSocket(url, protocol)))))))(this.options.url, subprotocol);
        }
        catch {
            void this.apply({ tag: 'Lost', values: [attempt, 1006] });
            return;
        }
        this.socket = socket;
        socket.binaryType = 'arraybuffer';
        socket.onopen = () => {
            void this.enqueue(() => {
                if (current(this.phase, { epoch }))
                    this.reduce({ tag: 'Demand', value: this.callDemand() });
                return this.complete(attempt, { tag: 'Done' });
            });
        };
        const { hard, reserve } = (/**
         * @type {Open}
         */
        (this.kernel.open));
        const receive = this.inbox.receiver(epoch, this.options.frame ?? protocolFrame, hard.bytes - reserve.bytes, {
            schedule: drain => { void this.enqueue(drain).catch(() => { }); },
            capacity: bytes => { void this.enqueue(() => this.publications.rawCapacity(bytes, epoch)).catch(() => { }); },
            frame: frame => this.apply({ tag: 'Received', values: [attempt, frame] }),
            invalid: () => this.incompatible(1007, epoch),
            settle: frames => this.publications.receiveAdjacent(frames, epoch),
        });
        const probe = this.probe = new LinkProbe(this.clock, this.options.frame ?? protocolFrame, bytes => socket.send(bytes));
        socket.onmessage = event => { if (current(this.phase, { epoch }) && !probe.receive(event.data))
            receive(event); };
        socket.onclose = ({ code }) => {
            probe.stop();
            void this.enqueue(() => this.apply({ tag: 'Lost', values: [attempt, code] }));
        };
        // The Close event distinguishes a peer Close from browser status 1006.
        socket.onerror = () => { };
    }
    /**
     * @param {number} code
     * @returns {Promise<void>}
     */
    incompatible(code, epoch = this.phase.epoch) {
        return this.run({ tag: 'Incompatible', code, epoch });
    }
    /**
     * @returns {void}
     */
    reconnect() {
        if (!canReconnect(this.phase))
            throw connectionError(this.phase, this.state);
        void this.apply({ tag: 'Host', value: { tag: 'Reconnect' } });
    }
    /**
     * @param {Extract<Frame, {tag: 'Welcome'}>} frame
     * @param {number} epoch
     * @param {bigint} acquire
     * @returns {Promise<void>}
     */
    async bindWelcome(frame, epoch, acquire) {
        const [caller, wireEpoch, grant, frameMax, , , , , now, retention] = frame.values;
        if (!validCaller(caller) || !u64(wireEpoch) || !Number.isInteger(frameMax) || frameMax < callHeader ||
            !u64(now) || !u64(retention)) {
            await this.incompatible(1007, epoch);
            return;
        }
        const previous = this.caller;
        if (previous && !sameCaller(previous, caller) && (previous.issuer !== 1 || caller.issuer !== 1)) {
            await this.fence('LocallyUnknown', undefined, epoch);
            return;
        }
        if (!sameCaller(previous, caller)) {
            await this.installation(async (state) => {
                if (!current(this.phase, { epoch }))
                    return;
                const lanes = [...this.lanes.values()];
                if (previous) {
                    this.publications.emit({ tag: 'Gap', handles: [], events: [], fates: [], scopeChanged: true });
                    // The new Caller owns none of these streams: retire them all and go on with one fresh stream.
                    for (const { stream } of lanes)
                        state.streams[stream] = { ...state.streams[stream], retired: true };
                    const [first, ...rest] = lanes, record = emptyStream(caller);
                    await this.moveStream(first, state, 'pending-' + hex(randomGeneration(), 32), record, true);
                    // Publish the committed stream even if the transport went away during the write.
                    for (const lane of lanes)
                        if (lane.record.pending)
                            this.finish(lane, { tag: 'LocallyUnknown' });
                    for (const lane of rest)
                        await this.dropLane(lane);
                    this.httpPending.replace(first, record);
                }
                else {
                    for (const lane of lanes)
                        state.streams[lane.stream] = { ...lane.record, caller };
                    await this.writeStorage(state);
                    for (const lane of lanes)
                        this.httpPending.replace(lane, state.streams[lane.stream]);
                }
                this.caller = caller;
            });
        }
        if (!current(this.phase, { epoch }))
            return;
        this.keyed.sample(now, retention);
        this.window = new SendWindow(wireEpoch, grant, frameMax, this.helloWant);
        await this.complete(acquire, { tag: 'Acquired', values: [acquire, {
                    generation: acquire, streams: this.recovery.streams(this.lanes.values(), Object.fromEntries([...this.lanes.values()].map(lane => [lane.stream, lane.record])), this.caller),
                }] });
    }
    /**
     * @param {'arguments'} [access]
     * @returns {(PendingIntent | Omit<PendingIntent, 'arguments'>)[]}
     */
    pending(access) {
        return this.state === 'Ready' ? pendingIntents(this.kernel, access === 'arguments') : [];
    }
    /**
     * @param {(unit: Publication) => void} listener
     * @returns {() => void}
     */
    observe(listener) {
        return this.publications.observe(listener);
    }
    /**
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async startSession(epoch) {
        for (const lane of [...this.lanes.values()]) {
            // A recovered call whose entry the loaded bindings no longer name has no known kind, so
            // neither its re-send nor its position can be decided: report it unknown and retire its stream.
            const pending = lane.record.pending;
            if (pending && !pending.http && !lane.binding)
                await this.retire(lane, 'LocallyUnknown');
            else if (pending && lane.binding && this.absent.has(lane.binding.slot))
                await this.completeCalls([{ lane, outcome: gone, advance: false, retire: true }]);
            else if (lane.remintOnWelcome) {
                lane.remintOnWelcome = false;
                await this.remint(lane, this.keyed.at);
            }
        }
        await this.pump();
        await this.subscribeAll();
        if (current(this.phase, { epoch }))
            this.readyResolve();
    }
    /**
     * @template R
     * @param {Want} want
     * @param {Uint8Array} args
     * @param {(bytes: Uint8Array) => R} decode
     * @param {CallOptions} [options]
     * @returns {PendingCall<Outcome<R>>}
     */
    call(want, args, decode, options) {
        /**
         * @type {{bytes: Uint8Array; value: R} | undefined}
         */
        let decoded;
        const work = this.queueCall(want, args, options, undefined, bytes => {
            decoded = { bytes, value: decode(bytes) };
        });
        const domainError = () => {
            const value = decoded?.value;
            return value !== null && typeof value === 'object' && 'tag' in value && value.tag === 'Error';
        };
        return Object.assign(work.then((/**
         * @returns {Outcome<R>}
         */
        (outcome) => outcome.tag === 'Returned'
            ? { tag: 'Returned', value: decoded?.bytes === outcome.value ? decoded.value : decode(outcome.value) } : outcome)), { intent: work.intent, domainError });
    }
    /** @internal Used by generated Subscribe bindings. */
    /**
     * @param {Parameters<typeof subscribeHttp> extends [unknown, ...infer Rest] ? Rest : never} args
     */
    httpSubscribe(...args) {
        return subscribeHttp(this, ...args);
    }
    /** @internal Used by generated Subscribe bindings to share session recovery. */
    /**
     * @param {AbortSignal} signal
     */
    httpSubscribeCredential(signal) { return this.httpAuthority.credential(signal); }
    /**
     * @param {Want} want
     * @param {HttpRequest} request
     * @returns {Promise<Outcome<HttpReply>> & {readonly intent?: bigint}}
     */
    callHttp(want, request) {
        if (!this.options.http || !validHttpRequest(request))
            return Promise.reject(new ClientError('InvalidHttpRequest'));
        const work = this.queueCall(want, new Uint8Array(), undefined, { ...request });
        return Object.assign(work.then((/**
         * @returns {Outcome<HttpReply>}
         */
        (outcome) => outcome.tag === 'Returned'
            ? { tag: 'Returned', value: (/**
                 * @type {HttpReply}
                 */
                (JSON.parse(new TextDecoder().decode(outcome.value)))) } : outcome)), { intent: work.intent });
    }
    /**
     * @param {Want} want
     * @param {Uint8Array} args
     * @param {CallOptions} [options]
     * @param {HttpRequest} [http]
     * @param {(bytes: Uint8Array) => unknown} [validate]
     * @returns {PendingCall<Outcome<Uint8Array>>}
     */
    queueCall(want, args, options, http, validate) {
        const { signal } = options ?? {};
        const intent = this.intentPrefix | ++this.nextIntent;
        if (signal?.aborted)
            return Object.assign(Promise.reject(signal.reason), { intent });
        if (!credentialUsable(this.state))
            return Object.assign(Promise.reject(connectionError(this.phase, this.state)), { intent });
        const binding = http ? undefined : this.bindingFor(want);
        if (!http && !binding)
            return Object.assign(Promise.reject(new ClientError('UnknownWant')), { intent });
        const deadlineMs = options?.deadlineMs ?? (this.state === 'Ready' ? undefined : this.settings.deadlineMs);
        if (deadlineMs !== undefined && (!Number.isSafeInteger(deadlineMs) || deadlineMs < 0 || deadlineMs > 4294967295))
            return Object.assign(Promise.reject(new ClientError('InvalidDeadline')), { intent });
        const copied = binding ? this.wants[binding.slot] : copyWant(want), arg = new Uint8Array(args);
        const host = this.reduce({ tag: 'Host', value: { tag: 'Call',
                values: [intentBytes(intent), copied, arg, deadlineMs ?? this.settings.deadlineMs] } });
        if (host.refusal.tag === 'Some') {
            const code = host.refusal.value.tag === 'Capacity' ? 'CallQueueFull' : host.refusal.value.tag;
            return Object.assign(Promise.reject(new ClientError(code)), { intent });
        }
        const [call, answer] = queueWaiter(this.clock, { want: copied, args: arg, binding, http, intent, order: host.state.order, validate }, signal, deadlineMs, (call, why) => { void this.enqueue(() => this.drop(call, why)).catch(() => { }); });
        this.inbox.seal();
        this.calls.add(call);
        this.schedulePump();
        return answer;
    }
    // Ends one call by its own deadline (no `error`) or its signal; other calls and lanes go on.
    // A key nothing was stored under is dropped, so the call is refused and its position stays
    // free. Otherwise the lane keeps recovering under its key and its Fate arrives in the session stream.
    /**
     * @param {Waiter} call
     * @param {{error?: unknown}} why
     * @returns {Promise<void>}
     */
    async drop(call, why, locked = false) {
        const end = (/**
         * @param {Outcome<Uint8Array>} outcome
         */
        (outcome, settled = true) => {
            if (settled)
                this.publications.record({ fate: { intent: call.intent, outcome } });
            if ('error' in why)
                call.reject(why.error);
            else
                call.resolve(outcome);
        });
        if (this.calls.delete((/**
         * @type {QueuedCall}
         */
        (call)))) {
            end(deadlineRefused);
            return;
        }
        for (const [id, pending] of this.local)
            if (pending === call) {
                this.finishLocal(id, { tag: 'LocallyUnknown' });
                return;
            }
        const lane = [...this.lanes.values()].find(lane => lane.call === call);
        if (!lane)
            return;
        const owed = laneOwed(this.phase, lane.id);
        const pending = lane.record.pending;
        if (!owed && pending && !pending.inflight && pending.untouched) {
            await this.edit(lane, record => { delete record.pending; }, locked);
            if (lane.call !== call)
                return;
            lane.call = undefined;
            lane.binding = undefined;
            await this.run({ tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id });
            end(deadlineRefused);
        }
        else {
            lane.call = undefined;
            end({ tag: 'LocallyUnknown' }, false);
        }
    }
    callDemand = () => callDemand(this.lanes.values(), this.local.values(), this.calls);
    /**
     * @param {bigint} wireEpoch
     * @param {number} head
     * @param {number} max
     * @returns {Promise<void>}
     */
    async refuseWindow(wireEpoch, head, max) {
        if (wireEpoch !== this.window?.epoch || this.callDemand().head_bytes !== head)
            return;
        this.window.refused();
        const oldest = [...this.lanes.values()].find(lane => lane.record.pending &&
            !lane.record.pending.http && !lane.record.pending.inflight);
        if (oldest) {
            // Recovery may refer to work sent on a previous connection.
            await this.retire(oldest, 'LocallyUnknown');
        }
        else {
            const call = [...this.calls].find(call => !call.http);
            if (call && this.calls.delete(call))
                call.reject(new WindowRefused(head, max));
        }
        this.schedulePump();
    }
    /**
     * @returns {Promise<void>}
     */
    async pump() {
        if (this.phase.tag !== 'Ready' || !this.window)
            return;
        const { epoch } = this.phase, window = this.window;
        for (const call of this.calls) {
            if (call.deadlineAt !== undefined && expired(call, this.clock.now())) {
                await this.drop(call, {});
            }
            else if (call.binding && this.absent.has(call.binding.slot)) {
                this.calls.delete(call);
                this.publications.record({ fate: { intent: call.intent, outcome: gone }, call });
            }
            else if (call.http) {
                const recovered = this.httpPending.find(call.want, call.http);
                if (!recovered)
                    continue;
                this.calls.delete(call);
                if (recovered.call)
                    this.publications.reject(call, new ClientError('AlreadySending'));
                else {
                    recovered.call = call;
                    recovered.connectDenied = false;
                }
            }
        }
        for (const lane of this.lanes.values()) {
            if (lane.call?.deadlineAt !== undefined && expired(lane.call, this.clock.now()))
                await this.drop(lane.call, {});
        }
        if (!current(this.phase, { epoch }) || this.phase.tag !== 'Ready')
            return;
        const { ready, count, bytes } = takeRecovery(this.lanes.values(), window, this.phase);
        const { stored: take, local } = takeCalls(this.calls, window, count, bytes);
        if (take.length || ready.length) {
            const free = [...this.lanes.values()].filter(lane => !lane.record.pending && !lane.call).slice(0, take.length);
            const now = this.keyed.now(), age = this.keyed.retention / 2n - futureSlackMs - BigInt(this.settings.deadlineMs) - 1n;
            const refresh = (/**
             * @param {Lane} lane
             */
            (lane) => needsRemint(lane.record, this.installationId, now, age));
            const needsDirectory = free.length < take.length || free.some(lane => !lane.record.id || refresh(lane)) || ready.some(refresh);
            const send = (/**
             * @param {Installation} [state]
             */
            async (state) => {
                if (take.length > 0) {
                    const dispatched = await this.dispatch(take, free, state);
                    if (!dispatched)
                        return;
                    ready.push(...dispatched);
                }
                if (current(this.phase, { epoch }))
                    await this.prepareLanes(ready, local, epoch, now, refresh, state);
            });
            if (needsDirectory)
                await this.installation(send);
            else
                await this.installationLock(send);
        }
        else if (local.length > 0) {
            this.sendCallFrame(epoch, [], local);
        }
        if (!current(this.phase, { epoch }))
            return;
        // Spend existing credit first, then report the remaining demand and return excess.
        const update = window.request(this.callDemand());
        if (update)
            this.writeFrame(update, epoch);
    }
    /**
     * @returns {void}
     */
    schedulePump() {
        if (this.pumpQueued)
            return;
        this.pumpQueued = true;
        afterTurn(() => {
            void this.enqueue(() => { this.pumpQueued = false; return this.pump(); }).catch(() => { });
        });
    }
    /**
     * @param {readonly QueuedCall[]} take
     * @param {readonly Lane[]} free
     * @param {Installation} [state]
     * @returns {Promise<Lane[] | undefined>}
     */
    async dispatch(take, free, state) {
        if (this.phase.tag !== 'Ready')
            return;
        for (const call of take)
            this.calls.delete(call);
        this.reduce({ tag: 'IntentPhases', updates: take.map(({ intent }) => ({ intent, phase: { tag: 'Preparing' } })) });
        /**
         * @type {Array<{lane: Lane; stream: string; lease: Lease}>}
         */
        const claimed = [];
        try {
            /**
             * @type {Lane[]}
             */
            const used = [];
            /**
             * @type {Record<string, StreamRecord>}
             */
            const edits = {};
            for (const [index, call] of take.entries()) {
                const lane = free[index] ?? await this.addLane((/**
                 * @type {Installation}
                 */
                (state)));
                const before = state?.streams[lane.stream] ?? lane.record;
                if (before.id === undefined) {
                    const id = mintStream(this.keyed.now()), stream = streamHex(id);
                    const record = { ...before, id, minter: this.installationId };
                    record.pending = pendingFor(record, call, this.installationId);
                    claimed.push({ lane, stream, lease: await claimStream(this.options.storage, (/**
                         * @type {Installation}
                         */
                        (state)), lane.stream, stream, record, false) });
                }
                else
                    edits[lane.stream] = { ...before, pending: pendingFor(before, call, this.installationId) };
                used.push(lane);
            }
            if (state) {
                Object.assign(state.streams, edits);
                await this.writeStorage(state);
            }
            else if (!await this.patchStorage(edits)) {
                for (const call of take)
                    this.publications.reject(call, new ClientError('Fenced'));
                return;
            }
            for (const { lane, stream, lease } of claimed.splice(0))
                await this.swapLease(lane, stream, lease);
            for (const [index, lane] of used.entries()) {
                const call = take[index];
                lane.call = call;
                lane.binding = call.binding;
                this.httpPending.replace(lane, (state?.streams ?? edits)[lane.stream]);
            }
            this.reduce({ tag: 'IntentPhases', updates: used.map(({ record: { pending } }) => ({ intent: (/**
                     * @type {import("./persistence.js").Pending}
                     */
                    (pending)).intent, phase: { tag: 'Persisted', value: (/**
                         * @type {import("./persistence.js").Pending}
                         */
                        (pending)).p } })) });
            return used;
        }
        catch (error) {
            for (const { lease } of claimed)
                await lease.release();
            for (const call of take) {
                call.reject(error);
            }
            throw error;
        }
    }
    /**
     * @param {Installation} state
     * @returns {Promise<Lane>}
     */
    async addLane(state) {
        const [stream, lease] = await leaseIdleStream(this.options.storage, state, this.caller, this.streams);
        return this.addLeased(stream, state.streams[stream], lease);
    }
    /**
     * @param {readonly Lane[]} lanes
     * @param {readonly QueuedCall[]} local
     * @param {number} epoch
     * @param {bigint} now
     * @param {(lane: Lane) => boolean} refresh
     * @param {Installation} [state]
     * @returns {Promise<void>}
     */
    async prepareLanes(lanes, local, epoch, now, refresh, state) {
        const wire = this.settings.deadlineMs;
        /**
         * @type {Record<string, StreamRecord>}
         */
        const edits = {};
        /**
         * @type {Lane[]}
         */
        const prepared = [];
        for (const lane of lanes) {
            if (lane.call?.deadlineAt !== undefined && expired(lane.call, this.clock.now())) {
                await this.drop(lane.call, {}, true);
                if (state)
                    state.streams[lane.stream] = lane.record;
            }
            if (!current(this.phase, { epoch }))
                return;
            if (!lane.record.pending)
                continue;
            await this.run({ tag: 'PrepareCall', epoch, lane: lane.id });
            let record = lane.record;
            if (state && refresh(lane)) {
                const id = mintStream(now);
                record = { ...record, id, next: 0n, pending: { ...(/**
                         * @type {import("./persistence.js").Pending}
                         */
                        (record.pending)), p: 0n } };
                await this.moveStream(lane, state, streamHex(id), record);
            }
            const pending = (/**
             * @type {import("./persistence.js").Pending}
             */
            (record.pending));
            const slot = pending.http ? pending.slot : (/**
             * @type {Binding}
             */
            (lane.binding)).slot;
            edits[lane.stream] = { ...record, sent: true,
                pending: { ...pending, slot, inflight: true, untouched: pending.untouched && !pending.inflight } };
            prepared.push(lane);
        }
        if (prepared.length > 0 && !await this.patchStorage(edits))
            return;
        /**
         * @type {CallItem[]}
         */
        const calls = [];
        /**
         * @type {Array<{intent: bigint; phase: IntentPhase}>}
         */
        const updates = [];
        for (const lane of prepared) {
            const record = edits[lane.stream], pending = (/**
             * @type {import("./persistence.js").Pending}
             */
            (record.pending)), id = (/**
             * @type {StreamId}
             */
            (record.id));
            this.httpPending.replace(lane, record);
            updates.push({ intent: pending.intent, phase: { tag: 'Sent', value: pending.p } });
            const delivery = pending.http ? (/**
             * @type {const}
             */
            ({ tag: 'Http', p: pending.p })) : (/**
             * @type {const}
             */
            ({ tag: 'WebSocket' }));
            // Each send carries its own call's remaining time, so the place refuses or abandons it alone.
            const left = lane.call?.deadlineAt === undefined ? wire : Math.ceil(lane.call.deadlineAt - this.clock.now());
            await this.run({ tag: 'SendCall', epoch, lane: lane.id, delivery });
            if (!current(this.phase, { epoch }))
                continue;
            if (pending.http)
                this.startHttp(lane, pending.http, id, pending.p, (/**
                 * @type {Caller}
                 */
                (record.caller)), epoch);
            else
                calls.push({ stream: id, p: pending.p, slot: pending.slot,
                    deadline_ms: Math.max(1, Math.min(wire, left)), arg: pending.args });
        }
        this.sendCallFrame(epoch, calls, local, updates);
    }
    /**
     * @param {number} epoch
     * @param {CallItem[]} calls
     * @param {readonly QueuedCall[]} waiting
     * @param {Array<{intent: bigint; phase: IntentPhase}>} [updates]
     * @returns {void}
     */
    sendCallFrame(epoch, calls, waiting, updates = []) {
        if (!current(this.phase, { epoch }) || !this.window)
            return;
        /**
         * @type {LocalItem[]}
         */
        const local = [];
        const defaultDeadline = this.settings.deadlineMs;
        for (const call of waiting) {
            if (!this.calls.delete(call))
                continue;
            const remaining = call.deadlineAt === undefined ? defaultDeadline : Math.ceil(call.deadlineAt - this.clock.now());
            if (remaining <= 0) {
                this.publications.record({ call, fate: { intent: call.intent, outcome: deadlineRefused } });
                continue;
            }
            if (this.nextLocal === maxU64) {
                this.publications.reject(call, new ClientError('CallIdExhausted'));
                continue;
            }
            const id = ++this.nextLocal;
            this.local.set(id, call);
            updates.push({ intent: call.intent, phase: { tag: 'Sent', value: 0n } });
            local.push({ id, slot: (/**
                 * @type {Binding}
                 */
                (call.binding)).slot, deadline_ms: Math.min(defaultDeadline, remaining), arg: call.args });
        }
        if (updates.length)
            this.reduce({ tag: 'IntentPhases', updates });
        const frame = buildCallFrame(this.window, calls, local);
        if (frame)
            this.writeFrame(frame, epoch);
    }
    /**
     * @param {Lane} lane
     * @param {HttpRequest} request
     * @param {StreamId} id
     * @param {bigint} p
     * @param {Caller} caller
     * @param {number} epoch
     * @returns {void}
     */
    startHttp(lane, request, id, p, caller, epoch) {
        const abort = new AbortController();
        lane.abort = abort;
        const complete = (/**
         * @param {HttpAttempt} [reply]
         */
        (reply) => {
            void this.enqueue(async () => {
                if (!current(this.phase, { epoch }) || !ownsHttp(this.phase, lane.id, p))
                    return;
                lane.abort = undefined;
                if (reply)
                    await this.httpOutcome(lane, p, reply, epoch);
                else
                    await this.retryPending(lane, false, epoch);
            });
        });
        void sendHttp((/**
         * @type {import("./delivery.js").HttpOptions}
         */
        (this.options.http)), credential(this.phase), request, id, p, caller, abort.signal).then(complete, () => complete());
    }
    /**
     * @param {Lane} lane
     * @param {(record: StreamRecord) => void} fn
     * @returns {Promise<boolean>}
     */
    edit(lane, fn, locked = false) {
        const write = async () => {
            const record = { ...lane.record };
            fn(record);
            if (!await this.patchStorage({ [lane.stream]: record }))
                return false;
            this.httpPending.replace(lane, record);
            return true;
        };
        return locked ? write() : this.installationLock(write);
    }
    /**
     * @param {Lane} lane
     * @param {Installation} state
     * @param {string} stream
     * @param {StreamRecord} record
     * @returns {Promise<void>}
     */
    async moveStream(lane, state, stream, record, keepOld = false) {
        await this.swapLease(lane, stream, await replaceStream(this.options.storage, state, lane.stream, stream, record, keepOld));
    }
    /**
     * @param {Lane} lane
     * @param {string} stream
     * @param {Lease} lease
     * @returns {Promise<void>}
     */
    async swapLease(lane, stream, lease) {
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
    /**
     * @param {readonly Lane[]} lanes
     * @returns {Promise<void>}
     */
    async noteLost(lanes) {
        const lost = lanes.filter(lane => lane.record.pending?.inflight);
        if (lost.length === 0)
            return;
        await this.installationLock(async () => {
            /**
             * @type {Lane[]}
             */
            const granted = [];
            /**
             * @type {Record<string, StreamRecord>}
             */
            const edits = {};
            for (const lane of lost) {
                const record = { ...lane.record };
                if (lane.binding?.kind === 'granted') {
                    granted.push(lane);
                    delete record.pending;
                }
                else
                    record.pending = { ...(/**
                         * @type {import("./persistence.js").Pending}
                         */
                        (record.pending)), inflight: false, untouched: false };
                edits[lane.stream] = record;
            }
            if (!await this.patchStorage(edits))
                return;
            for (const lane of lost)
                this.httpPending.replace(lane, edits[lane.stream]);
            for (const lane of granted)
                this.finish(lane, { tag: 'LocallyUnknown' });
        });
    }
    /**
     * @param {Lane} lane
     * @param {bigint} at
     * @returns {Promise<void>}
     */
    async remint(lane, at) {
        await this.installation(async (state) => {
            const old = state.streams[lane.stream], pending = old.pending;
            if (!pending?.untouched || pending.remintsLeft !== 1 || old.minter !== state.installation)
                return;
            const id = mintStream(at);
            /**
             * @type {StreamRecord}
             */
            const record = {
                ...emptyStream(old.caller), id, minter: state.installation,
                pending: { ...pending, p: 0n, inflight: false, remintsLeft: 0 },
            };
            await this.moveStream(lane, state, streamHex(id), record);
            this.httpPending.replace(lane, record);
            await this.run({ tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id });
        });
    }
    /**
     * @param {Lane} lane
     * @param {bigint} p
     * @param {HttpAttempt} attempt
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async httpOutcome(lane, p, attempt, epoch) {
        const pending = lane.record.pending;
        if (pending?.p !== p || !pending.http || !pending.inflight)
            return;
        const { refusal, at, retention, ...reply } = attempt;
        if (at !== undefined)
            this.keyed.sample(at, retention);
        const verdict = httpVerdict(reply, refusal);
        switch (verdict.tag) {
            case 'CredentialLost':
                // Nothing was recorded, so the call stays pending, not in flight, for the same Caller
                // after a fresh credential binds.
                await this.edit(lane, record => { record.pending = { ...(/**
                     * @type {import("./persistence.js").Pending}
                     */
                    (record.pending)), inflight: false }; });
                if (current(this.phase, { epoch }))
                    await this.run({ tag: 'CredentialLost', cause: 'HTTP 401' });
                return;
            case 'SubjectTooLong':
            case 'ConnectDenied': {
                // Binding refused this delivery before dispatch. The subject refusal ends recovery.
                if (!await this.edit(lane, record => recordHttpRefusal(record, verdict.tag === 'SubjectTooLong')))
                    return;
                lane.connectDenied = verdict.tag === 'ConnectDenied';
                await this.run({ tag: 'CallFinished', epoch, lane: lane.id });
                rejectLaneCall(lane, verdict.tag === 'SubjectTooLong' ? verdict.error : new ClientError('ConnectDenied'));
                if (verdict.tag === 'SubjectTooLong' && lane.record.retired)
                    await this.dropLane(lane);
                break;
            }
            case 'Committed': {
                const outcome = { tag: (/**
                     * @type {const}
                     */
                    ('Returned')), value: new TextEncoder().encode(JSON.stringify(reply)) };
                await this.completeCalls([{ lane, outcome, advance: true, http: reply }]);
                break;
            }
            case 'Fenced':
                await this.fence('LocallyUnknown');
                break;
            case 'RequestMismatch':
                await this.fence('RequestMismatch', lane);
                break;
            case 'HistoryUnavailable':
                await this.retire(lane, 'LocallyUnknown');
                break;
            case 'Retry':
                await this.retryPending(lane, verdict.proven);
                break;
            case 'Refused':
                await this.finishRefusal(lane, verdict.refusal);
                break;
        }
        await this.pump();
    }
    // `proven`: the place answered that this delivery was not run, so the call stays untouched.
    /**
     * @param {Lane} lane
     * @param {boolean} proven
     * @returns {Promise<void>}
     */
    async retryPending(lane, proven, epoch = this.phase.epoch) {
        if (!proven)
            await this.noteLost([lane]);
        else
            await this.edit(lane, record => { record.pending = { ...(/**
                 * @type {import("./persistence.js").Pending}
                 */
                (record.pending)), inflight: false }; });
        if (!lane.record.pending)
            return;
        await this.run({ tag: 'RetryCall', epoch, lane: lane.id });
        if (lane.call && expired(lane.call, this.clock.now()))
            await this.drop(lane.call, {});
    }
    // Settles many lanes' answers in one storage write.
    /**
     * @param {readonly Completion[]} done
     * @returns {Promise<void>}
     */
    async completeCalls(done) {
        if (done.length === 0)
            return;
        await this.installationLock(async () => {
            /**
             * @type {Record<string, StreamRecord>}
             */
            const edits = {};
            for (const completion of done)
                edits[completion.lane.stream] = settledRecord(completion);
            if (!await this.patchStorage(edits))
                return;
            for (const { lane, outcome, deliveryVersion } of done) {
                const intent = lane.record.pending?.intent;
                this.httpPending.replace(lane, edits[lane.stream]);
                this.finish(lane, outcome, deliveryVersion, intent);
                if (lane.record.retired)
                    await this.dropLane(lane);
            }
        });
    }
    /**
     * @param {Lane} lane
     * @param {Refusal} refusal
     * @param {bigint} [deliveryVersion]
     * @returns {Promise<void>}
     */
    async finishRefusal(lane, refusal, deliveryVersion) {
        if ((/**
         * @type {import("./persistence.js").Pending}
         */
        (lane.record.pending)).untouched)
            await this.completeCalls([{ lane, outcome: { tag: 'Refused', value: refusal }, advance: false, deliveryVersion }]);
        else
            await this.retire(lane, 'LocallyUnknown');
    }
    /**
     * @param {readonly Done[]} rows
     * @param {bigint} deliveryVersion
     * @returns {Promise<void>}
     */
    async outcomes(rows, deliveryVersion) {
        await this.completeCalls(storedAnswers(this.streams, rows, deliveryVersion));
        for (const row of rows) {
            const lane = owner(this.streams, row);
            if (!lane)
                continue;
            const pending = (/**
             * @type {import("./persistence.js").Pending}
             */
            (lane.record.pending)), outcome = row.outcome;
            if (outcome.tag === 'Abandoned')
                await this.retryPending(lane, false);
            else if (outcome.tag === 'Refused') {
                const refusal = outcome.value;
                const future = refusal.tag === 'StreamFuture';
                if (refusal.tag === 'RequestMismatch')
                    await this.fence('RequestMismatch', lane, this.phase.epoch, deliveryVersion);
                else if (refusal.tag === 'HistoryUnavailable' || future) {
                    if (!pending.untouched) {
                        if (future)
                            await this.retryPending(lane, true);
                        else
                            await this.retire(lane, 'LocallyUnknown');
                    }
                    else if (pending.remintsLeft === 1 && lane.record.minter === this.installationId) {
                        if (future) {
                            this.keyed.sample(refusal.value);
                            await this.remint(lane, refusal.value);
                        }
                        else {
                            lane.remintOnWelcome = true;
                            await this.run({ tag: 'Transient', epoch: this.phase.epoch });
                        }
                    }
                    else
                        await this.completeCalls([{ lane, outcome, advance: false, retire: true, deliveryVersion }]);
                }
                else if (refusal.tag === 'Overloaded' || refusal.tag === 'Deadline' || refusal.tag === 'Budget') {
                    await this.retryPending(lane, true);
                }
                else
                    await this.finishRefusal(lane, refusal, deliveryVersion);
            }
            else
                await this.incompatible(1008);
        }
    }
    /**
     * @param {bigint} id
     * @param {Outcome<Uint8Array>} outcome
     * @param {bigint} [deliveryVersion]
     * @returns {void}
     */
    finishLocal(id, outcome, deliveryVersion) {
        const call = this.local.get(id);
        if (!call)
            return;
        this.local.delete(id);
        this.publications.record({ call, fate: { intent: call.intent, outcome, ...(deliveryVersion !== undefined && { deliveryVersion }) } });
    }
    /**
     * @param {Lane} lane
     * @param {Outcome<Uint8Array>} outcome
     * @param {bigint} [deliveryVersion]
     * @returns {void}
     */
    finish(lane, outcome, deliveryVersion, storedIntent = lane.record.pending?.intent) {
        void this.run({ tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id });
        const call = lane.call;
        const intent = call?.intent ?? storedIntent ?? (this.intentPrefix | ++this.nextIntent);
        lane.call = undefined;
        lane.binding = undefined;
        this.publications.record({ call, fate: { intent, outcome, ...(deliveryVersion !== undefined && { deliveryVersion }) } });
    }
    // A stream whose history is gone ends its own call and lane; the client and other lanes go on.
    /**
     * @param {Lane} lane
     * @param {'LocallyUnknown'} outcome
     * @returns {Promise<void>}
     */
    async retire(lane, outcome) {
        if (!await this.edit(lane, record => {
            record.retired = true;
            if (record.pending)
                record.pending = { ...record.pending, inflight: false, untouched: false };
        }))
            return;
        this.finish(lane, { tag: outcome });
        await this.dropLane(lane);
    }
    /**
     * @param {Lane} lane
     * @returns {Promise<void>}
     */
    async dropLane(lane) {
        this.lanes.delete(lane.id);
        this.streams.delete(lane.stream);
        this.httpPending.remove(lane);
        if (lane.retry !== undefined)
            this.clock.clear(lane.retry);
        lane.abort?.abort();
        await lane.lease.release();
    }
    // `lane` sent the mismatching request: its call learns why, and every other call is unknown.
    /**
     * @param {'LocallyUnknown' | 'RequestMismatch'} outcome
     * @param {Lane} [lane]
     * @param {bigint} [deliveryVersion]
     * @returns {Promise<void>}
     */
    async fence(outcome, lane, epoch = this.phase.epoch, deliveryVersion) {
        await this.installation(async (state) => {
            if (!current(this.phase, { epoch }))
                return;
            await this.writeStorage(fresh(state.installation));
            if (lane?.record.pending && outcome === 'RequestMismatch') {
                this.finish(lane, { tag: 'Refused', value: { tag: 'RequestMismatch' } }, deliveryVersion);
                const { pending, ...record } = lane.record;
                this.httpPending.replace(lane, record);
            }
            await this.run({ tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown' });
        });
    }
    /**
     * @template V
     * @template {object} Slots
     * @template {Record<keyof Slots, unknown>} Keys
     * @param {Want} want
     * @param {Uint8Array} args
     * @param {SubscriptionCodec<V, Slots, Keys>} [decode]
     * @returns {Subscription<V, Slots, Keys>}
     */
    subscribe(want, args, decode) {
        return this.subscriptions.subscribe(want, args, decode);
    }
    /**
     * @template P
     * @template V
     * @template {object} Slots
     * @template {Record<keyof Slots, unknown>} Keys
     * @param {Want} want
     * @param {Uint8Array} topic
     * @param {DecodePayload<P>} payload
     * @param {SubscriptionCodec<V, Slots, Keys>} [codec]
     * @returns {Subscription<V, Slots, Keys>}
     */
    subscribeEvent(want, topic, payload, codec) {
        if (this.bindingFor(want)?.kind !== 'event')
            throw new ClientError('UnknownEvent');
        return this.subscriptions.subscribe(want, topic, codec, payload);
    }
    /**
     * @template S
     * @template M
     * @template V
     * @template {object} Slots
     * @template {Record<keyof Slots, unknown>} Keys
     * @param {Want} want
     * @param {Uint8Array} args
     * @param {RoomHandlers<S, M>} handlers
     * @param {SubscriptionCodec<V, Slots, Keys>} decode
     * @param {RoomCodec<S, M>} live
     * @returns {LiveRoom<S, M, V, Slots, Keys>}
     */
    room(want, args, handlers, decode, live) {
        return this.subscriptions.room(want, args, handlers, decode, live);
    }
    /**
     * @param {Frame} frame
     * @returns {void}
     */
    roomFrame(frame) {
        if (frame.tag !== 'Set' && frame.tag !== 'Send')
            return;
        const { effects } = this.reduce({ tag: 'Host', value: frame });
        for (const { operation, request } of effects) {
            if (request.tag === 'Send')
                this.writeFrame(request.value, this.phase.epoch, operation);
        }
    }
    /**
     * @returns {Promise<void>}
     */
    subscribeAll() {
        return this.subscriptions.sendPending(() => this.phase.tag === 'Ready', sub => this.reduce({ tag: 'Host', value: { tag: 'Subscribe', values: [sub.handle, sub.want, sub.args] } }).effects[0], (frame, operation) => this.send(frame, this.phase.epoch, operation), () => this.incompatible(1008));
    }
    /**
     * @param {Frame} frame
     * @param {number} epoch
     * @param {bigint} [operation]
     * @returns {void}
     */
    writeFrame(frame, epoch, operation) {
        if (!this.socket || !current(this.phase, { epoch }))
            return;
        operation ??= this.request({ tag: 'Send', value: frame });
        try {
            const codec = this.options.frame ?? protocolFrame;
            this.socket.send(frame.tag === 'Call' && codec === protocolFrame
                ? encodeCall(...frame.values) : codec.encode(frame));
            void this.complete(operation, { tag: 'Done' });
        }
        catch {
            void this.complete(operation, { tag: 'Failed', value: 'transport send failed' });
            void this.run({ tag: 'Transient', epoch });
        }
    }
    /**
     * @param {Frame} frame
     * @param {number} epoch
     * @param {bigint} [operation]
     * @returns {Promise<void>}
     */
    async send(frame, epoch, operation) {
        await this.installation(async () => {
            if (current(this.phase, { epoch }))
                this.writeFrame(frame, epoch, operation);
        });
    }
    /**
     * @returns {Promise<void>}
     */
    async close() {
        this.removeBrowserWake?.();
        this.removeBrowserWake = undefined;
        await this.enqueue(async () => {
            await this.apply({ tag: 'Host', value: { tag: 'Close' } });
            const lease = this.kernel.lease;
            const operation = lease === undefined ? undefined : this.request({ tag: 'Storage', value: { tag: 'Release', value: lease } });
            for (const lane of this.lanes.values())
                await lane.lease.release();
            if (operation !== undefined)
                await this.complete(operation, { tag: 'Done' });
        });
    }
}
