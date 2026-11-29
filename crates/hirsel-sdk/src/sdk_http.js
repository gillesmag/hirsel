import {defaultClock} from './browser.js';
import {applyImage, commitVisible, foldGroups, freezeDecoded, invalidation, stageImageValue, subscriptionHandle} from './image.js';
import {eventCallback} from './event.js';
import {decimalU64} from './persistence.js';

// The binding's JSON representation and its WebSocket codec share a schema.
const own = Object.hasOwn;

function encodeBase64(bytes) {
  let text = '';
  for (const byte of bytes) text += String.fromCharCode(byte);
  return btoa(text);
}

function convert(type, definitions, value, encode) {
  const [op, left, right] = type;
  switch (op) {
    case 0: return encode ? null : undefined;
    case 6: case 10: return encode ? String(value) : BigInt(value);
    case 11: case 12:
      if (!encode) return typeof value === 'string' ? Number(value) : value;
      return Number.isFinite(value) ? (op === 11 ? Math.fround(value) : value) : String(value);
    case 14:
      if (left[0] === 3) return encode ? encodeBase64(value) : Uint8Array.from(atob(value), c => c.charCodeAt(0));
      return value.map(item => convert(left, definitions, item, encode));
    case 15: {
      const pairs = Array.from(value, ([key, item]) => [
        convert(left, definitions, key, encode), convert(right, definitions, item, encode),
      ]);
      return encode ? pairs : new Map(pairs);
    }
    case 16:
      if (encode) return value.tag === 'None' ? null : convert(left, definitions, value.value, true);
      return value === null ? {tag: 'None'} : {tag: 'Some', value: convert(left, definitions, value, false)};
    case 17:
      if (encode) return value.tag === 'Ok'
        ? {ok: convert(left, definitions, value.value, true)}
        : {error: convert(right, definitions, value.value, true)};
      return own(value, 'ok') ? {tag: 'Ok', value: convert(left, definitions, value.ok, false)}
        : {tag: 'Error', value: convert(right, definitions, value.error, false)};
    case 19: {
      const definition = definitions[left];
      if (definition.kind === 2) return convert(definition.body, definitions, value, encode);
      if (definition.kind === 0) return Object.fromEntries(definition.body
        .filter(field => !field.removed && own(value, field.name))
        .map(field => [field.name, convert(field.type, definitions, value[field.name], encode)]));
      const tag = encode ? value.tag : typeof value === 'string' ? value : Object.keys(value)[0];
      const variant = definition.body.find(v => v.name === tag && !v.removed);
      if (!variant) throw new TypeError('unknown variant');
      if (variant.fields.length === 0) return encode ? tag : {tag};
      if (variant.fields.length === 1) {
        const member = convert(variant.fields[0], definitions, encode ? value.value : value[tag], encode);
        return encode ? {[tag]: member} : {tag, value: member};
      }
      const members = variant.fields.map((member, i) =>
        convert(member, definitions, (encode ? value.values : value[tag])[i], encode));
      return encode ? {[tag]: members} : {tag, values: members};
    }
    default: return value;
  }
}

function json(value) {
  // JSON.stringify writes negative zero as zero. Keep its sign on the wire.
  if (Object.is(value, -0)) return '-0';
  if (Array.isArray(value)) return '[' + value.map(json).join(',') + ']';
  if (value !== null && typeof value === 'object') {
    return '{' + Object.entries(value).map(([name, member]) => JSON.stringify(name) + ':' + json(member)).join(',') + '}';
  }
  return JSON.stringify(value);
}

function encodeComponent(value) {
  return encodeURIComponent(String(value)).replace(/[!'()*]/g, c =>
    '%' + c.charCodeAt(0).toString(16).toUpperCase());
}

function fieldsFor(binding, args) {
  const [root, definitions] = binding.args;
  const assemble = convert(root, definitions, args, true);
  let path = binding.mode === 'stream' ? '/.hirsel/op/' + binding.op : binding.path;
  const query = [];
  const body = [];
  let hasBody = false;
  for (const [field, source] of binding.fields) {
    const value = assemble[field];
    if (source === 'body') {
      hasBody = true;
      if (own(assemble, field)) body.push([field, value]);
    } else if (source === 'path' && binding.mode !== 'stream') {
      if (value === undefined) throw new TypeError('missing path field ' + field);
      path = path.replace('{' + field + '}', encodeComponent(value));
    } else if (value !== null && value !== undefined) {
      for (const item of Array.isArray(value) ? value : [value]) {
        query.push(encodeComponent(field) + '=' + encodeComponent(item));
      }
    }
  }
  if (query.length !== 0) path += '?' + query.join('&');
  return {path, body: hasBody ? json(Object.fromEntries(body)) : undefined};
}

function readGroup(binding, group, slots) {
  const [root, definitions] = binding.result;
  const rows = group.rows.map(row => {
    const slot = slots.get(row.slot);
    if (!slot) throw new TypeError('unknown row slot');
    if (typeof row.present !== 'boolean' || row.present !== own(row, 'value')) throw new TypeError('invalid HTTP row');
    const [keyType, keyDefs] = slot.key;
    const key = convert(keyType, keyDefs, row.key, false);
    if (!row.present) return {...row, key};
    const [valueType, valueDefs] = slot.value;
    return {...row, key, value: convert(valueType, valueDefs, row.value, false)};
  });
  return own(group, 'value')
    ? {...group, rows, value: convert(root, definitions, group.value, false)}
    : {...group, rows};
}

function batchGroups(envelope) {
  if (own(envelope, 'complete') || !Array.isArray(envelope.groups) || envelope.groups.length === 0 ||
      !Array.isArray(envelope.outcomes) || envelope.outcomes.length !== 0) {
    throw new TypeError('invalid HTTP batch');
  }
  return envelope.groups;
}

function completeGroup(group) {
  if (group.sub !== 0 || (group.kind !== 'complete' && group.kind !== 'delta')) {
    throw new TypeError('invalid HTTP group');
  }
  const complete = group.kind === 'complete';
  if (complete && (!own(group, 'value') || own(group, 'events'))) {
    throw new TypeError('invalid complete HTTP group');
  }
  return complete;
}

function readQuery(binding, envelope) {
  const groups = batchGroups(envelope);
  if (groups.length !== 1 || !completeGroup(groups[0])) throw new TypeError('invalid HTTP read batch');
  const slots = new Map(binding.projections.map(slot => [slot.slot, slot]));
  return {...envelope, version: httpVersion(envelope.version), groups: [readGroup(binding, groups[0], slots)]};
}

function readResult(binding, reply) {
  const error = () => {
    let detail;
    try { detail = JSON.parse(reply.body); } catch {}
    if (typeof detail?.fault === 'string') return {tag: 'Fault', code: detail.fault};
    if (typeof detail?.refused === 'string') return {tag: 'Refused', code: detail.refused};
    if (reply.status === 401) return {tag: 'Rejected'};
    if (reply.status === 403 && reply.body === '') return {tag: 'ConnectDenied'};
    if (reply.status === 503) return {tag: 'Unavailable'};
    return {tag: 'HttpStatus'};
  };
  if ((binding.mode === 'stream' && !reply.committed) ||
      (reply.status !== binding.okStatus && !(reply.committed && reply.status === binding.errorStatus))) {
    return {...reply, error: error()};
  }
  if (reply.body.length === 0) return reply;
  const [root, definitions] = binding.result;
  const value = JSON.parse(reply.body);
  if (binding.mode === 'stream') {
    const result = root[0] === 19 ? definitions[root[1]].body : root;
    if (reply.status === binding.okStatus) {
      return {...reply, value: {tag: 'Ok', value: convert(result[1], definitions, value, false)}};
    }
    if (reply.status === binding.errorStatus) {
      return {...reply, value: {tag: 'Error', value: convert(result[2], definitions, value, false)}};
    }
  } else if (reply.status === binding.okStatus) {
    return {...reply, value: binding.query ? readQuery(binding, value) : convert(root, definitions, value, false)};
  }
  return reply;
}

export function makeHttpBinding(binding) {
  if (binding.mode === 'subscribe') {
    binding.slotIndex = new Map(binding.projections.map(({slot}, i) => [slot, i]));
    return Object.freeze({
      request(args) { return fieldsFor(binding, args); },
      call(client, options, args, subscription) {
        return subscribeHttp(client, options, binding, fieldsFor(binding, args), subscription);
      },
    });
  }
  return Object.freeze({
    request(args) { return fieldsFor(binding, args); },
    async call(client, options, args) {
      const request = fieldsFor(binding, args);
      if (binding.mode === 'stream') {
        const outcome = await client.callHttp(binding.want, request);
        return outcome.tag === 'Returned' ? readResult(binding, outcome.value) : outcome;
      }
      const headers = new Headers();
      if (options.credential !== undefined) headers.set('Authorization', options.credential);
      if (request.body !== undefined) headers.set('Content-Type', 'application/json');
      const fetcher = options.fetch ?? globalThis.fetch;
      const response = await fetcher(new URL(request.path, options.url), {
        method: binding.method, headers, body: request.body, redirect: 'error',
      });
      return readResult(binding, {status: response.status, body: await response.text(),
        committed: false, replayed: false});
    },
  });
}

async function* eventStream(body, signal, retry) {
  const reader = body.getReader();
  const cancel = () => { void reader.cancel().catch(() => {}); };
  signal.addEventListener('abort', cancel, {once: true});
  const decoder = new TextDecoder();
  let buffer = '', name = '', data = [], skipLF = false;
  try {
    while (!signal.aborted) {
      let part;
      try { part = await reader.read(); } catch { return 'lost'; }
      if (part.done || signal.aborted) return 'eof';
      const text = decoder.decode(part.value, {stream: true});
      if (!text) continue;
      buffer += skipLF && text[0] === '\n' ? text.slice(1) : text;
      skipLF = false;
      let start = 0;
      for (const match of buffer.matchAll(/\r\n|\r|\n/g)) {
        const line = buffer.slice(start, match.index);
        start = match.index + match[0].length;
        skipLF = match[0] === '\r' && start === buffer.length;
        if (!line) {
          if (data.length) yield {name: name || 'message', data: data.join('\n')};
          name = ''; data = [];
          continue;
        }
        const colon = line.indexOf(':');
        const field = colon < 0 ? line : line.slice(0, colon);
        const value = colon < 0 ? '' : line.slice(colon + 1).replace(/^ /, '');
        if (field === 'event') name = value;
        else if (field === 'data') data.push(value);
        else if (field === 'retry' && /^[0-9]+$/.test(value)) retry(Math.min(10000, Number(value)));
      }
      buffer = buffer.slice(start);
    }
    return 'eof';
  } finally {
    signal.removeEventListener('abort', cancel);
    await reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

function pause(clock, delay, signal) {
  if (signal.aborted) return Promise.resolve();
  return new Promise(resolve => {
    const done = () => {
      signal.removeEventListener('abort', done);
      clock.clear(timer);
      resolve();
    };
    const timer = clock.set(done, delay);
    signal.addEventListener('abort', done, {once: true});
  });
}

function httpVersion(value) {
  const version = typeof value === 'string' ? decimalU64(value) : undefined;
  if (version === undefined) throw new TypeError('invalid HTTP batch version');
  return version;
}

function sseBatch(binding, envelope, initialized) {
  const version = httpVersion(envelope.version);
  const slots = new Map(binding.projections.map(slot => [slot.slot, slot]));
  const groups = batchGroups(envelope).map(group => {
    const complete = completeGroup(group);
    if (!binding.event && own(group, 'events')) throw new TypeError('events on an ordinary subscription');
    const decoded = readGroup(binding, group, slots);
    const rows = decoded.rows.map(row => {
      const slot = binding.slotIndex.get(row.slot);
      return {slot, key: binding.keys[slot].encode(row.key), value: row.present
        ? {tag: 'Some', value: binding.rows[slot].encode(row.value)} : {tag: 'None'}};
    });
    if (complete) return {tag: 'Complete', values: [0, binding.value.encode(decoded.value), rows]};
    const value = own(decoded, 'value') ? {tag: 'Some', value: binding.value.encode(decoded.value)} : {tag: 'None'};
    const events = binding.event ? sseOccurrences(binding, group.events) : [];
    return {tag: 'Delta', values: [0, value, rows, events]};
  });
  const step = foldGroups(groups).get(0);
  if (!step.first && !initialized) throw new TypeError('delta before complete');
  const events = step.events.map(({order, payload}) => ({
    version, order, payload: freezeDecoded(binding.payload.decode(payload)),
  }));
  return {version, step, events};
}

function sseOccurrences(binding, events) {
  if (!Array.isArray(events) || events.length > 64) throw new TypeError('invalid SSE events');
  return events.map((event, i) => {
    if (!event || !own(event, 'payload')) throw new TypeError('missing SSE event payload');
    const {order, payload} = event;
    if (order !== i) throw new TypeError('invalid SSE event order');
    const value = convert(...binding.event, payload, false);
    return {order, payload: binding.payload.encode(value)};
  });
}

function subscribeHttp(client, options, binding, request, subscription = {}) {
  const controller = new AbortController();
  const signal = subscription.signal ? AbortSignal.any([controller.signal, subscription.signal]) : controller.signal;
  const state = {active: !signal.aborted, server: undefined, image: undefined};
  let version, dispatching = false, abortAfterDispatch = false;
  const notify = binding.event ? callback => eventCallback(callback, options.onDiagnostic) : callback => callback();
  const handle = subscriptionHandle(state, binding.codec, () => {
    if (dispatching) abortAfterDispatch = true;
    else controller.abort();
  });
  const clear = () => {
    const hadImage = state.image !== undefined;
    state.server = state.image = undefined;
    const after = version;
    version = undefined;
    if (hadImage) {
      notify(() => subscription.onChange?.(handle, invalidation));
      if (binding.event) notify(() => subscription.onGap?.(handle, {after}));
    }
  };
  const stop = () => { state.active = false; state.server = state.image = undefined; };
  signal.addEventListener('abort', stop, {once: true});
  handle.done = run().finally(() => {
    signal.removeEventListener('abort', stop);
    stop();
  });
  void handle.done.catch(() => {});
  return handle;

  async function run() {
    const clock = options.clock ?? defaultClock;
    const fetcher = options.fetch ?? globalThis.fetch;
    const url = new URL(request.path, options.url);
    let retry = 1000, backoff = retry, retried = false;
    const delay = async () => {
      const wait = clock.random() * backoff;
      backoff = Math.min(10000, backoff * 2);
      await pause(clock, wait, signal);
    };
    while (!signal.aborted) {
      let credential;
      try {
        credential = await client.httpSubscribeCredential(signal);
      } catch (error) {
        if (signal.aborted) break;
        throw error;
      }
      const attempt = AbortSignal.any([signal, credential.signal]);
      const headers = new Headers({Accept: 'text/event-stream'});
      if (credential.authorization !== undefined) headers.set('Authorization', credential.authorization);
      credential.signal.addEventListener('abort', clear, {once: true});
      let result;
      try {
        result = await consume();
      } finally {
        credential.signal.removeEventListener('abort', clear);
      }
      if (signal.aborted) break;
      if (credential.signal.aborted) continue;
      if (result.tag === 'Expired') {
        clear();
        await credential.refused(result.cause, retried);
        retried = true;
      } else if (result.tag === 'Ended') {
        stop();
        notify(() => subscription.onEnd?.(result.reason));
        return result;
      } else if (result.tag === 'Refused' || result.tag === 'ConnectDenied') {
        return result;
      } else {
        clear();
        if (result.tag === 'Lost' || result.tag === 'Reset' || result.tag === 'Unavailable') await delay();
      }

      async function consume() {
        let response;
        try {
          response = await fetcher(url, {method: binding.method, headers, redirect: 'error', signal: attempt});
        } catch {
          return {tag: 'Lost'};
        }
        if (attempt.aborted) {
          await response.body?.cancel().catch(() => {});
          return {tag: 'Lost'};
        }
        if (response.status === 401) {
          void response.body?.cancel().catch(() => {});
          return {tag: 'Expired', cause: 'HTTP Subscribe 401'};
        }
        if (response.status !== binding.okStatus) {
          let body;
          try { body = await response.text(); } catch { body = ''; }
          // An empty 503 is the place unable to decide now: a binding's Unavailable
          // (RUNNER-SPEC §15.6) or transport capacity. It is not a credential failure, so
          // the same bytes re-request after jittered backoff, as after a lost stream.
          // A 503 with a body is the subscription's own refusal (budget, reset).
          if (response.status === 403 && body === '') return {tag: 'ConnectDenied'};
          if (response.status === 503 && body === '') return {tag: 'Unavailable'};
          return {tag: 'Refused', status: response.status, body};
        }
        retried = false;
        if (!/^text\/event-stream(?:\s*;|\s*$)/i.test(response.headers.get('Content-Type') ?? '') || !response.body) {
          void response.body?.cancel().catch(() => {});
          throw new TypeError('expected a text/event-stream response');
        }
        const events = eventStream(response.body, attempt, ms => { retry = backoff = ms; });
        try {
          for (;;) {
            const event = await events.next();
            if (attempt.aborted) return {tag: 'Lost'};
            if (event.done) return {tag: event.value === 'lost' ? 'Lost' : 'Eof'};
            const {name, data} = event.value;
            if (name === 'batch') {
              const batch = sseBatch(binding, JSON.parse(data), version !== undefined);
              if (version !== undefined && batch.version < version) throw new TypeError('SSE version went backwards');
              const {step} = batch;
              const edit = stageImageValue(binding.codec, state.server, step, step.replaced, step.value);
              state.server ??= {value: edit.value, slots: new Map()};
              applyImage(state.server, edit);
              const change = commitVisible(state, edit);
              version = batch.version;
              backoff = retry;
              dispatching = binding.event !== undefined;
              try {
                if (change) notify(() => subscription.onChange?.(handle, change));
                for (const event of batch.events) notify(() => subscription.onEvent?.(handle, event));
              } finally {
                dispatching = false;
                if (abortAfterDispatch) controller.abort();
              }
            } else if (name === 'ended') {
              const ended = JSON.parse(data);
              if (ended.sub !== 0) throw new TypeError('invalid SSE ended');
              return {tag: 'Ended', reason: freezeDecoded(convert(...outcomeSchema, ended.outcome, false))};
            } else if (name === 'reset') {
              const reset = JSON.parse(data);
              if (reset.outcomes.length !== 0 || httpVersion(reset.version) < (version ?? 0n)) {
                throw new TypeError('invalid SSE reset');
              }
              return {tag: 'Reset'};
            } else if (name === 'expired') {
              if (JSON.parse(data).reason !== 'auth_expired') throw new TypeError('invalid SSE expiry');
              return {tag: 'Expired', cause: 'HTTP Subscribe expired'};
            }
          }
        } finally {
          await events.return();
        }
      }
    }
    return {tag: 'Aborted'};
  }
}
