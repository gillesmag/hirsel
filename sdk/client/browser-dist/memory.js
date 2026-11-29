import { copyInstallation } from './persistence.js';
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
    async read(records) {
        return this.installation === null ? null : copyInstallation(this.installation, records);
    }
    async write(state, records) {
        this.installation = copyInstallation(state, records);
    }
}
