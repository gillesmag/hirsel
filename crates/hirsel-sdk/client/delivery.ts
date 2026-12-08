import {ClientError, SubjectTooLong, type State} from './client-api.js';
import {decimalU64, streamHex, type Caller, type HttpRequest, type StreamId, type StreamRecord} from './persistence.js';
import type {Refusal} from './protocol/frame.js';

// `position` is the opaque HTTP B-13 position of a committed write or a holder read.
export interface HttpReply { status: number; body: string; applicationError: boolean; committed: boolean; replayed: boolean; position?: string }
export interface HttpAttempt extends HttpReply { refusal?: string; at?: bigint; retention?: bigint }
export interface HttpOptions { url: string; fetch?: typeof fetch }
export const authorization = (credential: Uint8Array | undefined) =>
  credential && Array.from(credential, b => String.fromCharCode(b)).join('');

export function setHttpContentType(headers: Headers, request: HttpRequest): void {
  if (request.body !== undefined) headers.set('Content-Type', request.contentType ?? 'application/json');
}

// One delivery of a pending HTTP operation under its idempotency key.
export async function sendHttp(options: HttpOptions, credential: Uint8Array | undefined, request: HttpRequest,
  id: StreamId, p: bigint, caller: Caller, signal: AbortSignal): Promise<HttpAttempt> {
  const headers = new Headers();
  const auth = authorization(credential);
  if (auth !== undefined) headers.set('Authorization', auth);
  setHttpContentType(headers, request);
  const key = `"${streamHex(id)}.${p}"`;
  headers.set('Idempotency-Key', key);
  headers.set('Hirsel-Expected-Caller', btoa(String.fromCharCode(caller.issuer, caller.subject.length, ...caller.subject)));
  const send = options.fetch ?? globalThis.fetch;
  const result = await send(new URL(request.path, options.url), {
    method: 'POST', headers, body: request.body, redirect: 'error', signal,
  });
  const marker = /^([a-z_]+);key=(.+)$/.exec(result.headers.get('Hirsel-Refused') ?? '');
  return {status: result.status, body: await result.text(),
    applicationError: result.headers.get('Hirsel-Result') === 'error',
    committed: result.headers.get('Idempotent-Outcome') === 'committed',
    replayed: result.headers.get('Idempotent-Replayed') === 'true',
    position: result.headers.get('Hirsel-Position') ?? undefined,
    refusal: marker?.[2] === key ? marker[1] : undefined,
    at: decimalU64(result.headers.get('Hirsel-Now')),
    retention: decimalU64(result.headers.get('Hirsel-Retention'))};
}

// What one HTTP answer proves about its pending call. `proven` retries know this delivery did not run.
export type HttpVerdict =
  | {tag: 'Committed' | 'CredentialLost' | 'ConnectDenied' | 'Fenced' | 'RequestMismatch' | 'HistoryUnavailable'}
  | {tag: 'SubjectTooLong'; error: SubjectTooLong}
  | {tag: 'Retry'; proven: boolean}
  | {tag: 'Refused'; refusal: Refusal};

export function httpVerdict(reply: HttpReply, refusal: string | undefined): HttpVerdict {
  // 401: the binding refused or expired the credential before anything was recorded.
  if (!reply.committed && reply.status === 401) return {tag: 'CredentialLost'};
  if (reply.committed) return {tag: 'Committed'};
  if (reply.status === 403 && reply.body === '') return {tag: 'ConnectDenied'};
  if (reply.status === 403 && reply.body === '{"refused":"fenced"}') return {tag: 'Fenced'};
  if (reply.status === 422 && refusal === 'request_mismatch') return {tag: 'RequestMismatch'};
  // This marker proves only the delivery it answers. A proxy or a supplied
  // fetch implementation may already have sent this key before that delivery.
  if (reply.status === 410 && refusal === 'history_unavailable') return {tag: 'HistoryUnavailable'};
  if ((reply.status === 503 && (refusal === 'overloaded' || refusal === 'budget')) ||
      (reply.status === 504 && refusal === 'deadline')) return {tag: 'Retry', proven: true};
  if (reply.status === 404 && refusal === 'no_entry') return {tag: 'Refused', refusal: {tag: 'NoEntry'}};
  if (reply.status === 403 && refusal === 'not_allowed') return {tag: 'Refused', refusal: {tag: 'NotAllowed'}};
  if (reply.status === 429 && refusal === 'room_membership_quota') {
    const limit = Number(/^\{"refused":"room_membership_quota","limit":([0-9]{1,10})\}$/.exec(reply.body)?.[1]);
    if (limit <= 0xffffffff) return {tag: 'Refused', refusal: {tag: 'RoomMembershipQuota', value: limit}};
  }
  if (reply.status === 400 && refusal === 'subject_too_long') {
    const error = subjectLengthError(reply.body);
    if (error) return {tag: 'SubjectTooLong', error};
  }
  if (reply.status === 400 && refusal === 'malformed') {
    const kind = Number(/^\{"refused":"malformed","kind":([0-9]{1,10})\}$/.exec(reply.body)?.[1]);
    if (kind <= 0xffffffff) return {tag: 'Refused', refusal: {tag: 'Malformed', value: {kind, at: 0n}}};
  }
  return {tag: 'Retry', proven: false};
}

export function recordHttpRefusal(record: StreamRecord, terminal: boolean): void {
  const pending = record.pending;
  if (!pending) return;
  if (terminal && pending.untouched) {
    delete record.pending;
    return;
  }
  record.pending = {...pending, inflight: false};
  if (terminal) record.retired = true;
}

export function subjectLengthError(body: string): SubjectTooLong | undefined {
  const counts = /^\{"refused":"subject_too_long","limit":([0-9]+),"actual":([0-9]+)\}$/.exec(body);
  if (!counts) return;
  const limit = decimalU64(counts[1]), actual = decimalU64(counts[2]);
  if (limit !== undefined && actual !== undefined && actual > limit) return new SubjectTooLong(limit, actual);
}

export const credentialUsable = (state: State) => state === 'Ready' || state === 'Connecting' || state === 'Backoff';

export class HttpAuthority {
  private authority = new AbortController();
  private issued?: Uint8Array;
  private readonly waiters = new Set<() => void>();

  constructor(private readonly state: () => State, private readonly bytes: () => Uint8Array | undefined,
    private readonly hasCredential: boolean, private readonly reject: (cause: string, retried: boolean) => Promise<void>,
    private readonly schedule: (work: () => Promise<void>) => Promise<void>) {}

  stateChanged(state: State): void {
    const bytes = this.bytes();
    const previous = this.issued;
    const changed = bytes && previous && (bytes.length !== previous.length ||
      bytes.some((byte, index) => byte !== previous[index]));
    if (changed || !credentialUsable(state)) this.authority.abort(new ClientError(state));
    if (credentialUsable(state) && this.authority.signal.aborted) this.authority = new AbortController();
    if (bytes || !credentialUsable(state)) this.issued = bytes;
    for (const wake of this.waiters) wake();
  }
  async credential(signal: AbortSignal) {
    while (true) {
      signal.throwIfAborted();
      if (credentialUsable(this.state()) && (!this.hasCredential || this.bytes())) break;
      if (this.state() !== 'CredentialNeeded' && !credentialUsable(this.state())) throw new ClientError(this.state());
      await new Promise<void>(resolve => {
        const wake = () => {
          this.waiters.delete(wake);
          signal.removeEventListener('abort', wake);
          resolve();
        };
        this.waiters.add(wake);
        signal.addEventListener('abort', wake, {once: true});
      });
    }
    const authority = this.authority;
    return {
      authorization: authorization(this.bytes()),
      signal: authority.signal,
      refused: (cause: string, retried: boolean) => this.schedule(async () => {
        if (signal.aborted || authority.signal.aborted) return;
        await this.reject(cause, retried);
      }),
    };
  }

}
