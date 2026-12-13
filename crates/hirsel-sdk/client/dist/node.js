// @ts-nocheck
import { execFileSync } from 'node:child_process';
import { hash } from 'node:crypto';
import { constants } from 'node:fs';
import { open, mkdir, readdir, readFile, rename, rm, rmdir, stat, unlink, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { admitImage, applyPatch, applyQueue, CorruptState, decodeState, encodeEdits, encodePatch, encodeState, installationRows, intact, matchesRecords, matchesScope, readInstallationRows, RECOVERY_VERSION, } from './persistence.js';
import { NodeKept } from './node-kept.js';
export { KeptImages } from './kept.js';
export { NodeKept } from './node-kept.js';
const magic = 0x48535731; // HSW1
const headerBytes = 16;
const compactAfterRecords = 128;
const compactAfterBytes = 1024 * 1024;
export class NodeStorage {
    version = RECOVERY_VERSION;
    durability = 'crash';
    directory;
    walPath;
    imagesPath;
    cached;
    // Kept images, present when the host gives a code cache bound for offline releases.
    kept;
    constructor(directory, options = {}) {
        this.directory = resolve(directory);
        this.walPath = join(this.directory, 'state.wal');
        this.imagesPath = join(this.directory, 'images');
        if (options.codeBytesMax !== undefined)
            this.kept = new NodeKept(this.directory, this.imagesPath, options.codeBytesMax);
    }
    async lock(name, wait) {
        const base = join(this.directory, name === 'install' || name === 'kept' ? name + '.lease'
            : name + (name.startsWith('queue-') ? '.lease' : '.stream.lease'));
        const staging = join(this.directory, '.lease-claims');
        await mkdir(staging, { recursive: true, mode: 0o700 });
        for (const candidate of await readdir(staging)) {
            if (await ownerExited(candidate))
                await rm(join(staging, candidate), { recursive: true, force: true });
        }
        const owner = `${process.pid}-${await ownBirth()}-${crypto.randomUUID()}`;
        const claim = join(staging, owner);
        await mkdir(claim, { mode: 0o700 });
        try {
            await writeFile(join(claim, owner), '', { mode: 0o600, flag: 'wx' });
            for (;;) {
                try {
                    await rename(claim, base);
                    break;
                }
                catch (error) {
                    const { code } = error;
                    if (code !== 'EEXIST' && code !== 'ENOTEMPTY')
                        throw error;
                }
                const owners = await readdir(base).catch(missing);
                if (!owners?.length)
                    continue;
                if (owners.length !== 1)
                    throw new Error('Invalid client lease directory');
                const other = owners[0];
                if (await ownerExited(other)) {
                    await unlink(join(base, other)).catch(missing);
                    continue;
                }
                if (!wait)
                    return null;
                await delay(4);
            }
        }
        finally {
            await rm(claim, { recursive: true, force: true });
        }
        let end;
        const lost = new Promise(resolve => { end = resolve; });
        let release;
        return { lost, release: () => release ??= (async () => {
                await unlink(join(base, owner));
                // A contender may have replaced the empty directory since the unlink.
                try {
                    await rmdir(base);
                }
                catch (error) {
                    const { code } = error;
                    if (code !== 'ENOENT' && code !== 'ENOTEMPTY' && code !== 'EEXIST')
                        throw error;
                }
                end();
            })() };
    }
    async read() {
        const journal = await this.load();
        return journal && structuredClone(journal.state);
    }
    async [readInstallationRows](scope) {
        if (this.read !== nodeRead)
            return;
        const journal = await this.load().catch(error => {
            if (error instanceof CorruptState)
                return null;
            throw error;
        });
        const state = journal?.state;
        if (state && matchesScope(state, scope) && intact(state))
            return installationRows(state);
    }
    async load() {
        const stamp = await stat(this.walPath, { bigint: true }).catch(missing);
        const cached = this.cached;
        if (stamp && cached && sameFile(stamp, cached.stamp))
            return cached;
        this.cached = undefined;
        if (!stamp)
            return null;
        const file = await open(this.walPath, 'r');
        try {
            const opened = await file.stat({ bigint: true });
            const journal = replay(await file.readFile(), opened);
            if (BigInt(journal.end) === opened.size)
                this.cached = journal;
            return journal;
        }
        finally {
            await file.close();
        }
    }
    // Writers hold the installation lease across a read/modify/write sequence.
    async write(state) {
        const previous = await this.load().catch(error => {
            if (error instanceof CorruptState)
                return null;
            throw error;
        });
        if (!previous || previous.state.generation !== state.generation ||
            previous.state.installation !== state.installation || previous.state.version !== state.version) {
            await this.checkpoint(structuredClone(state));
            return;
        }
        const frame = encodeFrame(encodePatch(previous.state, state));
        await this.append(previous, frame, () => structuredClone(state));
    }
    // One frame holds the stream records and the stored intents of a bind or a settlement, so a
    // crash keeps both or neither.
    async patch(scope, streams, queue) {
        const previous = await this.load();
        if (!previous || !matchesScope(previous.state, scope) || !matchesRecords(previous.state, streams))
            return false;
        const frame = encodeFrame(encodeEdits(streams, queue));
        await this.append(previous, frame, state => {
            for (const [name, record] of Object.entries(streams)) {
                state.streams[name] = { ...record, ...(record.pending && { pending: { ...record.pending } }) };
            }
            // A stored record is replaced whole and never edited in place, so the journal keeps it as given.
            applyQueue(state.queue, queue);
            return state;
        });
        return true;
    }
    // One file per snapshot, named by the SHA-256 digest of its key. A snapshot is not part of any
    // settlement: it is renamed into place without a sync, and a torn one reads as absent. The
    // files' modification times give the store order.
    async image(key) {
        const bytes = await readFile(join(this.imagesPath, imageFile(key))).catch(missing);
        return bytes && new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    }
    async putImage(key, snapshot, bytesMax) {
        await mkdir(this.imagesPath, { recursive: true, mode: 0o700 });
        const index = { seq: 0, entries: {} }, files = [];
        for (const name of await readdir(this.imagesPath)) {
            if (!/^[0-9a-f]{64}$/.test(name))
                continue;
            const found = await stat(join(this.imagesPath, name), { bigint: true }).catch(missing);
            if (found)
                files.push([name, found]);
        }
        files.sort(([a, x], [b, y]) => x.mtimeNs < y.mtimeNs ? -1 : x.mtimeNs > y.mtimeNs ? 1 : a < b ? -1 : 1);
        for (const [name, found] of files)
            index.entries[name] = [Number(found.size), ++index.seq];
        // Kept bytes are charged first: an ordinary snapshot never displaces a pin.
        const room = bytesMax - (await this.kept?.bytes() ?? 0);
        const name = imageFile(key), { store, evict } = admitImage(index, name, snapshot.length, room);
        for (const old of evict)
            await unlink(join(this.imagesPath, old)).catch(missing);
        if (!store)
            return;
        const temporary = join(this.imagesPath, `.image-${process.pid}-${crypto.randomUUID()}`);
        try {
            await writeFile(temporary, snapshot, { mode: 0o600, flag: 'wx' });
            await rename(temporary, join(this.imagesPath, name));
        }
        catch (error) {
            await unlink(temporary).catch(() => { });
            throw error;
        }
    }
    async clearImages() {
        await rm(this.imagesPath, { recursive: true, force: true });
    }
    async append(previous, frame, committed) {
        const journal = previous.records >= compactAfterRecords || previous.deltaBytes >= compactAfterBytes
            ? await this.checkpoint(previous.state) : previous;
        // A process can die after renaming a checkpoint and before syncing its directory.
        // Publish that name before appending the first new mutation to a checkpoint we recovered.
        if (!journal.published)
            await this.syncDirectory();
        const file = await open(this.walPath, constants.O_WRONLY | constants.O_APPEND);
        try {
            if (BigInt(journal.end) < journal.stamp.size)
                await file.truncate(journal.end);
            await file.writeFile(frame);
            await file.sync();
            const stamp = await file.stat({ bigint: true });
            this.cached = {
                state: committed(journal.state), stamp,
                end: journal.end + frame.length, records: journal.records + 1,
                deltaBytes: journal.deltaBytes + frame.length, published: true,
            };
        }
        finally {
            await file.close();
        }
    }
    async checkpoint(state) {
        const frame = encodeFrame(encodeState(state));
        const temporary = join(this.directory, `.state-${process.pid}-${crypto.randomUUID()}`);
        const file = await open(temporary, 'wx', 0o600).catch(async (error) => {
            if (error.code !== 'ENOENT')
                throw error;
            await mkdir(this.directory, { recursive: true, mode: 0o700 });
            return open(temporary, 'wx', 0o600);
        });
        try {
            await file.writeFile(frame);
            await file.sync();
            // The checkpoint contains every prior committed frame. Either inode is sufficient
            // for recovery until the rename is durable.
            await rename(temporary, this.walPath);
            await this.syncDirectory();
            return this.cached = {
                state, stamp: await file.stat({ bigint: true }),
                end: frame.length, records: 0, deltaBytes: 0, published: true,
            };
        }
        catch (error) {
            await unlink(temporary).catch(() => { });
            throw error;
        }
        finally {
            await file.close();
        }
    }
    async syncDirectory() {
        const directory = await open(this.directory, 'r');
        try {
            await directory.sync();
        }
        finally {
            await directory.close();
        }
    }
}
const nodeRead = NodeStorage.prototype.read;
function missing(error) {
    if (error.code === 'ENOENT')
        return null;
    throw error;
}
const imageFile = (key) => hash('sha256', key, 'hex');
function sameFile(a, b) {
    return a.dev === b.dev && a.ino === b.ino && a.size === b.size && a.ctimeNs === b.ctimeNs && a.mtimeNs === b.mtimeNs;
}
function checksum(payload) {
    return hash('sha256', payload, 'buffer').readUInt32BE();
}
function encodeFrame(text) {
    const length = Buffer.byteLength(text);
    const frame = Buffer.allocUnsafe(headerBytes + length);
    frame.write(text, headerBytes, length);
    frame.writeUInt32BE(magic, 0);
    frame.writeUInt32BE(length, 4);
    frame.writeUInt32BE(~length >>> 0, 8);
    frame.writeUInt32BE(checksum(frame.subarray(headerBytes)), 12);
    return frame;
}
function replay(bytes, stamp) {
    let end = 0, checkpointBytes = 0, records = 0;
    let state;
    while (bytes.length - end >= headerBytes) {
        const length = bytes.readUInt32BE(end + 4);
        if (bytes.readUInt32BE(end) !== magic || bytes.readUInt32BE(end + 8) !== (~length >>> 0) || length === 0) {
            throw new CorruptState('invalid client WAL header');
        }
        const next = end + headerBytes + length;
        if (next > bytes.length)
            break;
        const payload = bytes.subarray(end + headerBytes, next);
        if (bytes.readUInt32BE(end + 12) !== checksum(payload))
            throw new CorruptState('invalid client WAL checksum');
        const text = payload.toString('utf8');
        if (state) {
            applyPatch(state, text);
            records++;
        }
        else {
            state = decodeState(text);
            checkpointBytes = next;
        }
        end = next;
    }
    if (!state)
        throw new CorruptState('missing client WAL checkpoint');
    return { state, stamp, end, records, deltaBytes: end - checkpointBytes, published: records > 0 };
}
async function processBirth(pid) {
    if (process.platform === 'linux') {
        const stat = await readFile(`/proc/${pid}/stat`, 'utf8');
        // comm (field 2) is parenthesized and can itself contain spaces and parentheses.
        const ticks = stat.slice(stat.lastIndexOf(')') + 2).split(' ')[19];
        if (!ticks || !/^\d+$/.test(ticks))
            throw new Error('Invalid process start time');
        bootId ??= (await readFile('/proc/sys/kernel/random/boot_id', 'utf8')).trim();
        return bootId + '.' + ticks;
    }
    if (process.platform === 'darwin') {
        const started = execFileSync('/bin/ps', ['-o', 'lstart=', '-p', String(pid)], {
            encoding: 'utf8', env: { ...process.env, TZ: 'UTC', LC_ALL: 'C' }, stdio: ['ignore', 'pipe', 'pipe'],
        }).trim();
        if (!started)
            throw new Error('Missing process start time');
        return Buffer.from(started).toString('hex');
    }
    throw new Error('NodeStorage leases require Linux or macOS');
}
let bootId;
let birth;
function ownBirth() {
    return birth ??= processBirth(process.pid).catch(error => { birth = undefined; throw error; });
}
function pidState(pid) {
    try {
        process.kill(pid, 0);
        return 'alive';
    }
    catch (error) {
        const { code } = error;
        if (code === 'ESRCH')
            return 'exited';
        if (code === 'EPERM')
            return 'denied';
        throw error;
    }
}
async function ownerExited(owner) {
    const match = /^([1-9][0-9]*)-([a-f0-9.-]+)-([a-f0-9-]{36})$/.exec(owner);
    const pid = Number(match?.[1]);
    if (!match || pid > 0x7fffffff)
        throw new Error('Invalid client lease owner');
    const state = pidState(pid);
    if (state !== 'alive')
        return state === 'exited';
    try {
        return (pid === process.pid ? await ownBirth() : await processBirth(pid)) !== match[2];
    }
    catch (error) {
        const { code } = error;
        if (code === 'EACCES' || code === 'EPERM')
            return false;
        const after = pidState(pid);
        if (after !== 'alive')
            return after === 'exited';
        throw error;
    }
}
