import { ClientError, SubjectTooLong } from './client-api.js';
import { decimalU64, streamHex } from './persistence.js';
export const authorization = (credential) => credential && Array.from(credential, b => String.fromCharCode(b)).join('');
// One delivery of a pending HTTP operation under its idempotency key.
export async function sendHttp(options, credential, request, id, p, caller, signal) {
    const headers = new Headers();
    const auth = authorization(credential);
    if (auth !== undefined)
        headers.set('Authorization', auth);
    if (request.body !== undefined)
        headers.set('Content-Type', 'application/json');
    const key = `"${streamHex(id)}.${p}"`;
    headers.set('Idempotency-Key', key);
    headers.set('Hirsel-Expected-Caller', btoa(String.fromCharCode(caller.issuer, caller.subject.length, ...caller.subject)));
    const send = options.fetch ?? globalThis.fetch;
    const result = await send(new URL(request.path, options.url), {
        method: 'POST', headers, body: request.body, redirect: 'error', signal,
    });
    const marker = /^([a-z_]+);key=(.+)$/.exec(result.headers.get('Hirsel-Refused') ?? '');
    return { status: result.status, body: await result.text(),
        committed: result.headers.get('Idempotent-Outcome') === 'committed',
        replayed: result.headers.get('Idempotent-Replayed') === 'true',
        refusal: marker?.[2] === key ? marker[1] : undefined,
        at: decimalU64(result.headers.get('Hirsel-Now')),
        retention: decimalU64(result.headers.get('Hirsel-Retention')) };
}
export function httpVerdict(reply, refusal) {
    // 401: the binding refused or expired the credential before anything was recorded.
    if (!reply.committed && reply.status === 401)
        return { tag: 'CredentialLost' };
    if (reply.committed)
        return { tag: 'Committed' };
    if (reply.status === 403 && reply.body === '')
        return { tag: 'ConnectDenied' };
    if (reply.status === 403 && reply.body === '{"refused":"fenced"}')
        return { tag: 'Fenced' };
    if (reply.status === 422 && refusal === 'request_mismatch')
        return { tag: 'RequestMismatch' };
    // This marker proves only the delivery it answers. A proxy or a supplied
    // fetch implementation may already have sent this key before that delivery.
    if (reply.status === 410 && refusal === 'history_unavailable')
        return { tag: 'HistoryUnavailable' };
    if ((reply.status === 503 && (refusal === 'overloaded' || refusal === 'budget')) ||
        (reply.status === 504 && refusal === 'deadline'))
        return { tag: 'Retry', proven: true };
    if (reply.status === 404 && refusal === 'no_entry')
        return { tag: 'Refused', refusal: { tag: 'NoEntry' } };
    if (reply.status === 403 && refusal === 'not_allowed')
        return { tag: 'Refused', refusal: { tag: 'NotAllowed' } };
    if (reply.status === 400 && refusal === 'subject_too_long') {
        const error = subjectLengthError(reply.body);
        if (error)
            return { tag: 'SubjectTooLong', error };
    }
    if (reply.status === 400 && refusal === 'malformed') {
        const kind = Number(/^\{"refused":"malformed","kind":([0-9]{1,10})\}$/.exec(reply.body)?.[1]);
        if (kind <= 0xffffffff)
            return { tag: 'Refused', refusal: { tag: 'Malformed', value: { kind, at: 0n } } };
    }
    return { tag: 'Retry', proven: false };
}
export function recordHttpRefusal(record, terminal) {
    const pending = record.pending;
    if (!pending)
        return;
    if (terminal && pending.untouched) {
        delete record.pending;
        return;
    }
    record.pending = { ...pending, inflight: false };
    if (terminal)
        record.retired = true;
}
export function subjectLengthError(body) {
    const counts = /^\{"refused":"subject_too_long","limit":([0-9]+),"actual":([0-9]+)\}$/.exec(body);
    if (!counts)
        return;
    const limit = decimalU64(counts[1]), actual = decimalU64(counts[2]);
    if (limit !== undefined && actual !== undefined && actual > limit)
        return new SubjectTooLong(limit, actual);
}
export const credentialUsable = (state) => state === 'Ready' || state === 'Connecting' || state === 'Backoff';
export class HttpAuthority {
    state;
    bytes;
    hasCredential;
    reject;
    schedule;
    authority = new AbortController();
    issued;
    waiters = new Set();
    constructor(state, bytes, hasCredential, reject, schedule) {
        this.state = state;
        this.bytes = bytes;
        this.hasCredential = hasCredential;
        this.reject = reject;
        this.schedule = schedule;
    }
    stateChanged(state) {
        const bytes = this.bytes();
        const previous = this.issued;
        const changed = bytes && previous && (bytes.length !== previous.length ||
            bytes.some((byte, index) => byte !== previous[index]));
        if (changed || !credentialUsable(state))
            this.authority.abort(new ClientError(state));
        if (credentialUsable(state) && this.authority.signal.aborted)
            this.authority = new AbortController();
        if (bytes || !credentialUsable(state))
            this.issued = bytes;
        for (const wake of this.waiters)
            wake();
    }
    async credential(signal) {
        while (true) {
            signal.throwIfAborted();
            if (credentialUsable(this.state()) && (!this.hasCredential || this.bytes()))
                break;
            if (this.state() !== 'CredentialNeeded' && !credentialUsable(this.state()))
                throw new ClientError(this.state());
            await new Promise(resolve => {
                const wake = () => {
                    this.waiters.delete(wake);
                    signal.removeEventListener('abort', wake);
                    resolve();
                };
                this.waiters.add(wake);
                signal.addEventListener('abort', wake, { once: true });
            });
        }
        const authority = this.authority;
        return {
            authorization: authorization(this.bytes()),
            signal: authority.signal,
            refused: (cause, retried) => this.schedule(async () => {
                if (signal.aborted || authority.signal.aborted)
                    return;
                await this.reject(cause, retried);
            }),
        };
    }
}
