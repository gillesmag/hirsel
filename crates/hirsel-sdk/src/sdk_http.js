import {setHttpContentType} from '../client/delivery.js';
import {formContentType} from '../client/persistence.js';

/** @import {Client, HttpRequest, HttpReply, Want} from '../client/live.js' */
/** @import {CodecShape, CodecDefinition} from './codec.js' */
/** @import {Descriptor, Projection, WireBatch, WireGroup, WireRow, SseBinding, SseOptions, HttpOptions, Bookmark} from '../client/http-subscribe.js' */
/** @typedef {Pick<Client, 'callHttp' | 'httpSubscribe'>} HttpClient */
/** @typedef {{
 *   op: string; path: string; method: string; fields: [string, string][];
 *   args: Descriptor; result: Descriptor; query: boolean; projections: Projection[];
 *   okStatus: number; errorStatus: number; want: Want;
 * }} Binding */
/** @typedef {Binding & (
 *   {mode: 'read' | 'stream' | 'keyed'} | Omit<SseBinding, 'slotIndex'> & {mode: 'subscribe'}
 * )} HttpBinding */
/** @typedef {{
 *   direct?: boolean;
 *   request: (args: unknown) => HttpRequest;
 *   call: (client: HttpClient | undefined, options: HttpOptions, bookmark: Bookmark, args: unknown, subscription?: SseOptions) => unknown
 * }} BoundHttpBinding */
// The binding's JSON representation and its WebSocket codec share a schema.
const own = Object.hasOwn;

/**
 * HTTP B-13 read-your-writes. Positions are opaque, so the bookmark keeps every position not yet
 * known to be covered: a reply at `position` to a request that sent `sent` covers all of `sent`.
 * Each Query read or Subscribe sends the whole set as `at-least`; the server takes the newest.
 * @returns {Bookmark}
 */
function httpBookmark() {
  /** @type {Set<string>} */
  const positions = new Set();
  return {
    sent: () => [...positions],
    advance(sent, position) {
      for (const covered of sent) positions.delete(covered);
      positions.add(position);
    },
  };
}

/**
 * @param {Uint8Array} bytes
 */
function encodeBase64(bytes) {
  let text = '';
  for (const byte of bytes) text += String.fromCharCode(byte);
  return btoa(text);
}

/**
 * @param {unknown[]} root
 * @param {unknown[]} defs
 * @param {unknown} value
 * @param {boolean} encode
 * @returns {unknown}
 */
function convert(root, defs, value, encode) {
  const [op, left, right] = /** @type {CodecShape} */ (root);
  const definitions = /** @type {CodecDefinition[]} */ (defs);
  switch (op) {
    case 0: return encode ? null : undefined;
    case 6: case 10: return encode ? String(value) : BigInt(/** @type {string} */ (value));
    case 11: case 12:
      if (!encode) return typeof value === 'string' ? Number(value) : value;
      return Number.isFinite(value) ? (op === 11 ? Math.fround(/** @type {number} */ (value)) : value) : String(value);
    case 14:
      if (left[0] === 3) return encode ? encodeBase64(/** @type {Uint8Array} */ (value)) : Uint8Array.from(atob(/** @type {string} */ (value)), c => c.charCodeAt(0));
      return (/** @type {unknown[]} */ (value)).map(item => convert(left, definitions, item, encode));
    case 15: {
      const pairs = Array.from(/** @type {Iterable<[unknown, unknown]>} */ (value), ([key, item]) => /** @type {const} */ ([
        convert(left, definitions, key, encode), convert(right, definitions, item, encode),
      ]));
      return encode ? pairs : new Map(pairs);
    }
    case 16: {
      const option = /** @type {{tag: string; value?: unknown}} */ (value);
      if (encode) return option.tag === 'None' ? null : convert(left, definitions, option.value, true);
      return value === null ? {tag: 'None'} : {tag: 'Some', value: convert(left, definitions, value, false)};
    }
    case 17: {
      const result = /** @type {{tag: string; value?: unknown; ok?: unknown; error?: unknown}} */ (value);
      if (encode) return result.tag === 'Ok'
        ? {ok: convert(left, definitions, result.value, true)}
        : {error: convert(right, definitions, result.value, true)};
      return own(result, 'ok') ? {tag: 'Ok', value: convert(left, definitions, result.ok, false)}
        : {tag: 'Error', value: convert(right, definitions, result.error, false)};
    }
    case 19: {
      const record = /** @type {Record<string, unknown>} */ (value);
      const definition = definitions[left];
      if (definition.kind === 2) return convert(definition.body, definitions, value, encode);
      if (definition.kind === 0) return Object.fromEntries(definition.body
        .filter(field => !field.removed && own(record, field.name))
        .map(field => [field.name, convert(field.type, definitions, record[field.name], encode)]));
      const tag = encode ? /** @type {string} */ (record.tag) : typeof value === 'string' ? value : Object.keys(record)[0];
      const variant = definition.body.find(v => v.name === tag && !v.removed);
      if (!variant) throw new TypeError('unknown variant');
      if (variant.fields.length === 0) return encode ? tag : {tag};
      if (variant.fields.length === 1) {
        const member = convert(variant.fields[0], definitions, encode ? record.value : record[tag], encode);
        return encode ? {[tag]: member} : {tag, value: member};
      }
      const members = variant.fields.map((member, i) =>
        convert(member, definitions, (/** @type {unknown[]} */ (encode ? record.values : record[tag]))[i], encode));
      return encode ? {[tag]: members} : {tag, values: members};
    }
    default: return value;
  }
}

/**
 * @param {unknown} value
 * @returns {string}
 */
function json(value) {
  // JSON.stringify writes negative zero as zero. Keep its sign on the wire.
  if (Object.is(value, -0)) return '-0';
  if (Array.isArray(value)) return '[' + value.map(json).join(',') + ']';
  if (value !== null && typeof value === 'object') {
    return '{' + Object.entries(value).map(([name, member]) => JSON.stringify(name) + ':' + json(member)).join(',') + '}';
  }
  return JSON.stringify(value);
}

/**
 * @param {unknown} value
 */
function encodeComponent(value) {
  return encodeURIComponent(String(value)).replace(/[!'()*]/g, c =>
    '%' + c.charCodeAt(0).toString(16).toUpperCase());
}

/**
 * @param {HttpBinding} binding
 * @param {unknown} args
 * @returns {HttpRequest}
 */
function fieldsFor(binding, args) {
  const [root, definitions] = binding.args;
  const assemble = /** @type {Record<string, unknown>} */ (convert(root, definitions, args, true));
  let path = binding.mode === 'stream' ? '/.hirsel/op/' + binding.op : binding.path;
  const query = [];
  /** @type {[string, unknown][]} */
  const body = [];
  /** @type {URLSearchParams | undefined} */
  let form;
  let hasBody = false;
  for (const [field, source] of binding.fields) {
    const value = assemble[field];
    if (source === 'body') {
      hasBody = true;
      if (own(assemble, field)) body.push([field, value]);
    } else if (source === 'form') {
      form ??= new URLSearchParams();
      if (own(assemble, field) && value !== null && value !== undefined) {
        for (const item of Array.isArray(value) ? value : [value]) form.append(field, String(item));
      }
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
  if (form !== undefined) return {path, body: form.toString(), contentType: formContentType};
  return {path, body: hasBody ? json(Object.fromEntries(body)) : undefined};
}

/**
 * @param {{result: Descriptor}} binding
 * @param {WireGroup} group
 * @param {Map<string, Projection>} slots
 * @returns {WireGroup}
 */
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

/**
 * @param {WireBatch} envelope
 */
function batchGroups(envelope) {
  if (own(envelope, 'complete') || !Array.isArray(envelope.groups) || envelope.groups.length === 0 ||
      !Array.isArray(envelope.outcomes) || envelope.outcomes.length !== 0) {
    throw new TypeError('invalid HTTP batch');
  }
  return envelope.groups;
}

/**
 * @param {WireGroup} group
 */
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

/**
 * @param {unknown} value
 */
function httpVersion(value) {
  if (typeof value !== 'string' || !/^(0|[1-9][0-9]{0,19})$/.test(value)) {
    throw new TypeError('invalid HTTP batch version');
  }
  const version = BigInt(value);
  if (version > 0xffffffffffffffffn) throw new TypeError('invalid HTTP batch version');
  return version;
}

/**
 * @param {Binding} binding
 * @param {WireBatch} envelope
 */
function readQuery(binding, envelope) {
  const groups = batchGroups(envelope);
  if (groups.length !== 1 || !completeGroup(groups[0])) throw new TypeError('invalid HTTP read batch');
  const slots = new Map(binding.projections.map(slot => [slot.slot, slot]));
  return {...envelope, version: httpVersion(envelope.version), groups: [readGroup(binding, groups[0], slots)]};
}

/**
 * @param {HttpBinding} binding
 * @param {HttpReply} reply
 */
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
  const transactional = binding.mode === 'stream' || binding.mode === 'keyed';
  const success = reply.status === binding.okStatus && !reply.applicationError;
  const applicationError = transactional && reply.status === binding.errorStatus && reply.applicationError;
  if ((binding.mode === 'stream' && !reply.committed) ||
      (!success && !applicationError) || reply.body.length === 0) {
    return {...reply, error: error()};
  }
  const [root, definitions] = binding.result;
  const value = JSON.parse(reply.body);
  if (transactional) {
    const result = /** @type {[17, CodecShape, CodecShape]} */ (root[0] === 19 ?
      (/** @type {CodecDefinition[]} */ (definitions))[/** @type {number} */ (root[1])].body : root);
    return applicationError
      ? {...reply, value: {tag: 'Error', value: convert(result[2], definitions, value, false)}}
      : {...reply, value: {tag: 'Ok', value: convert(result[1], definitions, value, false)}};
  }
  return {...reply, value: binding.query ? readQuery(binding, value) : convert(root, definitions, value, false)};
}

/**
 * @param {HttpBinding} binding
 * @returns {BoundHttpBinding}
 */
export function makeHttpBinding(binding) {
  if (binding.mode === 'subscribe') {
    const sse = Object.assign(binding, {slotIndex: new Map(binding.projections.map(({slot}, i) => [slot, i]))});
    return Object.freeze({
      request(args) { return fieldsFor(binding, args); },
      call(client, options, bookmark, args, subscription) {
        return (/** @type {HttpClient} */ (client)).httpSubscribe(options, sse, fieldsFor(binding, args), {httpVersion, batchGroups, completeGroup, readGroup, convert, outcomeSchema}, bookmark, subscription);
      },
    });
  }
  return Object.freeze({
    direct: binding.mode !== 'stream',
    request(args) { return fieldsFor(binding, args); },
    async call(client, options, bookmark, args) {
      const request = fieldsFor(binding, args);
      if (binding.mode === 'stream') {
        const outcome = await (/** @type {HttpClient} */ (client)).callHttp(binding.want, request);
        if (outcome.tag !== 'Returned') return outcome;
        if (outcome.value.position !== undefined) bookmark.advance([], outcome.value.position);
        return readResult(binding, outcome.value);
      }
      const headers = new Headers();
      if (options.credential !== undefined) headers.set('Authorization', options.credential);
      setHttpContentType(headers, request);
      // B-13 takes Freshness on Query entries only.
      const sent = binding.query ? bookmark.sent() : [];
      if (sent.length !== 0) headers.set('Hirsel-Freshness', 'at-least=' + sent.join(','));
      const fetcher = options.fetch ?? globalThis.fetch;
      const response = await fetcher(new URL(request.path, options.url), {
        method: binding.method, headers, body: request.body, redirect: 'error',
      });
      const position = response.headers.get('Hirsel-Position') ?? undefined;
      if (position !== undefined) bookmark.advance(sent, position);
      return readResult(binding, {status: response.status, body: await response.text(),
        applicationError: response.headers.get('Hirsel-Result') === 'error',
        committed: response.headers.get('Idempotent-Outcome') === 'committed',
        replayed: response.headers.get('Idempotent-Replayed') === 'true', position});
    },
  });
}
