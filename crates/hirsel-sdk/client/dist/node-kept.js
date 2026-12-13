// @ts-nocheck
import { hash } from 'node:crypto';
import { mkdir, open, readdir, readFile, rename, stat, unlink } from 'node:fs/promises';
import { join } from 'node:path';
import { equal } from './image.js';
import { digestHex } from './kept.js';
const missing = (error) => { if (error.code === 'ENOENT')
    return null; throw error; };
const named = (text) => hash('sha256', text, 'hex');
// A header file that holds no key of its own is listed under its file name behind this mark, so a
// revocation can still delete it.
const unnamed = '\0';
// Kept headers, content and code of one Node installation. Each file is written to a temporary
// name, synced, renamed into place and its directory synced, so a crash leaves the old file or the
// new one. A header file holds its key before the header bytes, since its name is a digest.
export class NodeKept {
    imagesPath;
    codeBytesMax;
    headersPath;
    contentPath;
    codePath;
    policyPath;
    constructor(directory, imagesPath, codeBytesMax) {
        this.imagesPath = imagesPath;
        this.codeBytesMax = codeBytesMax;
        this.headersPath = join(directory, 'kept');
        this.contentPath = join(directory, 'kept-content');
        this.codePath = join(directory, 'kept-code');
        this.policyPath = join(directory, 'kept-policy');
    }
    headerPath(key) {
        return join(this.headersPath, key.startsWith(unnamed) ? key.slice(1) : named(key));
    }
    async header(key) {
        const file = await readFile(this.headerPath(key)).catch(missing);
        if (!file)
            return null;
        const framed = unframe(file);
        // A file whose key does not match its name is no header of `key`; it reads as corrupt.
        return framed && framed[0] === key ? framed[1] : new Uint8Array(0);
    }
    async headers() {
        const out = [];
        for (const name of await list(this.headersPath)) {
            const file = await readFile(join(this.headersPath, name)).catch(missing);
            const framed = file && unframe(file);
            // An unframed file still counts, under its file name, so it is invalidated rather than skipped.
            if (file)
                out.push(framed && named(framed[0]) === name ? framed : [unnamed + name, new Uint8Array(0)]);
        }
        return out;
    }
    async swap(key, expect, next) {
        const current = await this.header(key);
        if (current === null ? expect !== null : expect === null || !equal(current, expect))
            return false;
        const path = this.headerPath(key);
        if (next)
            await durable(this.headersPath, path, frame(key, next));
        else
            await remove(this.headersPath, path);
        return true;
    }
    putContent(digest, bytes) {
        return durable(this.contentPath, join(this.contentPath, digestHex(digest)), bytes);
    }
    content(digest) { return read(join(this.contentPath, digestHex(digest))); }
    contents() { return sizes(this.contentPath); }
    deleteContent(digest) { return remove(this.contentPath, join(this.contentPath, digest)); }
    putCode(digest, bytes) {
        return durable(this.codePath, join(this.codePath, digestHex(digest)), bytes);
    }
    code(digest) { return read(join(this.codePath, digestHex(digest))); }
    codes() { return sizes(this.codePath); }
    deleteCode(digest) { return remove(this.codePath, join(this.codePath, digest)); }
    // The bytes kept records hold: their headers and each content blob.
    async bytes() {
        let total = 0;
        for (const [, header] of await this.headers())
            total += header.length;
        for (const size of (await this.contents()).values())
            total += size;
        return total;
    }
    async evictOrdinary(keep) {
        const files = [];
        let total = 0;
        for (const name of await list(this.imagesPath)) {
            const found = await stat(join(this.imagesPath, name), { bigint: true }).catch(missing);
            if (found) {
                files.push([name, found.mtimeNs, Number(found.size)]);
                total += Number(found.size);
            }
        }
        files.sort((a, b) => a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : a[0] < b[0] ? -1 : 1);
        for (const [name, , size] of files) {
            if (total <= keep)
                break;
            await unlink(join(this.imagesPath, name)).catch(missing);
            total -= size;
        }
    }
    async policy(caller) {
        const file = await readFile(join(this.policyPath, callerName(caller)), 'utf8').catch(missing);
        return file === 'allow' ? 'allow' : 'locked';
    }
    setPolicy(caller, policy) {
        return durable(this.policyPath, join(this.policyPath, callerName(caller)), new TextEncoder().encode(policy));
    }
}
const callerName = (caller) => named(`${caller.issuer}.${digestHex(caller.subject)}`);
function frame(key, header) {
    const name = new TextEncoder().encode(key), out = new Uint8Array(4 + name.length + header.length);
    new DataView(out.buffer).setUint32(0, name.length);
    out.set(name, 4);
    out.set(header, 4 + name.length);
    return out;
}
function unframe(file) {
    if (file.length < 4)
        return null;
    const length = new DataView(file.buffer, file.byteOffset, file.byteLength).getUint32(0);
    if (4 + length > file.length)
        return null;
    return [new TextDecoder().decode(file.subarray(4, 4 + length)), new Uint8Array(file.subarray(4 + length))];
}
async function read(path) {
    const file = await readFile(path).catch(missing);
    return file && new Uint8Array(file.buffer, file.byteOffset, file.byteLength);
}
async function list(directory) {
    return ((await readdir(directory).catch(missing)) ?? []).filter(name => /^[0-9a-f]{64}$/.test(name));
}
async function sizes(directory) {
    const out = new Map();
    for (const name of await list(directory)) {
        const found = await stat(join(directory, name)).catch(missing);
        if (found)
            out.set(name, found.size);
    }
    return out;
}
async function syncDirectory(directory) {
    const handle = await open(directory, 'r');
    try {
        await handle.sync();
    }
    finally {
        await handle.close();
    }
}
async function durable(directory, path, bytes) {
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const temporary = join(directory, `.kept-${process.pid}-${crypto.randomUUID()}`);
    const file = await open(temporary, 'wx', 0o600);
    try {
        await file.writeFile(bytes);
        await file.sync();
    }
    catch (error) {
        await file.close();
        await unlink(temporary).catch(() => { });
        throw error;
    }
    await file.close();
    await rename(temporary, path);
    await syncDirectory(directory);
}
async function remove(directory, path) {
    if (await unlink(path).then(() => true, missing))
        await syncDirectory(directory);
}
