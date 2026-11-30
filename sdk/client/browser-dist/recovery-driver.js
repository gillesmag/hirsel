import { CorruptState, fresh, intact, sameCaller, } from './persistence.js';
import { intentBytes } from './publication-driver.js';
export class RecoveryDriver {
    storage;
    scope;
    constructor(storage, scope) {
        this.storage = storage;
        this.scope = scope;
    }
    acquire(wait) {
        return this.storage.lock('install', wait);
    }
    async current(streams, caller) {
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
    streams(lanes, records, caller) {
        const streams = [];
        for (const lane of lanes) {
            const record = records[lane.stream];
            if (!record?.id || !sameCaller(record.caller, caller))
                continue;
            const pending = record.pending;
            streams.push({ stream: record.id, next: record.next, retired: record.retired,
                pending: pending ? { tag: 'Some', value: { intent: intentBytes(pending.intent), order: pending.order,
                        entry: pending.want, arguments: pending.args, phase: { tag: pending.inflight ? 'Sent' : 'Persisted', value: pending.p } } }
                    : { tag: 'None' } });
        }
        return streams;
    }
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
    async patch(streams) {
        try {
            return await this.storage.patch(this.scope, streams);
        }
        catch (error) {
            if (!(error instanceof CorruptState))
                throw error;
            await this.storage.write(fresh(this.scope.installation));
            return false;
        }
    }
}
