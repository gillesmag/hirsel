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

function httpVersion(value) {
  if (typeof value !== 'string' || !/^(0|[1-9][0-9]{0,19})$/.test(value)) {
    throw new TypeError('invalid HTTP batch version');
  }
  const version = BigInt(value);
  if (version > 0xffffffffffffffffn) throw new TypeError('invalid HTTP batch version');
  return version;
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
        return client.httpSubscribe(options, binding, fieldsFor(binding, args), {httpVersion, batchGroups, completeGroup, readGroup, convert, outcomeSchema}, subscription);
      },
    });
  }
  return Object.freeze({
    direct: binding.mode !== 'stream',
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
