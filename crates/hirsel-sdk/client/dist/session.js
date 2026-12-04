/**
 * @import {BoundSettings, Options, State} from './client-api.js'
 */
import { ClientError, connectionError } from './client-api.js';
/**
 * @import {Clock, Socket} from './browser.js'
 */
import { defaultClock } from './browser.js';
/**
 * @import {Caller, Installation, Lease, QueueEdits, StreamEdits, StreamId, StreamRecord} from './persistence.js'
 */
import { maxU64, randomGeneration } from './persistence.js';
import { Subscriptions } from './subscriptions.js';
import { Snapshots } from './snapshots.js';
import { eventCallback } from './event.js';
import { PublicationDriver, intentBytes } from './publication-driver.js';
/**
 * @import {Event, Phase} from './state.js'
 */
import { credential } from './state.js';
/**
 * @import {KernelEvent, KernelState, SessionAction, Transition} from './kernel.js'
 */
import { step } from './kernel.js';
/**
 * @import {Completion as DriverCompletion, DriverRequest, StepEffect} from './protocol/step.js'
 */
import { RecoveryDriver } from './recovery-driver.js';
import { Inbox } from './inbox.js';
/**
 * @import {Done, Frame, Want, WindowWant} from './protocol/frame.js'
 */
/**
 * @import {Binding, Completion, FindBinding, Lane, Leased, QueuedCall} from './lanes.js'
 */
import { HttpWaiters, owedRecoveries, storedAnswers, inspectOutcomes, KeyedTime } from './lanes.js';
/**
 * @import {Item} from './queues.js'
 */
import { Queues } from './queues.js';
import { credentialUsable, HttpAuthority } from './delivery.js';
/**
 * @import {Outcome} from './outcome.js'
 */
// The state of one open client and the plumbing every part of it shares: the serialized work
// queue, the kernel step, storage writes under the installation lock, and timers. `Client` in
// live.ts adds the session's behaviour.
// The checked JavaScript build has no abstract members, so `Client` overrides these bodies.
/**
 * @returns {never}
 */
function absent() { throw new Error('Session member not provided'); }
export class Session {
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
    // The version of an earlier client's stored state that this open deleted, or undefined.
    /**
     * @type {number | undefined}
     */
    discardedStorage;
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
     * @type {(import('./round-trip.js').LinkProbe) | undefined}
     */
    probe;
    /**
     * @type {(import('./credit.js').SendWindow) | undefined}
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
    intentListeners = (/**
     * @type {Set<() => void>}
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
     * @type {Queues}
     */
    queues;
    /**
     * @type {Snapshots}
     */
    snapshots;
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
        this.discardedStorage = options.storage.discarded;
        this.recovery = new RecoveryDriver(options.storage, { installation: state.installation, generation: state.generation });
        this.caller = state.caller;
        for (const [stream, lease, binding] of leased)
            this.addLeased(stream, state.streams[stream], lease, binding);
        this.clock = options.clock ?? defaultClock;
        this.keyed = new KeyedTime(this.clock);
        this.queues = new Queues({ storage: options.storage, scope: { installation: state.installation, generation: state.generation },
            clock: this.clock, ageMs: settings.queueAgeMs, caller: () => this.caller, bindingFor, returnedError: options.returnedError,
            locked: fn => this.installationLock(fn), patch: (streams, queue) => this.patchStorage(streams, queue),
            reduce: event => this.reduce(event), record: delivery => this.publications.record(delivery),
            withdrawn: () => this.intentsChanged(),
            enqueue: fn => this.enqueue(fn), pump: () => this.schedulePump(), expired: item => this.expire(item),
            leaseLost: () => this.apply({ tag: 'LeaseLost', value: this.kernel.lease ?? 0n }) });
        this.httpAuthority = new HttpAuthority(() => this.state, () => credential(this.phase), options.credential !== undefined, (cause, retried) => this.run({ tag: retried ? 'Unbound' : 'CredentialLost', cause }), work => this.enqueue(work));
        this.snapshots = new Snapshots(options.storage, settings.imagesBytes, () => this.caller, sub => bindingFor(sub.want)?.kind === 'query');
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
            published: subs => this.snapshots.published(subs),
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
     * @returns {Promise<void>}
     */
    whenReady() { return this.ready; }
    // The session's round trip; undefined until its first Pong. A new session starts a new estimate.
    /**
     * @returns {import('./round-trip.js').RoundTrip | undefined}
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
        // A stored intent waits through every other state (CLIENT-SPEC §6 "Open").
        if (state === 'Closed' || state === 'Fenced' || state === 'StorageUnavailable')
            this.queues.detachAll(connectionError(this.phase, state));
        // The snapshots go when the binding ends (CLIENT-SPEC §6 "Image snapshot").
        if (state === 'Unbound' || state === 'BindingRevoked')
            void this.enqueue(() => this.snapshots.clear()).catch(() => { });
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
    /** Reports each stored intent the host submits or withdraws and each set of intents loaded from
     * storage, before the call returns. A Fate reaches observers in its publication instead. */
    /**
     * @param {() => void} listener
     * @returns {() => void}
     */
    observeIntents(listener) {
        this.intentListeners.add(listener);
        return () => this.intentListeners.delete(listener);
    }
    /**
     * @returns {void}
     */
    intentsChanged() {
        for (const listen of [...this.intentListeners])
            eventCallback(listen);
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
     * @param {QueueEdits} [queue]
     * @returns {Promise<boolean>}
     */
    async patchStorage(patch, queue = {}) {
        const committed = await this.recovery.patch(patch, queue);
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
     * @param {Phase} _scope
     * @param {readonly SessionAction[]} _actions
     * @returns {Promise<void>}
     */
    effects(_scope, _actions) { return absent(); }
    /**
     * @param {readonly Completion[]} _done
     * @returns {Promise<void>}
     */
    completeCalls(_done) { return absent(); }
    /**
     * @param {readonly Done[]} _rows
     * @param {bigint} _deliveryVersion
     * @returns {Promise<void>}
     */
    outcomes(_rows, _deliveryVersion) { return absent(); }
    /**
     * @param {bigint} _id
     * @param {Outcome<Uint8Array>} _outcome
     * @param {bigint} [_deliveryVersion]
     * @returns {Promise<void>}
     */
    finishLocal(_id, _outcome, _deliveryVersion) { return absent(); }
    /**
     * @param {number} _code
     * @param {number} [_epoch]
     * @returns {Promise<void>}
     */
    incompatible(_code, _epoch) { return absent(); }
    /**
     * @param {Frame} _frame
     * @returns {void}
     */
    roomFrame(_frame) { return absent(); }
    /**
     * @returns {Promise<void>}
     */
    subscribeAll() { return absent(); }
    /**
     * @param {Frame} _frame
     * @param {number} _epoch
     * @param {bigint} [_operation]
     * @returns {Promise<void>}
     */
    send(_frame, _epoch, _operation) { return absent(); }
    /**
     * @returns {void}
     */
    schedulePump() { return absent(); }
    /**
     * @param {Item} _item
     * @returns {Promise<void>}
     */
    expire(_item) { return absent(); }
}
