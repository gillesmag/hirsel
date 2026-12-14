/**
 * @import {EventTransport, Options, State} from './client-api.js'
 */
import { resolveSettings, ClientError, StorageVersion, WindowRefused, connectionError } from './client-api.js';
export { Behind, ClientError, StorageVersion, SubjectTooLong, WindowRefused } from './client-api.js';
/**
 * @import {Socket} from './browser.js'
 */
import { afterTurn, listenForBrowserWake, openBrowserSocket } from './browser.js';
import { aliasWants, copyWant, indexWants } from './bindings.js';
/**
 * @import {Caller, HttpRequest, Installation, Lease, QueueEdits, Stored, StreamId, StreamRecord} from './persistence.js'
 */
import { applyQueue, claimStream, leaseIdleStream, leaseStreams, sameCaller, emptyStream, fresh, hex, maxU64, randomGeneration, streamHex, replaceStream, RECOVERY_VERSION, u64, validCaller, validHttpRequest } from './persistence.js';
export { CorruptState, RECOVERY_VERSION, intact, validCaller, validHttpRequest } from './persistence.js';
/**
 * @import {CallOptions, Sub, Subscription, SubscriptionCodec} from './image.js'
 */
/**
 * @import {Item} from './queues.js'
 */
/**
 * @import {Fate, PendingCall, Publication} from './publication.js'
 */
/**
 * @import {LiveRoom, RoomCodec, RoomHandlers} from './room.js'
 */
import { subscribeHttp } from './http-subscribe.js';
/**
 * @import {DecodePayload} from './event.js'
 */
import { intentBytes } from './publication-driver.js';
export { RoomPlayouts } from './room.js';
/**
 * @import {Phase} from './state.js'
 */
import { canReconnect, credential, current, laneOwed, ownsHttp, stableMs } from './state.js';
/**
 * @import {SessionAction} from './kernel.js'
 */
import { admitCallDirect, Frame as protocolFrame, initialState, openRefusal } from './kernel.js';
/**
 * @import {IntentPhase, Open} from './protocol/step.js'
 */
import { callHeader, SendWindow } from './credit.js';
import { LinkProbe } from './round-trip.js';
/**
 * @import {FeedSpec, LocalFeeds} from './local-feed.js'
 */
import { localFeeds } from './local-feed.js';
export { lookup } from './cover.js';
import { subprotocol } from './protocol/frame.js';
// Offered after `subprotocol`. A Place on another wire revision selects it, then sends Close 4405.
const neutralSubprotocol = 'hirsel';
// The fixed prefix of the subprotocol entry that carries a page's credential; the rest of the
// entry is the token in unpadded base64url.
const bearerEntry = 'hirsel.bearer.';
/**
 * @param {Uint8Array} bytes
 * @returns {string}
 */
function base64url(bytes) {
    let binary = '';
    for (let at = 0; at < bytes.length; at += 8192)
        binary += String.fromCharCode(...bytes.subarray(at, at + 8192));
    return btoa(binary).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
}
/**
 * @import {CallItem, Done, Frame, LocalItem, Refusal, Want, WindowWant} from './protocol/frame.js'
 */
/**
 * @import {Outcome} from './outcome.js'
 */
/**
 * @import {Binding, Completion, Lane, QueuedCall, Waiter} from './lanes.js'
 */
import { callStarts, callDemand, callDemandInto, deadlineRefused, expired, indexBindings, owner, pendingFor, loadLanes, mintStream, needsRemint, watchWaiter, readInstallation, recoverLanes, rejectLaneCall, settledRecord, collectAnswers, CallSelection, TypedCall } from './lanes.js';
import { Session } from './session.js';
/**
 * @import {HttpAttempt, HttpReply} from './delivery.js'
 */
import { credentialUsable, httpVerdict, recordHttpRefusal, sendHttp } from './delivery.js';
const futureSlackMs = 300000n;
/**
 * @type {Outcome<Uint8Array>}
 */
const gone = { tag: 'Failed', value: { tag: 'Gone' } };
const noError = () => false;
const emptyBytes = new Uint8Array();
const textEncoder = new TextEncoder();
const httpDecoder = new TextDecoder();
const readHttp = (/**
 * @param {Uint8Array} bytes
 */
(bytes) => (/**
 * @type {HttpReply}
 */
(JSON.parse(httpDecoder.decode(bytes)))));
/**
 * @template R
 * @param {bigint} intent
 * @param {unknown} error
 * @returns {PendingCall<Outcome<R>>}
 */
function refused(intent, error) {
    return Object.assign((/**
     * @type {typeof Promise.reject<Outcome<R>>}
     */
    (Promise.reject))(error), { intent, domainError: noError });
}
/**
 * @extends {Session}
 * @implements {EventTransport}
 */
export class Client extends Session {
    selection = new CallSelection();
    /**
     * @type {WindowWant}
     */
    scratchWant = { calls: 0, byte_count: 0n, head_bytes: 0 };
    /**
     * @type {LocalFeeds}
     */
    feeds = localFeeds(this, this.options.feeds); // attached only by `subscribe` with a `FeedSpec`
    /**
     * @param {Options} options
     * @returns {Promise<Client>}
     */
    static async open(options) {
        if (options.kinds.length !== options.wants.length || options.wants.some((want, i) => (options.kinds[i] === 'transact') !== (want.recovery?.tag === 'Some')) ||
            (options.stubs !== undefined && options.stubs.length !== options.wants.length))
            throw new ClientError('InvalidBindings');
        if (Object.hasOwn(options, 'deadlineMs'))
            throw new RangeError('Unknown client option deadlineMs');
        // A driver that does not hold this version's three record kinds is refused (sdk.md "Storage records").
        if (options.storage.version !== RECOVERY_VERSION)
            throw new StorageVersion(options.storage.version, RECOVERY_VERSION);
        const settings = resolveSettings(options.settings);
        /**
         * @type {Open}
         */
        const config = options.open ?? { required: [{ tag: options.crashDurable ? 'CrashDurable' : 'SessionMemory' }],
            hard: { bytes: 8388608n, work: 1048576n }, reserve: { bytes: 1024n, work: 256n } };
        const lock = await options.storage.lock('install', true);
        if (!lock)
            throw new ClientError('StorageUnavailable');
        /**
         * @type {Array<[string, Lease]>}
         */
        const leased = [];
        try {
            const { state, reset } = await readInstallation(options.storage);
            // A stored intent whose entry the loaded bindings do not name is sent as stored, so its
            // entry joins the Hello and the Place answers for it (CLIENT-SPEC §6 "Entries").
            const wants = options.wants.map(copyWant), kinds = [...options.kinds];
            for (const { want } of Object.values(state.queue))
                if (indexWants(wants)(want) === undefined) {
                    wants.push(copyWant(want));
                    kinds.push('transact');
                }
            const kernel = initialState({ wants: wants.length, hasCredentialSource: options.credential !== undefined }, ['SessionMemory', 'Live', ...(options.storage.durability === 'crash' ? [(/**
                     * @type {const}
                     */
                    ('CrashDurable'))] : [])], wants, { place: textEncoder.encode(options.url), history: intentBytes(state.installation) }, { bytes: BigInt(settings.queueBytes), work: BigInt(settings.queueIntents) });
            const bindingFor = indexBindings(aliasWants(options.wants, kernel.findWant), kinds);
            const refusal = openRefusal(kernel.capabilities, config);
            if (refusal)
                throw new ClientError(refusal.tag);
            const { lanes, lost } = await loadLanes(options, bindingFor, leased, state, reset);
            const client = new this(options, state, wants, bindingFor, lanes, settings, kernel);
            const opened = client.reduce({ tag: 'Host', value: { tag: 'Open', value: config } });
            const { fates, changed } = await client.restore(state, leased);
            if (changed)
                await options.storage.write(state);
            // A new recovery scope keeps no snapshot of the old one (CLIENT-SPEC §6 "Image snapshot").
            if (reset)
                await options.storage.clearImages();
            await lock.release();
            // Calls a previous session left in flight without a stored key end here, in the session stream.
            // A reset installation lost every stored key, so its unknown work has no intent to name.
            for (const intent of lost)
                client.publications.record({ fate: { intent: intent ?? (client.intentPrefix | ++client.nextIntent),
                        outcome: { tag: 'LocallyUnknown' } } });
            for (const fate of fates)
                client.publications.record({ fate });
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
    // Adopts the ownerless queues of the session's Caller and loads `pending` from storage.
    /**
     * @param {Installation} state
     * @param {ReadonlyArray<readonly [string, ...unknown[]]>} leased
     * @returns {Promise<{fates: Fate[]; changed: boolean}>}
     */
    async restore(state, leased) {
        const { edits, restore, fates } = await this.queues.adopt(state, new Set(leased.map(([name]) => name)));
        applyQueue(state.queue, edits);
        for (const lane of this.lanes.values()) {
            const pending = lane.record.pending;
            if (pending && !this.queues.attach(lane))
                this.reduce({ tag: 'Restore', intent: { intent: intentBytes(pending.intent),
                        queue: new Uint8Array(), order: pending.order, entry: pending.want, arguments: pending.args, phase: { tag: 'Persisted', value: pending.p } } });
        }
        for (const intent of restore)
            this.reduce({ tag: 'Restore', intent });
        this.intentsChanged();
        return { fates, changed: Object.keys(edits).length > 0 };
    }
    /** Resolves once the stored installation, queues and retained failures are loaded. It never waits for a connection. */
    /**
     * @returns {Promise<void>}
     */
    whenOpen() {
        return this.state === 'StorageUnavailable' ? Promise.reject(new ClientError('StorageUnavailable')) : Promise.resolve();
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
                    this.socket = this.window = undefined;
                    this.probe?.stop();
                    this.ordered.close();
                    this.absent.clear();
                    this.nextLocal = 0n;
                    for (const [id, call] of this.local) {
                        if (!call.queueItem && !call.queue)
                            void this.finishLocal(id, { tag: 'LocallyUnknown' });
                        else {
                            this.local.delete(id);
                            this.queues.lost(call);
                        }
                    }
                    for (const lane of this.lanes.values()) {
                        lane.abort?.abort();
                        lane.abort = undefined;
                    }
                    socket?.close();
                    void this.complete((/**
                     * @type {import("./kernel.js").StepEffect}
                     */
                    (action.effect)).operation, { tag: 'Done' });
                    break;
                }
                case 'OpenSocket':
                    this.openSocket((/**
                     * @type {import("./kernel.js").StepEffect}
                     */
                    (action.effect)).operation, epoch);
                    break;
                case 'SendHello': {
                    const { request, operation } = (/**
                     * @type {import("./kernel.js").StepEffect}
                     */
                    (action.effect));
                    if (request.tag !== 'Send' || request.value.tag !== 'Hello')
                        break;
                    this.helloWant = request.value.values[1];
                    await this.installation(async () => this.writeFrame(request.value, epoch, operation));
                    break;
                }
                case 'RefreshCredential': {
                    const operation = (/**
                     * @type {import("./kernel.js").StepEffect}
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
                     * @type {import("./kernel.js").StepEffect}
                     */
                    (action.effect)).operation);
                    break;
                case 'ReadWelcomeClock':
                    await this.complete(action.effect.operation, { tag: 'Time', value: BigInt(Math.floor(this.clock.now())) });
                    break;
                case 'QueueControl':
                    await this.ordered.control(action.frame);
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
                    // An ask the session did not answer is sent again; the read changes nothing.
                    if (action.effect?.request.tag === 'Send')
                        await this.send(action.effect.request.value, epoch, action.effect.operation);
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
                    this.queues.rejectDispatched(connectionError(this.phase, action.code));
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
        // The neutral entry lets a Place on another wire revision answer Close 4405 instead of HTTP 400.
        // A page cannot set a header on its WebSocket upgrade, so the credential is one more
        // offered subprotocol entry (RUNNER-SPEC "Upgrade credential"). The Place selects only
        // the wire revision.
        const token = credential(this.phase);
        const offered = token ? [subprotocol, neutralSubprotocol, bearerEntry + base64url(token)] : [subprotocol, neutralSubprotocol];
        try {
            socket = (this.options.socket ?? openBrowserSocket)(this.options.url, offered);
        }
        catch {
            void this.apply({ tag: 'Lost', values: [attempt, 1006] });
            return;
        }
        this.socket = socket;
        socket.binaryType = 'arraybuffer';
        socket.onopen = () => {
            this.enqueueVoid(() => {
                if (current(this.phase, { epoch }))
                    this.reduce({ tag: 'Demand', value: this.callDemand() });
                return this.complete(attempt, { tag: 'Done' });
            });
        };
        const { hard, reserve } = (/**
         * @type {Open}
         */
        (this.kernel.open));
        const receive = this.inbox.receiver(epoch, this.frameCodec, hard.bytes - reserve.bytes, {
            schedule: drain => { this.enqueueVoid(drain); },
            capacity: bytes => { this.enqueueVoid(() => this.publications.rawCapacity(bytes, epoch)); },
            frame: frame => this.advance({ tag: 'Received', values: [attempt, frame] }),
            credit: this.plainReduce ? (wireEpoch, calls, byteCount, shareCalls, shareBytes) => {
                if (this.kernel.attempt !== attempt || (this.phase.tag !== 'Ready' && this.phase.tag !== 'Placing'))
                    return false;
                if (this.window?.applyRaw(wireEpoch, calls, byteCount, shareCalls, shareBytes))
                    this.schedulePump();
                return true;
            } : undefined,
            invalid: () => this.incompatible(1007, epoch),
            settle: frames => this.publications.receiveAdjacent(frames, epoch),
        });
        const probe = this.probe = new LinkProbe(this.clock, this.frameCodec, bytes => socket.send(bytes));
        let open = true;
        socket.onmessage = event => { if (open && this.phase.epoch === epoch && !probe.receive(event.data))
            receive(event); };
        socket.onclose = ({ code }) => {
            open = false;
            probe.stop();
            // A send that was waiting for the installation lock must not reach a closed socket.
            if (this.socket === socket)
                this.socket = undefined;
            // The images clear in the turn that observes the close. The loss itself is ordered
            // after the frames this socket delivered before it.
            if (current(this.phase, { epoch })) {
                this.reduce({ tag: 'RetireInstances' });
                this.publications.invalidate();
                for (const sub of this.subscriptions.entries)
                    this.restoreImage(sub, true);
            }
            this.enqueueVoid(() => this.apply({ tag: 'Lost', values: [attempt, code] }));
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
        if (!sameCaller(previous, caller)) {
            await this.installation(async (state) => {
                if (!current(this.phase, { epoch }))
                    return;
                // No snapshot of the last bound Caller outlives the change (CLIENT-SPEC §6 "Image snapshot").
                await this.snapshots.clear();
                const lanes = [...this.lanes.values()];
                if (previous && (previous.issuer !== 1 || caller.issuer !== 1)) {
                    await this.switchCaller(state, caller);
                    return;
                }
                state.caller = caller;
                if (previous) {
                    this.publications.emit({ tag: 'Gap', handles: [], events: [], fates: [], scopeChanged: true });
                    // The new Caller owns none of these streams: retire them all and go on with one fresh stream.
                    for (const { stream } of lanes)
                        state.streams[stream] = { ...state.streams[stream], retired: true };
                    for (const queue of this.queues.owned()) {
                        if (queue.stream)
                            state.streams[queue.stream] = { ...state.streams[queue.stream], retired: true };
                    }
                    const moved = this.queues.move(caller);
                    applyQueue(state.queue, moved.edits);
                    const [first, ...rest] = lanes, record = emptyStream(caller);
                    await this.moveStream(first, state, 'pending-' + hex(randomGeneration(), 32), record, true);
                    moved.applied();
                    // Publish the committed stream even if the transport went away during the write.
                    for (const lane of lanes)
                        if (lane.record.pending)
                            this.finish(lane, { tag: 'LocallyUnknown' });
                    for (const lane of rest)
                        await this.dropLane(lane);
                    this.pendingLanes.replace(first, record);
                }
                else {
                    for (const lane of lanes)
                        state.streams[lane.stream] = { ...lane.record, caller };
                    const bound = this.queues.bind(caller);
                    applyQueue(state.queue, bound.edits);
                    this.caller = caller;
                    await this.writeStorage(state);
                    bound.applied();
                    for (const lane of lanes)
                        this.pendingLanes.replace(lane, state.streams[lane.stream]);
                }
                this.caller = caller;
            });
        }
        if (!current(this.phase, { epoch }))
            return;
        this.release.observe(frame.values[5], this.options, () => current(this.phase, { epoch }) && this.phase.tag !== 'Closed');
        this.keyed.sample(now, retention);
        this.pendingLanes.reprice(frameMax, this.lanes.values());
        this.ordered.open(frame.values[10], frame.values[11], frame.values[12]);
        this.window = new SendWindow(wireEpoch, grant, frameMax, frame.values[12].item_bytes, Number(frame.values[4] > 0xffffffffn ? 0xffffffffn : frame.values[4]), this.helloWant);
        await this.complete(acquire, { tag: 'Acquired', values: [acquire, {
                    generation: acquire, streams: this.recovery.streams(this.lanes.values(), Object.fromEntries([...this.lanes.values()].map(lane => [lane.stream, lane.record])), this.caller),
                }] });
    }
    // A Welcome named another Caller. The intents and streams of the previous one stay in storage
    // untouched, and the session goes on with the new Caller's own (CLIENT-SPEC §6 "Caller").
    /**
     * @param {Installation} state
     * @param {Caller} caller
     * @returns {Promise<void>}
     */
    async switchCaller(state, caller) {
        const error = new ClientError('CallerChanged');
        this.publications.emit({ tag: 'Gap', handles: [], events: [], fates: [], scopeChanged: true });
        for (const call of this.calls)
            call.reject(error);
        this.calls.clear();
        for (const lane of [...this.lanes.values()]) {
            rejectLaneCall(lane, error);
            await this.dropLane(lane);
        }
        this.queues.rejectDispatched(error);
        await this.queues.release(error);
        this.reduce({ tag: 'Forget' });
        state.caller = this.caller = caller;
        const leased = await leaseStreams(this.options.storage, state);
        if (leased.length === 0)
            throw new Error('stream lease unavailable');
        /**
         * @type {bigint[]}
         */
        const lost = [];
        for (const [stream, lease, binding] of recoverLanes(state, leased, this.bindingFor, intent => lost.push(intent)).lanes)
            this.addLeased(stream, state.streams[stream], lease, binding);
        const { fates } = await this.restore(state, leased);
        await this.writeStorage(state);
        for (const intent of lost)
            this.publications.record({ fate: { intent, outcome: { tag: 'LocallyUnknown' } } });
        for (const fate of fates)
            this.publications.record({ fate });
    }
    /** Deletes a retained intent. Rejects with `ClientError('NotRetained')` for any other. */
    /**
     * @param {bigint} intent
     * @returns {Promise<void>}
     */
    acknowledge(intent) {
        return this.enqueue(() => this.queues.acknowledge(intent));
    }
    /**
     * @param {(unit: Publication) => void} listener
     * @returns {() => void}
     */
    observe(listener) {
        return this.publications.observe(listener);
    }
    /**
     * Asks the Place for the latest completed position of the Caller's `stream`. The answer is
     * published as a `Latest` unit. One ask is outstanding at a time: a second throws
     * `ClientError('LatestOutstanding')`.
     */
    /**
     * @param {StreamId} stream
     * @returns {void}
     */
    latest(stream) {
        const { refusal, effects } = this.reduce({ tag: 'Host', value: { tag: 'Latest', value: stream } });
        if (refusal.tag === 'Some')
            throw new ClientError('LatestOutstanding');
        for (const { operation, request } of effects) {
            if (request.tag === 'Send')
                void this.send(request.value, this.phase.epoch, operation);
        }
    }
    /**
     * @param {number} epoch
     * @returns {Promise<void>}
     */
    async startSession(epoch) {
        for (const lane of [...this.lanes.values()]) {
            if (lane.record.pending)
                this.pendingLanes.candidates.add(lane);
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
        return this.queueCall(want, args, decode, options);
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
        return this.queueCall(want, emptyBytes, readHttp, undefined, { ...request });
    }
    /**
     * @template R
     * @param {Want} want
     * @param {Uint8Array} args
     * @param {(bytes: Uint8Array) => R} decode
     * @param {CallOptions} [options]
     * @param {HttpRequest} [http]
     * @returns {PendingCall<Outcome<R>>}
     */
    queueCall(want, args, decode, options, http) {
        const signal = options?.signal, key = options?.queue ?? '';
        const intent = this.intentPrefix | ++this.nextIntent;
        const binding = http ? undefined : this.bindingFor(want);
        // A transact call is a stored intent: it is accepted with or without a transport.
        const stored = binding?.kind === 'transact';
        if (stored && options?.queue !== undefined && (typeof key !== 'string' || key === '' || (key.length > 21 && (key.length > 64 || textEncoder.encode(key).length > 64))))
            throw new RangeError('SDK call option queue must be a string of 1 through 64 UTF-8 bytes');
        if (signal?.aborted)
            return (/**
             * @type {typeof refused<R>}
             */
            (refused))(intent, signal.reason);
        if (stored ? this.state === 'Closed' || this.state === 'Fenced' || this.state === 'StorageUnavailable' : !credentialUsable(this.state))
            return (/**
             * @type {typeof refused<R>}
             */
            (refused))(intent, connectionError(this.phase, this.state));
        if (!http && !binding)
            return (/**
             * @type {typeof refused<R>}
             */
            (refused))(intent, new ClientError('UnknownWant'));
        const deadlineMs = options?.deadlineMs ?? (stored || this.state === 'Ready' ? undefined : this.settings.deadlineMs);
        if (deadlineMs !== undefined && (!Number.isSafeInteger(deadlineMs) || deadlineMs < 0 || deadlineMs > 4294967295))
            return (/**
             * @type {typeof refused<R>}
             */
            (refused))(intent, new ClientError('InvalidDeadline'));
        const entry = binding ? this.wants[binding.slot] : want;
        const queueBytes = stored ? this.queues.tokenBytes(key) : emptyBytes;
        /**
         * @type {import('./protocol/step.js').PendingIntent}
         */
        let admitted;
        if (this.plainReduce) {
            const direct = admitCallDirect(this.kernel, intent, entry, !binding, args, queueBytes);
            if (typeof direct === 'string')
                return (/**
                 * @type {typeof refused<R>}
                 */
                (refused))(intent, new ClientError(direct === 'Capacity' ? 'CallQueueFull' : direct));
            admitted = direct;
        }
        else {
            const wire = stored ? deadlineMs : deadlineMs ?? this.settings.deadlineMs;
            const host = this.reduce({ tag: 'Host', value: { tag: 'Call', values: [intentBytes(intent), entry, args,
                        wire === undefined ? { tag: 'None' } : { tag: 'Some', value: wire }, queueBytes] } }, intent);
            if (host.refusal.tag === 'Some')
                return (/**
                 * @type {typeof refused<R>}
                 */
                (refused))(intent, new ClientError(host.refusal.value.tag === 'Capacity' ? 'CallQueueFull' : host.refusal.value.tag));
            admitted = (/**
             * @type {import("./kernel.js").PendingIntent}
             */
            (host.state.pending.get(intent)));
        }
        const call = new TypedCall(intent, admitted, binding, http, decode);
        const answer = call.answer;
        this.inbox.seal();
        if (stored) {
            ((/**
             * @type {{stored?: Promise<void>}}
             */
            (answer))).stored = this.queues.submit(call, key, admitted.order, deadlineMs, signal);
            this.intentsChanged();
            return answer;
        }
        if (signal || deadlineMs !== undefined)
            watchWaiter(this.clock, this.queues.deadlines, call, signal, deadlineMs, reason => { void this.enqueue(() => this.drop(call, reason)).catch(() => { }); });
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
                await this.finishLocal(id, { tag: 'LocallyUnknown' });
                return;
            }
        const lane = [...this.lanes.values()].find(lane => lane.call === call);
        if (!lane)
            return;
        const owed = laneOwed(this.phase, lane.id);
        const pending = lane.record.pending, stored = this.queues.item(call);
        if (!owed && pending && !pending.inflight && pending.untouched) {
            // The Place has not admitted this position, so a stored intent ends here with the refusal.
            /**
             * @type {Record<string, Stored | null>}
             */
            const edits = Object.create(null);
            const settled = this.queues.settle(edits, pending.queue, { tag: 'LocalRefusal', value: 'Deadline' });
            if (!await this.edit(lane, record => { delete record.pending; }, locked, edits))
                return;
            if (lane.call !== call)
                return;
            if (settled)
                this.queues.applySettlement(settled, edits);
            lane.call = undefined;
            lane.binding = undefined;
            await this.run({ tag: 'CallFinished', epoch: this.phase.epoch, lane: lane.id });
            end(deadlineRefused);
        }
        else if (stored)
            this.queues.unwait(stored);
        else {
            lane.call = undefined;
            end({ tag: 'LocallyUnknown' }, false);
        }
    }
    /**
     * @param {Item} item
     * @returns {Promise<void>}
     */
    async expire(item) {
        if (item.lane)
            await this.drop(item.call, {});
        else
            this.queues.unwait(item);
    }
    callDemand = () => this.ordered.demand(callDemand(this.pendingLanes, this.lanes.values(), this.local.values(), this.calls), this.window);
    windowCursors = (/**
     * @param {boolean} reporting
     */
    (reporting) => this.ordered.cursors(64, !reporting));
    fillWindowCursors = (/**
     * @param {boolean} reporting
     */
    (reporting) => this.ordered.fillCursors(64, !reporting));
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
            const call = this.queues.waitingCalls(this.calls).find(call => !call.http);
            call?.reject(new WindowRefused(head, max));
            if (call?.queueItem || call?.queue)
                await this.queues.refuse(call, 'WindowRefused');
            else if (call)
                this.calls.delete(call);
        }
        this.schedulePump();
    }
    /**
     * @returns {void | Promise<void>}
     */
    pump() {
        if (this.phase.tag !== 'Ready' || !this.window)
            return;
        const { epoch } = this.phase, window = this.window;
        if (this.queues.deadlines.dueClock(this.clock))
            return this.queues.sweep().then(() => this.pumpAfterSweep(epoch, window));
        return this.pumpAfterSweep(epoch, window);
    }
    /**
     * @param {number} epoch
     * @param {SendWindow} window
     * @returns {void | Promise<void>}
     */
    pumpAfterSweep(epoch, window) {
        const done = this.ordered.pump(window);
        return done !== undefined && done instanceof Promise ? done.then(() => this.pumpFinish(epoch, window)) : this.pumpFinish(epoch, window);
    }
    /**
     * @param {number} epoch
     * @param {SendWindow} window
     * @returns {void | Promise<void>}
     */
    pumpFinish(epoch, window) {
        if (this.calls.size !== 0 || this.pendingLanes.candidates.size !== 0 || this.hasExpiredLane())
            return this.pumpLegacy(epoch, window);
        if (this.phase.epoch !== epoch)
            return;
        if (this.plainReduce && this.frameCodec === protocolFrame) {
            const want = this.ordered.demandInto(callDemandInto(this.scratchWant, this.pendingLanes, this.lanes, this.local, this.calls), window);
            const cursors = window.planWindow(want, this.fillWindowCursors);
            if (cursors >= 0)
                this.writeRaw(this.callWriter.encodeWindow(window.epoch, want.calls, want.byte_count, want.head_bytes, window.nextSend, window.spentByteCount, this.ordered.cursorBuffer, cursors), epoch);
            return;
        }
        const update = window.request(this.callDemand(), this.windowCursors);
        if (update)
            this.writeFrame(update, epoch);
    }
    /**
     * @returns {boolean}
     */
    hasExpiredLane() {
        const list = this.lanesList;
        for (let i = 0; i < list.length; i++) {
            const call = list[i].call;
            if (call !== undefined && call.deadlineAt !== undefined && expired(call, this.clock.now()))
                return true;
        }
        return false;
    }
    /**
     * @param {number} epoch
     * @param {SendWindow} window
     * @returns {Promise<void>}
     */
    async pumpLegacy(epoch, window) {
        /**
         * @type {QueuedCall[]}
         */
        const queued = [];
        this.calls.appendTo(queued);
        for (const call of queued) {
            if (call.deadlineAt !== undefined && expired(call, this.clock.now()))
                await this.drop(call, {});
            else if (call.binding && this.absent.has(call.binding.slot)) {
                this.calls.delete(call);
                this.publications.record({ fate: { intent: call.intent, outcome: gone }, call });
            }
            else if (!call.http && call.args.length > window.argumentMax) {
                this.calls.delete(call);
                this.publications.reject(call, new WindowRefused(call.args.length, window.argumentMax));
            }
            else if (call.http) {
                const recovered = this.pendingLanes.find(call.want, call.http);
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
        const { ready, stored: take, local, free } = this.selection;
        try {
            this.selection.select(this.pendingLanes.candidates.size > 1 ? this.lanes.values() : this.pendingLanes.candidates, queued.filter(call => call.slotIndex !== undefined), window, this.phase);
            if (!current(this.phase, { epoch }))
                return;
            if (take.length || ready.length) {
                this.queues.selectLanes(take, this.lanes, free);
                const now = this.keyed.now(), age = this.keyed.retention / 2n - futureSlackMs - BigInt(this.settings.deadlineMs) - 1n;
                const send = (/**
                 * @param {Installation} [state]
                 */
                async (state) => {
                    if (take.length && !await this.dispatch(take, free, ready, state))
                        return;
                    if (current(this.phase, { epoch }))
                        await this.prepareLanes(ready, local, epoch, now, age, state);
                });
                if (this.selection.needsDirectory(this.installationId, now, age))
                    await this.installation(send);
                else
                    await this.installationLock(send);
            }
            else if (local.length > 0)
                this.sendCallFrame(epoch, [], local);
        }
        finally {
            this.selection.clear();
        }
        if (!current(this.phase, { epoch }))
            return;
        const update = window.request(this.callDemand(), this.windowCursors);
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
        const queued = this.queues.width;
        if (queued > 1)
            afterTurn(this.enqueuePump);
        else if (this.window) {
            const depth = this.kernel.pending.size - Number(this.kernel.stored.work) + queued;
            const waiting = this.calls.size + this.pendingLanes.unsent + Math.max(0, queued - this.ordered.inFlight);
            this.window.flush(depth === 1 && waiting === 0 ? 0 : depth, this.clock, this.enqueuePump);
        }
        else
            this.enqueuePump();
    }
    enqueuePump = () => { this.enqueueVoid(this.runPump); };
    runPump = () => { this.pumpQueued = false; return this.pump(); };
    /**
     * @param {readonly QueuedCall[]} take
     * @param {readonly (Lane | undefined)[]} free
     * @param {Lane[]} ready
     * @param {Installation} [state]
     * @returns {Promise<boolean | undefined>}
     */
    async dispatch(take, free, ready, state) {
        if (this.phase.tag !== 'Ready')
            return;
        for (const call of take)
            this.calls.delete(call);
        this.reduce({ tag: 'IntentPhases', updates: take.map(({ intent }) => ({ intent, phase: { tag: 'Preparing' } })) });
        /**
         * @type {Array<{lane: Lane; stream: string; lease: Lease}> | undefined}
         */
        let claimed;
        try {
            const start = ready.length;
            /**
             * @type {Record<string, StreamRecord>}
             */
            const edits = {};
            for (let index = 0; index < take.length; ++index) {
                const call = take[index];
                const lane = free[index] ?? await this.addLane((/**
                 * @type {Installation}
                 */
                (state)));
                const before = state?.streams[lane.stream] ?? lane.record;
                if (before.id === undefined) {
                    const id = mintStream(this.keyed.now()), stream = streamHex(id);
                    const record = { ...before, id, minter: this.installationId };
                    record.pending = pendingFor(record, call, this.installationId);
                    (claimed ??= []).push({ lane, stream, lease: await claimStream(this.options.storage, (/**
                         * @type {Installation}
                         */
                        (state)), lane.stream, stream, record, false) });
                }
                else
                    edits[lane.stream] = { ...before, pending: pendingFor(before, call, this.installationId) };
                ready.push(lane);
            }
            if (state) {
                Object.assign(state.streams, edits);
                await this.writeStorage(state);
            }
            else {
                const receipt = this.patchStorage(edits);
                if (receipt !== true && !await receipt) {
                    for (const call of take)
                        this.publications.reject(call, new ClientError('Fenced'));
                    return;
                }
            }
            if (claimed)
                for (const { lane, stream, lease } of claimed)
                    await this.swapLease(lane, stream, lease);
            claimed = undefined;
            /**
             * @type {Array<{intent: bigint; phase: IntentPhase}>}
             */
            const updates = [];
            for (let index = 0; index < take.length; ++index) {
                const lane = ready[start + index], call = take[index];
                lane.call = call;
                lane.binding = call.binding;
                this.queues.bound(call, lane);
                const record = (state?.streams ?? edits)[lane.stream];
                this.pendingLanes.replace(lane, record);
                updates.push({ intent: call.intent, phase: { tag: 'Persisted', value: (/**
                         * @type {import("./persistence.js").Pending}
                         */
                        (record.pending)).p } });
            }
            this.reduce({ tag: 'IntentPhases', updates });
            return true;
        }
        catch (error) {
            if (claimed)
                for (const { lease } of claimed)
                    await lease.release();
            for (const call of take)
                call.reject(error);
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
     * @param {bigint} age
     * @param {Installation} [state]
     * @returns {Promise<void>}
     */
    async prepareLanes(lanes, local, epoch, now, age, state) {
        const wire = this.settings.deadlineMs;
        /**
         * @type {Record<string, StreamRecord>}
         */
        const edits = {};
        let prepared = 0;
        for (let i = 0; i < lanes.length; i++) {
            const lane = lanes[i];
            if (lane.call?.deadlineAt !== undefined && expired(lane.call, this.clock.now())) {
                await this.drop(lane.call, {}, true);
                if (state)
                    state.streams[lane.stream] = lane.record;
            }
            if (!current(this.phase, { epoch }))
                return;
            if (!lane.record.pending)
                continue;
            const prepare = this.advance({ tag: 'Phase', event: { tag: 'PrepareCall', epoch, lane: lane.id } });
            if (prepare)
                await prepare;
            let record = lane.record;
            if (state && needsRemint(record, this.installationId, now, age)) {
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
            prepared++;
        }
        const receipt = prepared === 0 || this.patchStorage(edits);
        if (receipt !== true && !await receipt)
            return;
        /**
         * @type {CallItem[]}
         */
        const calls = [];
        /**
         * @type {Array<{intent: bigint; phase: IntentPhase}>}
         */
        const updates = [];
        for (let i = 0; i < lanes.length; i++) {
            const lane = lanes[i], record = edits[lane.stream];
            if (!record)
                continue;
            const pending = (/**
             * @type {import("./persistence.js").Pending}
             */
            (record.pending)), id = (/**
             * @type {StreamId}
             */
            (record.id));
            this.pendingLanes.replace(lane, record);
            updates.push({ intent: pending.intent, phase: { tag: 'Sent', value: pending.p } });
            const delivery = pending.http ? (/**
             * @type {const}
             */
            ({ tag: 'Http', p: pending.p })) : (/**
             * @type {const}
             */
            ({ tag: 'WebSocket' }));
            // Each send carries its own call's remaining time, so the place refuses or abandons it alone.
            const until = lane.call?.deadlineAt ?? this.queues.deadlineAt(lane.call);
            const left = until === undefined ? wire : Math.ceil(until - this.clock.now());
            const send = this.advance({ tag: 'Phase', event: { tag: 'SendCall', epoch, lane: lane.id, delivery } });
            if (send)
                await send;
            if (!current(this.phase, { epoch }))
                continue;
            this.pendingLanes.candidates.delete(lane);
            if (pending.http)
                this.startHttp(lane, pending.http, id, pending.p, (/**
                 * @type {Caller}
                 */
                (record.caller)), epoch);
            else
                calls.push({ stream: id, p: pending.p, slot: pending.slot,
                    deadline_ms: Math.max(1, Math.min(wire, left)), arg: pending.args, trace: { tag: 'None' } });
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
            const item = this.queues.item(call);
            if (!item && !this.calls.delete(call))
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
            if (item)
                this.queues.sent(item, id);
            updates.push({ intent: call.intent, phase: { tag: 'Sent', value: 0n } });
            local.push({ id, slot: (/**
                 * @type {Binding}
                 */
                (call.binding)).slot, deadline_ms: Math.min(defaultDeadline, remaining), arg: call.args, trace: { tag: 'None' } });
        }
        if (updates.length)
            this.reduce({ tag: 'IntentPhases', updates });
        for (const frame of this.window.frames(callStarts(calls, local), room => this.ordered.cursors(room, false))) {
            this.writeFrame(frame, epoch);
        }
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
     * @param {QueueEdits} [queue]
     * @returns {Promise<boolean>}
     */
    edit(lane, fn, locked = false, queue) {
        const write = async () => {
            const record = { ...lane.record };
            fn(record);
            if (!await this.patchStorage({ [lane.stream]: record }, queue))
                return false;
            this.pendingLanes.replace(lane, record);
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
        this.lanesEpoch++;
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
                this.pendingLanes.replace(lane, edits[lane.stream]);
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
            this.pendingLanes.replace(lane, record);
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
            // The stream advance and the intent's deletion or retention are one write.
            /**
             * @type {Record<string, StreamRecord>}
             */
            const edits = {};
            // The stream advance and the intent's deletion or retention are one write.
            /**
             * @type {Record<string, Stored | null>}
             */
            const queue = Object.create(null);
            /**
             * @type {Item[]}
             */
            const settled = [];
            for (const completion of done) {
                const { lane, outcome, deliveryVersion } = completion;
                edits[lane.stream] = settledRecord(completion);
                const item = this.queues.settle(queue, lane.record.pending?.queue, outcome, deliveryVersion);
                if (item)
                    settled.push(item);
            }
            const receipt = this.patchStorage(edits, queue);
            if (receipt !== true && !await receipt)
                return;
            for (const item of settled)
                this.queues.applySettlement(item, queue);
            for (const { lane, outcome, deliveryVersion } of done) {
                const intent = lane.record.pending?.intent;
                this.pendingLanes.replace(lane, edits[lane.stream]);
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
        /**
         * @type {Completion[]}
         */
        const complete = [];
        collectAnswers(this.streams, rows, deliveryVersion, new Set(), complete, false);
        await this.completeCalls(complete);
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
     * @returns {Promise<void>}
     */
    async finishLocal(id, outcome, deliveryVersion) {
        const call = this.local.get(id);
        if (!call)
            return;
        this.local.delete(id);
        if (call.queueItem || call.queue)
            await this.queues.refuse(call, outcome.tag === 'Abandoned' || outcome.tag === 'InDoubt' ? { tag: 'LocallyUnknown' } : outcome, deliveryVersion);
        else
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
        const call = lane.call, intent = call?.intent ?? storedIntent ?? (this.intentPrefix | ++this.nextIntent);
        lane.call = lane.binding = undefined;
        this.publications.record({ call, fate: { intent, outcome, ...(deliveryVersion !== undefined && { deliveryVersion }) } });
    }
    // A stream whose history is gone ends its own call and lane; the client and other lanes go on.
    /**
     * @param {Lane} lane
     * @param {'LocallyUnknown'} outcome
     * @returns {Promise<void>}
     */
    async retire(lane, outcome) {
        /**
         * @type {Record<string, Stored | null>}
         */
        const edits = Object.create(null);
        const settled = this.queues.settle(edits, lane.record.pending?.queue, { tag: outcome });
        if (!await this.edit(lane, record => {
            record.retired = true;
            if (record.pending)
                record.pending = { ...record.pending, inflight: false, untouched: false };
        }, false, edits))
            return;
        if (settled)
            this.queues.applySettlement(settled, edits);
        this.finish(lane, { tag: outcome });
        await this.dropLane(lane);
    }
    /**
     * @param {Lane} lane
     * @returns {Promise<void>}
     */
    async dropLane(lane) {
        this.removeLeased(lane);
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
            await this.snapshots.clear();
            if (lane?.record.pending && outcome === 'RequestMismatch') {
                this.finish(lane, { tag: 'Refused', value: { tag: 'RequestMismatch' } }, deliveryVersion);
                const { pending, ...record } = lane.record;
                this.pendingLanes.replace(lane, record);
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
     * @param {FeedSpec} [feed]
     * @returns {Subscription<V, Slots, Keys>}
     */
    subscribe(want, args, decode, feed) {
        const { handle, sub, fresh } = this.subscriptions.open(want, args, decode);
        if (feed)
            this.feeds.attach(handle, feed);
        if (fresh)
            this.restoreImage(sub);
        return handle;
    }
    // A stored image (after a transport loss, only a kept one) becomes the interest's image, held and not current, published as one replacement with no Fate unless its own content or a deletion came first.
    /**
     * @param {Sub} sub
     * @returns {void}
     */
    restoreImage(sub, kept = false) {
        void this.snapshots.read(sub, kept).then(found => found && this.enqueue(async () => {
            if (!found.valid())
                return;
            const content = this.subscriptions.restore(sub, found.snapshot, found.cover);
            if (content?.length)
                this.publications.emit({ tag: 'Batch', content, events: [], fates: [] });
        })).catch(() => { });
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
     * @returns {Promise<void>}
     */
    async send(frame, epoch, operation) {
        await this.installation(async () => { if (this.phase.epoch === epoch)
            this.writeFrame(frame, epoch, operation); });
    }
    /**
     * @returns {Promise<void>}
     */
    async close() {
        this.removeBrowserWake?.();
        this.removeBrowserWake = undefined;
        this.feeds.close();
        await this.enqueue(async () => {
            await this.apply({ tag: 'Host', value: { tag: 'Close' } });
            const lease = this.kernel.lease, operation = lease === undefined ? undefined : this.request({ tag: 'Storage', value: { tag: 'Release', value: lease } });
            for (const lane of this.lanes.values())
                await lane.lease.release();
            await this.queues.close();
            if (operation !== undefined)
                await this.complete(operation, { tag: 'Done' });
        });
    }
}
