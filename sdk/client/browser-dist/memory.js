import { matchesRecords, matchesScope } from './persistence.js';
export class MemoryStorage {
    installation = null;
    locks = new Map();
    async lock(name, wait) {
        const existing = this.locks.get(name);
        const cell = existing ?? { held: false, queue: [] };
        if (!existing)
            this.locks.set(name, cell);
        if (!cell.held) {
            cell.held = true;
            return this.lease(name, cell);
        }
        if (!wait)
            return null;
        return new Promise(resolve => cell.queue.push(() => resolve(this.lease(name, cell))));
    }
    lease(name, cell) {
        let end;
        const lost = new Promise(resolve => { end = resolve; });
        let released = false;
        return {
            lost,
            release: async () => {
                if (released)
                    return;
                released = true;
                end();
                const next = cell.queue.shift();
                if (next)
                    next();
                else {
                    cell.held = false;
                    this.locks.delete(name);
                }
            },
        };
    }
    async read() {
        return structuredClone(this.installation);
    }
    async write(state) {
        this.installation = structuredClone(state);
    }
    async patch(scope, streams) {
        const state = this.installation;
        if (!state || !matchesScope(state, scope) || !matchesRecords(state, streams))
            return false;
        for (const [name, record] of Object.entries(streams)) {
            state.streams[name] = { ...record, ...(record.pending && { pending: { ...record.pending } }) };
        }
        return true;
    }
}
