/**
 * @import {Installation, InstallationScope, Lease, QueueEdits, Storage, StreamEdits} from './persistence.js'
 */
import { CorruptState, fresh, intact, sameCaller, } from './persistence.js';
/**
 * @import {Caller} from './protocol/frame.js'
 */
import { intentBytes } from './publication-driver.js';
/**
 * @import {Lane} from './lanes.js'
 */
/**
 * @import {Completion, DriverRequest, StepEffect, StreamState} from './protocol/step.js'
 */
export class RecoveryDriver {
    storage;
    scope;
    /**
     * @param {Storage} storage
     * @param {InstallationScope} scope
     */
    constructor(storage, scope) {
        this.storage = storage;
        this.scope = scope;
    }
    /**
     * @param {boolean} wait
     * @returns {Promise<Lease | null>}
     */
    acquire(wait) {
        return this.storage.lock('install', wait);
    }
    /**
     * @param {Iterable<string>} streams
     * @param {Caller | null} caller
     * @returns {Promise<Installation | undefined>}
     */
    async current(streams, caller) {
        /**
         * @type {Installation | null}
         */
        let state;
        try {
            state = await this.storage.read();
        }
        catch (error) {
            if (!(error instanceof CorruptState))
                throw error;
            state = null;
        }
        if (!state || !intact(state)) {
            await this.storage.write(fresh(state?.installation));
            return;
        }
        if (state.installation !== this.scope.installation || state.generation !== this.scope.generation)
            return;
        for (const name of streams) {
            const record = state.streams[name];
            if (!record || !sameCaller(record.caller, caller))
                return;
        }
        return state;
    }
    /**
     * @param {Iterable<Lane>} lanes
     * @param {StreamEdits} records
     * @param {Caller | null} caller
     * @returns {StreamState[]}
     */
    streams(lanes, records, caller) {
        /**
         * @type {StreamState[]}
         */
        const streams = [];
        for (const lane of lanes) {
            const record = records[lane.stream];
            if (!record?.id || !sameCaller(record.caller, caller))
                continue;
            const pending = record.pending;
            streams.push({ stream: record.id, next: record.next, retired: record.retired,
                pending: pending ? { tag: 'Some', value: { intent: intentBytes(pending.intent), queue: new Uint8Array(), order: pending.order,
                        entry: pending.want, arguments: pending.args, phase: { tag: pending.inflight ? 'Sent' : 'Persisted', value: pending.p } } }
                    : { tag: 'None' } });
        }
        return streams;
    }
    /**
     * @param {{state: Installation; lease: bigint; streams: StreamState[];
        issue(request: DriverRequest): StepEffect; complete(operation: bigint, completion: Completion): Promise<void>}} input
     * @returns {Promise<void>}
     */
    async commit(input) {
        const { state, lease, streams } = input;
        const effect = input.issue({ tag: 'Storage', value: { tag: 'Persist', value: { lease, streams } } });
        try {
            await this.storage.write(state);
            await input.complete(effect.operation, { tag: 'Done' });
        }
        catch (error) {
            await input.complete(effect.operation, { tag: 'Failed', value: String(error) });
            throw error;
        }
    }
    /**
     * @param {StreamEdits} streams
     * @param {QueueEdits} [queue]
     * @returns {Promise<boolean>}
     */
    async patch(streams, queue = {}) {
        try {
            return await this.storage.patch(this.scope, streams, queue);
        }
        catch (error) {
            if (!(error instanceof CorruptState))
                throw error;
            await this.storage.write(fresh(this.scope.installation));
            return false;
        }
    }
}
