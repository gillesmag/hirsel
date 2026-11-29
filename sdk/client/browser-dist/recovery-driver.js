import { CorruptState, fresh, intact, replaceRecords, sameCaller, } from './persistence.js';
import { codecFate, intentBytes } from './publication-driver.js';
export class RecoveryDriver {
    storage;
    installation;
    generation;
    constructor(storage, installation, generation) {
        this.storage = storage;
        this.installation = installation;
        this.generation = generation;
    }
    acquire(wait) {
        return this.storage.lock('install', wait);
    }
    async current(streams, caller) {
        let state;
        try {
            state = await this.storage.read(replaceRecords);
        }
        catch (error) {
            if (!(error instanceof CorruptState))
                throw error;
            state = null;
        }
        if (!state || !intact(state)) {
            await this.storage.write(fresh(state?.installation), replaceRecords);
            return;
        }
        if (state.installation !== this.installation || state.generation !== this.generation)
            return;
        for (const name of streams) {
            const record = state.streams[name];
            if (!record || !sameCaller(record.caller, caller))
                return;
        }
        return state;
    }
    async write(effect, transaction) {
        const request = effect.request;
        if (request.tag !== 'Storage' || (request.value.tag !== 'Persist' && request.value.tag !== 'Settle'))
            throw new TypeError('Expected a storage write request');
        await this.storage.write(transaction, replaceRecords);
        return { tag: 'Done' };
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
        const { state, settlements, lease, streams } = input;
        const payload = { lease, streams };
        const request = settlements ? { tag: 'Settle', values: [payload, settlements.flatMap(row => {
                    const pending = row.lane.record.pending;
                    return pending ? [codecFate({ intent: pending.intent, outcome: row.outcome, deliveryVersion: row.deliveryVersion })] : [];
                })] } : { tag: 'Persist', value: payload };
        const effect = input.issue({ tag: 'Storage', value: request });
        try {
            await input.complete(effect.operation, await this.write(effect, state));
        }
        catch (error) {
            await input.complete(effect.operation, { tag: 'Failed', value: String(error) });
            throw error;
        }
    }
}
