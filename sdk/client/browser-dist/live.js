import { resolveSettings } from './client-api.js';
import { ClientError, WindowRefused, compareIdentity, connectionError } from './client-api.js';
export { ClientError, SubjectTooLong, WindowRefused } from './client-api.js';
import { defaultClock, listenForBrowserWake } from './browser.js';
import { claimStream, recover, sameCaller, emptyStream, fresh, hex, maxU64, randomGeneration, streamHex, replaceStream, streamLock, u64, validCaller, validHttpRequest } from './persistence.js';
export { CorruptState, RECOVERY_VERSION, intact, validCaller, validHttpRequest } from './persistence.js';
import { Subscriptions } from './subscriptions.js';
import { subscribeHttp } from './http-subscribe.js';
import { PublicationDriver, intentBytes } from './publication-driver.js';
import { canReconnect, credential, current, laneOwed, ownsHttp, stableMs } from './state.js';
import { Frame as protocolFrame, initialState, pendingIntents, step } from './kernel.js';
import { callHeader, callItemBytes, callsMax, localItemBytes, SendWindow } from './credit.js';
import { RecoveryDriver } from './recovery-driver.js';
import { Inbox } from './inbox.js';
import { subprotocol } from './protocol/frame.js';
import { armDeadline, buildCallFrame, callDemand, copyWant, deadlineRefused, expired, owner, pendingFor, loadLanes, rejectLaneCall, resolveBinding, settle, storedAnswers, takeCalls, timeCall, inspectOutcomes, waitingHttp } from './lanes.js';
import { credentialUsable, HttpAuthority, httpVerdict, recordHttpRefusal, sendHttp } from './delivery.js';
const futureSlackMs = 300000n;
const gone = { tag: 'Failed', value: { tag: 'Gone' } };
export class Client {
    options;
    wants;
    kinds;
    settings;
    state = 'Connecting';
    closeCode;
    get lastCloseCode() { return this.closeCode; }
    generation;
    installationId;
    recovery;
    httpAuthority;
    caller;
    lanes = new Map();
    nextLane = 0;
    kernel;
    get phase() { return this.kernel.phase; }
    socket;
    window;
    helloWant = { calls: 0, byte_count: 0n, head_bytes: 0 };
    absent = new Set();
    local = new Map();
    nextLocal = 0n;
    inbox = new Inbox();
    work = Promise.resolve();
    pumpQueued = false;
    keyedAt = 0n;
    keyedAtClock = 0;
    retention = 0n;
    timer;
    stableTimer;
    clock;
    removeBrowserWake;
    subscriptions;
    publications;
    intentPrefix = randomGeneration() & (maxU64 << 64n);
    nextIntent = 0n;
    makeSubscriptions() {
        return new Subscriptions(this.wants, {
            ready: () => this.phase.tag === 'Ready' && this.socket !== undefined,
            pacing: this.settings,
            backlog: () => this.socket?.bufferedAmount ?? 0,
            write: frame => this.roomFrame(frame),
            clock: this.clock,
        }, () => { void this.enqueue(() => this.subscribeAll()); }, handle => {
            const { effects } = this.reduce({ tag: 'Host', value: { tag: 'Unsubscribe', value: handle } });
            for (const { operation, request } of effects)
                if (request.tag === 'Send') {
                    void this.enqueue(() => this.send(request.value, this.phase.epoch, operation));
                }
        });
    }
    calls = new Set();
    readyResolve;
    readyReject;
    ready;
    constructor(options, state, wants, kinds, leased, settings, opened) {
        this.options = options;
        this.wants = wants;
        this.kinds = kinds;
        this.settings = settings;
        this.generation = state.generation;
        this.installationId = state.installation;
        this.recovery = new RecoveryDriver(options.storage, state.installation, state.generation);
        this.caller = state.streams[leased[0][0]].caller;
        for (const [stream, lease, binding] of leased)
            this.addLeased(stream, state.streams[stream], lease, binding);
        this.clock = options.clock ?? defaultClock;
        this.httpAuthority = new HttpAuthority(() => this.state, () => credential(this.phase), options.credential !== undefined, (cause, retried) => this.run({ tag: retried ? 'Unbound' : 'CredentialLost', cause }), work => this.enqueue(work));
        this.kernel = { ...opened, identity: { place: new TextEncoder().encode(options.url), history: intentBytes(state.installation) } };
        this.subscriptions = this.makeSubscriptions();
        this.publications = new PublicationDriver(this.subscriptions, {
            phase: () => this.phase, state: () => this.kernel,
            run: event => this.run(event),
            reduce: input => this.reduce(input),
            inspectOutcomes: (done, local) => inspectOutcomes(this.lanes.values(), this.local, done, local),
            storedAnswers: (rows, version, seen) => storedAnswers(this.lanes.values(), rows, version, seen),
            complete: done => this.completeCalls(done),
            outcomes: (rows, version) => this.outcomes(rows, version),
            finishLocal: (id, outcome, version) => this.finishLocal(id, outcome, version),
            incompatible: (code, epoch) => this.incompatible(code, epoch),
            resubscribe: () => this.subscribeAll(),
            pump: () => this.schedulePump(),
            recovered: outcome => this.options.onRecovered?.(outcome),
            diagnostic: message => this.options.onDiagnostic?.(message),
        });
        if (options.onPublication)
            this.publications.observe(options.onPublication);
        this.ready = new Promise((resolve, reject) => { this.readyResolve = resolve; this.readyReject = reject; });
        void this.ready.catch(() => { });
    }
    addLeased(stream, record, lease, binding) {
        const lane = { id: this.nextLane++, stream, record, lease, binding };
        this.lanes.set(lane.id, lane);
        this.watchLease(lane, lease);
        return lane;
    }
    watchLease(lane, lease) {
        void lease.lost.then(() => this.enqueue(async () => {
            if (this.lanes.get(lane.id) === lane && lane.lease === lease && this.state !== 'Closed')
                await this.apply({ tag: 'LeaseLost', value: this.kernel.lease ?? 0n });
        }));
    }
    static async open(options) {
        if (options.kinds.length !== options.wants.length || options.wants.some((want, i) => (options.kinds[i] === 'transact') !== (want.recovery?.tag === 'Some')))
            throw new ClientError('InvalidBindings');
        if (Object.hasOwn(options, 'deadlineMs'))
            throw new RangeError('Unknown client option deadlineMs');
        const settings = resolveSettings(options.settings);
        const wants = options.wants.map(copyWant), kinds = options.kinds.slice();
        const config = options.open ?? { required: [{ tag: options.crashDurable ? 'CrashDurable' : 'SessionMemory' }],
            hard: { bytes: 8388608n, work: 1048576n }, reserve: { bytes: 1024n, work: 256n } };
        const kernel = initialState({ wants: wants.length, hasCredentialSource: options.credential !== undefined }, ['SessionMemory', 'Live', ...(options.storage.durability === 'crash' ? ['CrashDurable'] : [])], wants);
        const opened = step(kernel, { tag: 'Host', value: { tag: 'Open', value: config } });
        if (opened.refusal.tag === 'Some')
            throw new ClientError(opened.refusal.value.tag);
        const lock = await options.storage.lock('install', true);
        if (!lock)
            throw new ClientError('StorageUnavailable');
        const leased = [];
        try {
            const { state, lanes } = await loadLanes(options, wants, kinds, leased);
            const client = new Client(options, state, wants, kinds, lanes, settings, opened.state);
            await lock.release();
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
    whenReady() { return this.ready; }
    enqueue(fn) {
        this.inbox.seal();
        const next = this.work.then(fn);
        this.work = next.catch(error => error instanceof ClientError ? undefined : this.unavailable(error));
        return next;
    }
    setState(state) {
        this.state = state;
        this.httpAuthority.stateChanged(state);
        if (state !== 'CredentialNeeded' && !credentialUsable(state)) {
            for (const call of this.calls)
                this.publications.reject(call, connectionError(this.phase, state));
            this.calls.clear();
        }
        this.options.onState?.(state, this.lastCloseCode);
    }
    async unavailable(error) {
        if (this.phase.tag === 'Closed')
            return;
        await this.run({ tag: 'Stop', state: 'StorageUnavailable', diagnostic: String(error) });
    }
    async installation(fn) {
        const lock = await this.recovery.acquire(true);
        if (!lock) {
            const error = new ClientError('StorageUnavailable');
            await this.unavailable(error);
            throw error;
        }
        try {
            const state = await this.recovery.current([...this.lanes.values()].map(lane => lane.stream), this.caller);
            if (!state) {
                await this.run({ tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown' });
                return;
            }
            return await fn(state);
        }
        finally {
            await lock.release();
        }
    }
    reduce(input) {
        const result = step(this.kernel, input);
        this.kernel = result.state;
        return result;
    }
    apply(input) {
        const { state, actions } = this.reduce(input);
        return this.effects(state.phase, actions);
    }
    run(event) {
        const { state, actions } = this.reduce({ tag: 'Phase', event });
        return this.effects(state.phase, actions);
    }
    effect(request) {
        const { effects: [effect] } = this.reduce({ tag: 'Request', request });
        return effect;
    }
    request(request) { return this.effect(request).operation; }
    writeStorage(state, settlements) {
        return this.recovery.commit({ state, settlements, lease: this.kernel.lease ?? 0n,
            streams: this.recovery.streams(this.lanes.values(), state.streams, this.caller),
            issue: request => this.effect(request), complete: (id, value) => this.complete(id, value) });
    }
    complete(operation, completion) {
        return this.apply({ tag: 'Completed', values: [operation, completion] });
    }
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
    post(event) {
        void this.enqueue(() => this.run(event)).catch(() => { });
    }
    async effects(scope, actions) {
        const { epoch } = scope;
        for (const action of actions) {
            if (!current(this.phase, scope))
                return;
            switch (action.tag) {
                case 'State':
                    this.setState(action.state);
                    break;
                case 'Diagnostic':
                    this.options.onDiagnostic?.(action.message);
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
                    void this.complete(action.effect.operation, { tag: 'Done' });
                    break;
                }
                case 'OpenSocket':
                    this.openSocket(action.effect.operation, epoch);
                    break;
                case 'SendHello': {
                    const { request, operation } = action.effect;
                    if (request.tag !== 'Send' || request.value.tag !== 'Hello')
                        break;
                    this.helloWant = request.value.values[2];
                    await this.installation(async () => this.writeFrame(request.value, epoch, operation));
                    break;
                }
                case 'RefreshCredential': {
                    const operation = action.effect.operation;
                    const complete = (bytes) => this.enqueue(() => this.complete(operation, { tag: 'Credential', value: bytes ? { tag: 'Some', value: bytes } : { tag: 'None' } }));
                    void Promise.resolve().then(this.options.credential).then(complete, () => complete()).catch(() => { });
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
                    await this.bindWelcome(action.frame, epoch, action.effect.operation);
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
    openSocket(attempt, epoch) {
        let socket;
        try {
            socket = (this.options.socket ?? ((url, protocol) => new WebSocket(url, protocol)))(this.options.url, subprotocol);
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
        const { hard, reserve } = this.kernel.open;
        const receive = this.inbox.receiver(epoch, this.options.frame ?? protocolFrame, hard.bytes - reserve.bytes, {
            schedule: drain => { void this.enqueue(drain).catch(() => { }); },
            capacity: bytes => { void this.publications.rawCapacity(bytes, epoch); },
            frame: frame => this.apply({ tag: 'Received', values: [attempt, frame] }),
            invalid: () => this.incompatible(1007, epoch),
            settle: frames => this.publications.receiveAdjacent(frames, epoch),
        });
        socket.onmessage = event => { if (current(this.phase, { epoch }))
            receive(event); };
        socket.onclose = ({ code }) => {
            void this.enqueue(() => this.apply({ tag: 'Lost', values: [attempt, code] }));
        };
        // The Close event distinguishes a peer Close from browser status 1006.
        socket.onerror = () => { };
    }
    incompatible(code, epoch = this.phase.epoch) {
        return this.run({ tag: 'Incompatible', code, epoch });
    }
    reconnect() {
        if (!canReconnect(this.phase))
            throw connectionError(this.phase, this.state);
        void this.apply({ tag: 'Host', value: { tag: 'Reconnect' } });
    }
    async bindWelcome(frame, epoch, acquire) {
        const [caller, wireEpoch, grant, frameMax, , digest, target, n_place, now, retention] = frame.values;
        if (!validCaller(caller) || !u64(wireEpoch) || !Number.isInteger(frameMax) || frameMax < callHeader ||
            !u64(now) || !u64(retention)) {
            await this.incompatible(1007, epoch);
            return;
        }
        compareIdentity(this.options, { digest, target, n_place });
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
                    first.record = record;
                }
                else {
                    for (const lane of lanes)
                        state.streams[lane.stream] = { ...lane.record, caller };
                    await this.writeStorage(state);
                    for (const lane of lanes)
                        lane.record = state.streams[lane.stream];
                }
                this.caller = caller;
            });
        }
        if (!current(this.phase, { epoch }))
            return;
        this.sampleTime(now, retention);
        this.window = new SendWindow(wireEpoch, grant, frameMax, this.helloWant);
        await this.complete(acquire, { tag: 'Acquired', values: [acquire, {
                    generation: acquire, streams: this.recovery.streams(this.lanes.values(), Object.fromEntries([...this.lanes.values()].map(lane => [lane.stream, lane.record])), this.caller),
                }] });
    }
    pending(access) {
        return this.state === 'Ready' ? pendingIntents(this.kernel, access === 'arguments') : [];
    }
    observe(listener) {
        return this.publications.observe(listener);
    }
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
                await this.remint(lane, this.keyedAt);
            }
        }
        await this.pump();
        await this.subscribeAll();
        if (current(this.phase, { epoch }))
            this.readyResolve();
    }
    call(want, args, decode, options) {
        let decoded;
        const work = this.queueCall(want, args, options, undefined, bytes => {
            decoded = { bytes, value: decode(bytes) };
        });
        const domainError = () => {
            const value = decoded?.value;
            return value !== null && typeof value === 'object' && 'tag' in value && value.tag === 'Error';
        };
        return Object.assign(work.then((outcome) => outcome.tag === 'Returned'
            ? { tag: 'Returned', value: decoded?.bytes === outcome.value ? decoded.value : decode(outcome.value) } : outcome), { intent: work.intent, domainError });
    }
    /** @internal Used by generated Subscribe bindings. */
    httpSubscribe(...args) {
        return subscribeHttp(this, ...args);
    }
    /** @internal Used by generated Subscribe bindings to share session recovery. */
    httpSubscribeCredential(signal) { return this.httpAuthority.credential(signal); }
    callHttp(want, request) {
        if (!this.options.http || !validHttpRequest(request))
            return Promise.reject(new ClientError('InvalidHttpRequest'));
        return this.queueCall(want, new Uint8Array(), undefined, { ...request })
            .then(outcome => outcome.tag === 'Returned'
            ? { tag: 'Returned', value: JSON.parse(new TextDecoder().decode(outcome.value)) } : outcome);
    }
    queueCall(want, args, options, http, validate) {
        const { signal } = options ?? {};
        const intent = this.intentPrefix | ++this.nextIntent;
        if (signal?.aborted)
            return Object.assign(Promise.reject(signal.reason), { intent });
        if (!credentialUsable(this.state))
            return Object.assign(Promise.reject(connectionError(this.phase, this.state)), { intent });
        const binding = http ? undefined : resolveBinding(this.wants, this.kinds, want);
        if (!http && !binding)
            return Object.assign(Promise.reject(new ClientError('UnknownWant')), { intent });
        const deadlineMs = options?.deadlineMs ?? (this.state === 'Ready' ? undefined : this.settings.deadlineMs);
        if (deadlineMs !== undefined && (!Number.isSafeInteger(deadlineMs) || deadlineMs < 0 || deadlineMs > 4294967295))
            return Object.assign(Promise.reject(new ClientError('InvalidDeadline')), { intent });
        const copied = binding ? this.wants[binding.slot] : copyWant(want), arg = new Uint8Array(args);
        const timing = this.options.onCallTiming && timeCall(this.clock, this.options.onCallTiming);
        const host = this.reduce({ tag: 'Host', value: { tag: 'Call',
                values: [intentBytes(intent), copied, arg, deadlineMs ?? this.settings.deadlineMs] } });
        if (host.refusal.tag === 'Some') {
            const code = host.refusal.value.tag === 'Capacity' ? 'CallQueueFull' : host.refusal.value.tag;
            return Object.assign(Promise.reject(new ClientError(code)), { intent });
        }
        const order = host.state.order;
        return Object.assign(new Promise((resolve, reject) => {
            let cancelDeadline;
            const done = () => {
                cancelDeadline?.();
                signal?.removeEventListener('abort', cancel);
                timing?.settle();
            };
            const call = { want: copied, args: arg, binding, http, timing, intent, order, validate,
                resolve: outcome => { done(); resolve(outcome); }, reject: error => { done(); reject(error); } };
            const cancel = () => void this.enqueue(() => this.drop(call, { error: signal.reason })).catch(() => { });
            signal?.addEventListener('abort', cancel, { once: true });
            if (deadlineMs !== undefined) {
                call.deadlineAt = this.clock.now() + deadlineMs;
                cancelDeadline = armDeadline(this.clock, call.deadlineAt, () => { void this.enqueue(() => this.drop(call, {})).catch(() => { }); });
            }
            this.calls.add(call);
            this.schedulePump();
        }), { intent });
    }
    // Ends one call by its own deadline (no `error`) or its signal; other calls and lanes go on.
    // A key nothing was stored under is dropped, so the call is refused and its position stays
    // free. Otherwise the lane keeps recovering under its key and the outcome goes to onRecovered.
    async drop(call, why, state) {
        const end = (outcome, settled = true) => {
            if (settled)
                this.publications.record({ fate: { intent: call.intent, outcome }, detached: true });
            if ('error' in why)
                call.reject(why.error);
            else
                call.resolve(outcome);
        };
        if (this.calls.delete(call)) {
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
            await this.edit(lane, record => { delete record.pending; }, state);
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
    callDemand() {
        return callDemand(this.lanes.values(), this.local.values(), this.calls);
    }
    async refuseWindow(wireEpoch, head, max) {
        if (wireEpoch !== this.window?.epoch || this.callDemand().head_bytes !== head)
            return;
        this.window.refused();
        const error = new WindowRefused(head, max);
        const oldest = [...this.lanes.values()].find(lane => lane.record.pending &&
            !lane.record.pending.http && !lane.record.pending.inflight);
        if (oldest) {
            // Recovery may refer to work sent on a previous connection.
            this.options.onDiagnostic?.(`${error.code}(${head}, ${max})`);
            await this.retire(oldest, 'LocallyUnknown');
        }
        else {
            const call = [...this.calls].find(call => !call.http);
            if (call && this.calls.delete(call)) {
                call.reject(error);
            }
        }
        this.schedulePump();
    }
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
                const recovered = waitingHttp(this.lanes.values(), call.want, call.http);
                if (!recovered)
                    continue;
                this.calls.delete(call);
                if (recovered.call) {
                    this.publications.reject(call, new ClientError('AlreadySending'));
                }
                else {
                    recovered.call = call;
                    recovered.connectDenied = false;
                    call.timing?.admit();
                }
            }
        }
        await this.sendLanes();
        if (!current(this.phase, { epoch }))
            return;
        const { stored: take, local } = takeCalls(this.calls, window);
        if (take.length > 0) {
            await this.installation(async (state) => {
                await this.dispatch(state, take);
                await this.sendLanes(state, local);
            });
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
    // One pump runs after the work already queued, so calls and answers arriving together share its writes.
    schedulePump() {
        if (!this.pumpQueued)
            void this.enqueue(() => { this.pumpQueued = false; return this.pump(); }).catch(() => { });
        this.pumpQueued = true;
    }
    async dispatch(state, take) {
        if (this.phase.tag !== 'Ready')
            return;
        for (const call of take) {
            this.calls.delete(call);
            this.reduce({ tag: 'IntentPhase', intent: intentBytes(call.intent), phase: { tag: 'Preparing' } });
        }
        const claimed = [];
        try {
            const free = [...this.lanes.values()].filter(lane => !lane.record.pending && !lane.call), used = [];
            for (const call of take) {
                const lane = free.shift() ?? await this.addLane(state);
                const before = state.streams[lane.stream];
                if (before.id === undefined) {
                    const id = this.mint(this.keyedTime()), stream = streamHex(id);
                    const record = { ...before, id, minter: state.installation };
                    record.pending = pendingFor(record, call, state.installation);
                    claimed.push({ lane, stream, lease: await claimStream(this.options.storage, state, lane.stream, stream, record, false) });
                }
                else
                    state.streams[lane.stream] = { ...before, pending: pendingFor(before, call, state.installation) };
                lane.call = call;
                lane.binding = call.binding;
                used.push(lane);
            }
            await this.writeStorage(state);
            if (this.options.onCallTiming)
                for (const call of take)
                    call.timing?.admit();
            for (const { lane, stream, lease } of claimed.splice(0))
                await this.swapLease(lane, stream, lease);
            for (const lane of used) {
                lane.record = state.streams[lane.stream];
                const pending = lane.record.pending;
                this.reduce({ tag: 'IntentPhase', intent: intentBytes(pending.intent), phase: { tag: 'Persisted', value: pending.p } });
            }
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
    // A new lane takes a free stream of this Caller from the directory, else a new one.
    async addLane(state) {
        const ours = new Set([...this.lanes.values()].map(lane => lane.stream));
        for (const n of state.directory) {
            const record = state.streams[n];
            if (ours.has(n) || record.retired || record.pending || !sameCaller(record.caller, this.caller))
                continue;
            const lease = await this.options.storage.lock(streamLock(state, n), false);
            if (!lease)
                continue;
            recover(state, n, false, () => this.options.onRecovered?.({ tag: 'LocallyUnknown' }));
            return this.addLeased(n, state.streams[n], lease);
        }
        let stream;
        do {
            stream = 'pending-' + hex(randomGeneration(), 32);
        } while (Object.hasOwn(state.streams, stream));
        const record = emptyStream(this.caller);
        return this.addLeased(stream, record, await claimStream(this.options.storage, state, undefined, stream, record, true));
    }
    async sendLanes(state, local = []) {
        const { epoch } = this.phase, ready = [], window = this.window;
        if (!window)
            return;
        const room = window.available();
        let count = local.length, bytes = local.reduce((sum, call) => sum + localItemBytes(call.args), 0);
        for (const lane of this.lanes.values()) {
            if (lane.call?.deadlineAt !== undefined && expired(lane.call, this.clock.now()))
                await this.drop(lane.call, {}, state);
            const pending = lane.record.pending;
            if (!pending || lane.connectDenied || (this.phase.tag === 'Ready' &&
                (this.phase.attempts.get(lane.id)?.attempt.tag ?? 'Idle') !== 'Idle'))
                continue;
            const cost = pending.http ? 0 : callItemBytes(pending.args);
            if (cost && (count === callsMax || BigInt(count + 1) > room.calls || BigInt(bytes + cost) > room.bytes ||
                bytes + cost + callHeader > window.frameMax))
                break;
            await this.run({ tag: 'PrepareCall', epoch, lane: lane.id });
            if (!current(this.phase, { epoch }) || !laneOwed(this.phase, lane.id))
                continue;
            ready.push(lane);
            if (cost) {
                count++;
                bytes += cost;
            }
        }
        if (ready.length === 0) {
            if (local.length > 0)
                this.sendCallFrame(epoch, [], local);
            return;
        }
        const prepare = async (state) => {
            if (current(this.phase, { epoch }))
                await this.prepareLanes(state, ready, local, epoch);
        };
        if (state)
            await prepare(state);
        else
            await this.installation(prepare);
    }
    async prepareLanes(state, lanes, local, epoch) {
        const now = this.keyedTime(), wire = this.settings.deadlineMs, margin = futureSlackMs + BigInt(wire) + 1n;
        for (const lane of lanes) {
            let record = state.streams[lane.stream];
            if (!record.sent && record.minter === state.installation &&
                now - record.id.t > this.retention / 2n - margin) {
                const id = this.mint(now);
                record = { ...record, id, next: 0n, pending: { ...record.pending, p: 0n } };
                await this.moveStream(lane, state, streamHex(id), record);
            }
            const pending = record.pending;
            const slot = pending.http ? pending.slot : lane.binding.slot;
            state.streams[lane.stream] = { ...record, sent: true,
                pending: { ...pending, slot, inflight: true, untouched: pending.untouched && !pending.inflight } };
        }
        await this.writeStorage(state);
        const calls = [];
        for (const lane of lanes) {
            const record = lane.record = state.streams[lane.stream], pending = record.pending, id = record.id;
            this.reduce({ tag: 'IntentPhase', intent: intentBytes(pending.intent), phase: { tag: 'Sent', value: pending.p } });
            const delivery = pending.http ? { tag: 'Http', p: pending.p } : { tag: 'WebSocket' };
            // Each send carries its own call's remaining time, so the place refuses or abandons it alone.
            const left = lane.call?.deadlineAt === undefined ? wire : Math.ceil(lane.call.deadlineAt - this.clock.now());
            await this.run({ tag: 'SendCall', epoch, lane: lane.id, delivery });
            if (!current(this.phase, { epoch }))
                continue;
            if (pending.http)
                this.startHttp(lane, pending.http, id, pending.p, record.caller, epoch);
            else
                calls.push({ stream: id, p: pending.p, slot: pending.slot,
                    deadline_ms: Math.max(1, Math.min(wire, left)), arg: pending.args });
        }
        this.sendCallFrame(epoch, calls, local);
    }
    sendCallFrame(epoch, calls, waiting) {
        if (!current(this.phase, { epoch }) || !this.window)
            return;
        const local = [];
        const defaultDeadline = this.settings.deadlineMs;
        for (const call of waiting) {
            if (!this.calls.delete(call))
                continue;
            const remaining = call.deadlineAt === undefined ? defaultDeadline : Math.ceil(call.deadlineAt - this.clock.now());
            if (remaining <= 0) {
                call.resolve(deadlineRefused);
                continue;
            }
            const id = ++this.nextLocal;
            this.local.set(id, call);
            this.reduce({ tag: 'IntentPhase', intent: intentBytes(call.intent), phase: { tag: 'Sent', value: 0n } });
            call.timing?.admit();
            local.push({ id, slot: call.binding.slot, deadline_ms: Math.min(defaultDeadline, remaining), arg: call.args });
        }
        const frame = buildCallFrame(this.window, calls, local);
        if (frame)
            this.writeFrame(frame, epoch);
    }
    startHttp(lane, request, id, p, caller, epoch) {
        const abort = new AbortController();
        lane.abort = abort;
        const complete = (reply) => {
            void this.enqueue(async () => {
                if (!current(this.phase, { epoch }) || !ownsHttp(this.phase, lane.id, p))
                    return;
                lane.abort = undefined;
                if (reply)
                    await this.httpOutcome(lane, p, reply, epoch);
                else
                    await this.retryPending(lane, false, epoch);
            });
        };
        void sendHttp(this.options.http, credential(this.phase), request, id, p, caller, abort.signal).then(complete, () => complete());
    }
    sampleTime(at, retention) {
        this.keyedAt = at;
        this.keyedAtClock = this.clock.now();
        this.retention = retention;
    }
    keyedTime() {
        const at = this.keyedAt + BigInt(Math.max(0, Math.floor(this.clock.now() - this.keyedAtClock)));
        return at > maxU64 ? maxU64 : at;
    }
    mint(t) {
        return { t, n: crypto.getRandomValues(new BigUint64Array(1))[0] };
    }
    async edit(lane, fn, state) {
        const write = async (installation) => {
            const record = { ...installation.streams[lane.stream] };
            fn(record);
            installation.streams[lane.stream] = record;
            await this.writeStorage(installation);
            lane.record = record;
            return true;
        };
        return state ? write(state) : !!await this.installation(write);
    }
    async moveStream(lane, state, stream, record, keepOld = false) {
        await this.swapLease(lane, stream, await replaceStream(this.options.storage, state, lane.stream, stream, record, keepOld));
    }
    async swapLease(lane, stream, lease) {
        const previous = lane.lease;
        lane.stream = stream;
        lane.lease = lease;
        this.watchLease(lane, lease);
        await previous.release();
    }
    // Each attempt these lanes had in flight may have been delivered. A granted one may have run
    // its body, and nothing is stored to dedup a re-send, so its call ends LocallyUnknown and the
    // position stays where it was; any other is re-sent under its key.
    async noteLost(lanes) {
        const lost = lanes.filter(lane => lane.record.pending?.inflight);
        if (lost.length === 0)
            return;
        await this.installation(async (state) => {
            const granted = lost.filter(lane => lane.binding?.kind === 'granted');
            for (const lane of lost) {
                const record = { ...state.streams[lane.stream] };
                if (granted.includes(lane))
                    delete record.pending;
                else
                    record.pending = { ...record.pending, inflight: false, untouched: false };
                state.streams[lane.stream] = record;
            }
            await this.writeStorage(state);
            for (const lane of lost)
                lane.record = state.streams[lane.stream];
            for (const lane of granted)
                this.finish(lane, { tag: 'LocallyUnknown' });
        });
    }
    async remint(lane, at) {
        await this.installation(async (state) => {
            const old = state.streams[lane.stream], pending = old.pending;
            if (!pending?.untouched || pending.remintsLeft !== 1 || old.minter !== state.installation)
                return;
            const id = this.mint(at);
            const record = {
                ...emptyStream(old.caller), id, minter: state.installation,
                pending: { ...pending, p: 0n, inflight: false, remintsLeft: 0 },
            };
            await this.moveStream(lane, state, streamHex(id), record);
            lane.record = record;
            await this.run({ tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id });
        });
    }
    async httpOutcome(lane, p, attempt, epoch) {
        const pending = lane.record.pending;
        if (pending?.p !== p || !pending.http || !pending.inflight)
            return;
        const { refusal, at, retention, ...reply } = attempt;
        if (at !== undefined)
            this.sampleTime(at, retention ?? this.retention);
        const verdict = httpVerdict(reply, refusal);
        switch (verdict.tag) {
            case 'CredentialLost':
                // Nothing was recorded, so the call stays pending, not in flight, for the same Caller
                // after a fresh credential binds.
                await this.edit(lane, record => { record.pending = { ...record.pending, inflight: false }; });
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
                const outcome = { tag: 'Returned', value: new TextEncoder().encode(JSON.stringify(reply)) };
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
    async retryPending(lane, proven, epoch = this.phase.epoch) {
        if (!proven)
            await this.noteLost([lane]);
        else
            await this.edit(lane, record => { record.pending = { ...record.pending, inflight: false }; });
        if (!lane.record.pending)
            return;
        await this.run({ tag: 'RetryCall', epoch, lane: lane.id });
        if (lane.call && expired(lane.call, this.clock.now()))
            await this.drop(lane.call, {});
    }
    // Settles many lanes' answers in one storage write.
    async completeCalls(done) {
        if (done.length === 0)
            return;
        await this.installation(async (state) => {
            for (const completion of done)
                settle(state, completion);
            await this.writeStorage(state, done);
            for (const { lane, outcome, http, deliveryVersion } of done) {
                const intent = lane.record.pending?.intent;
                lane.record = state.streams[lane.stream];
                if (http && !lane.call && this.options.onHttpRecovered) {
                    await this.run({ tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id });
                    this.options.onHttpRecovered(http);
                }
                else
                    this.finish(lane, outcome, deliveryVersion, intent);
                if (lane.record.retired)
                    await this.dropLane(lane);
            }
        });
    }
    async finishRefusal(lane, refusal, deliveryVersion) {
        if (lane.record.pending.untouched)
            await this.completeCalls([{ lane, outcome: { tag: 'Refused', value: refusal }, advance: false, deliveryVersion }]);
        else
            await this.retire(lane, 'LocallyUnknown');
    }
    async outcomes(rows, deliveryVersion) {
        await this.completeCalls(storedAnswers(this.lanes.values(), rows, deliveryVersion));
        for (const row of rows) {
            const lane = owner(this.lanes.values(), row);
            if (!lane)
                continue;
            const pending = lane.record.pending, outcome = row.outcome;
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
                            this.sampleTime(refusal.value, this.retention);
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
    finishLocal(id, outcome, deliveryVersion) {
        const call = this.local.get(id);
        if (!call)
            return;
        this.local.delete(id);
        this.publications.record({ call, fate: { intent: call.intent, outcome, ...(deliveryVersion !== undefined && { deliveryVersion }) } });
    }
    finish(lane, outcome, deliveryVersion, storedIntent = lane.record.pending?.intent) {
        void this.run({ tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id });
        const call = lane.call;
        const intent = call?.intent ?? storedIntent ?? (this.intentPrefix | ++this.nextIntent);
        lane.call = undefined;
        lane.binding = undefined;
        this.publications.record({ call, fate: { intent, outcome, ...(deliveryVersion !== undefined && { deliveryVersion }) } });
    }
    // A stream whose history is gone ends its own call and lane; the client and other lanes go on.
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
    async dropLane(lane) {
        this.lanes.delete(lane.id);
        if (lane.retry !== undefined)
            this.clock.clear(lane.retry);
        lane.abort?.abort();
        await lane.lease.release();
    }
    // `lane` sent the mismatching request: its call learns why, and every other call is unknown.
    async fence(outcome, lane, epoch = this.phase.epoch, deliveryVersion) {
        await this.installation(async (state) => {
            if (!current(this.phase, { epoch }))
                return;
            await this.writeStorage(fresh(state.installation));
            if (lane?.record.pending && outcome === 'RequestMismatch') {
                this.finish(lane, { tag: 'Refused', value: { tag: 'RequestMismatch' } }, deliveryVersion);
                delete lane.record.pending;
            }
            await this.run({ tag: 'Stop', state: 'Fenced', outcome: 'LocallyUnknown' });
        });
    }
    subscribe(want, args, decode) {
        return this.subscriptions.subscribe(want, args, decode);
    }
    subscribeEvent(want, topic, payload, codec) {
        if (resolveBinding(this.wants, this.kinds, want)?.kind !== 'event')
            throw new ClientError('UnknownEvent');
        return this.subscriptions.subscribe(want, topic, codec, payload);
    }
    room(want, args, handlers, decode, live) {
        return this.subscriptions.room(want, args, handlers, decode, live);
    }
    roomFrame(frame) {
        if (frame.tag !== 'Set' && frame.tag !== 'Send')
            return;
        const { effects } = this.reduce({ tag: 'Host', value: frame });
        for (const { operation, request } of effects) {
            if (request.tag === 'Send')
                this.writeFrame(request.value, this.phase.epoch, operation);
        }
    }
    subscribeAll() {
        return this.subscriptions.sendPending(() => this.phase.tag === 'Ready', sub => this.reduce({ tag: 'Host', value: { tag: 'Subscribe', values: [sub.handle, sub.want, sub.args] } }).effects[0], (frame, operation) => this.send(frame, this.phase.epoch, operation), () => this.incompatible(1008));
    }
    writeFrame(frame, epoch, operation) {
        if (!this.socket || !current(this.phase, { epoch }))
            return;
        operation ??= this.request({ tag: 'Send', value: frame });
        try {
            this.socket.send((this.options.frame ?? protocolFrame).encode(frame));
            void this.complete(operation, { tag: 'Done' });
        }
        catch {
            void this.complete(operation, { tag: 'Failed', value: 'transport send failed' });
            void this.run({ tag: 'Transient', epoch });
        }
    }
    async send(frame, epoch, operation) {
        await this.installation(async () => {
            if (current(this.phase, { epoch }))
                this.writeFrame(frame, epoch, operation);
        });
    }
    async close() {
        this.removeBrowserWake?.();
        this.removeBrowserWake = undefined;
        await this.enqueue(async () => {
            await this.apply({ tag: 'Host', value: { tag: 'Close' } });
            if (this.kernel.lease !== undefined) {
                const operation = this.request({ tag: 'Storage', value: { tag: 'Release', value: this.kernel.lease } });
                for (const lane of this.lanes.values())
                    await lane.lease.release();
                await this.complete(operation, { tag: 'Done' });
            }
            else {
                for (const lane of this.lanes.values())
                    await lane.lease.release();
            }
        });
    }
}
