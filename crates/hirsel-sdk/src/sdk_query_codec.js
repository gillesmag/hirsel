/** @import {Codec, Option} from './codec.js' */
/** @import {SubscriptionCodec} from '../client/live.js' */
/** @import {LocalCodec} from '../client/local.js' */
/** @import {DecodedRow, ViewEnd} from './entries.js' */
/** @typedef {DecodedRow<string, unknown, unknown>} ProjectionRow */

/**
 * @template {{id: number, unsubscribe(): void}} S
 * @param {import('../client/live.js').Transport} client
 * @param {S} sub
 * @param {(() => void) | undefined} changed
 * @param {((reason: ViewEnd) => void) | undefined} ended
 * @returns {S}
 */
function observeView(client, sub, changed, ended) {
    if (!changed && !ended) return sub;
    const unsubscribe = sub.unsubscribe.bind(sub);
    const stop = client.observe(unit => {
        if (unit.tag === 'Ended' && (unit.handle === undefined || unit.handle === sub.id)) {
            stop();
            ended?.(typeof unit.reason === 'string' ? {tag: unit.reason} : unit.reason);
        } else if ((unit.tag === 'Batch' && unit.content.some(row => row.handle === sub.id)) ||
                   (unit.tag === 'Gap' && unit.handles.includes(sub.id))) {
            changed?.();
        }
    });
    sub.unsubscribe = () => {
        stop();
        unsubscribe();
    };
    return sub;
}

/**
 * @template V
 * @param {Codec<V>} value
 * @param {string[]} names
 * @param {Codec<unknown>[]} keys
 * @param {Codec<unknown>[]} rows
 * @param {number} [keyPrefixBytes]
 * @returns {SubscriptionCodec<V, Record<string, ProjectionRow>, Record<string, unknown>>}
 */
export function queryCodec(value, names, keys, rows, keyPrefixBytes = 4) {
    const positions = new Map(names.map((name, i) => [name, i]));
    /** @param {number} position */
    const slot = position => {
        if (names[position] === undefined) throw new codec.Malformed('unknown row slot');
        return names[position];
    };
    /**
     * @param {number} i
     * @param {Uint8Array} key
     * @param {Option<Uint8Array>} value
     * @returns {ProjectionRow}
     */
    const decodeRow = (i, key, value) => ({slot:slot(i),key:keys[i].decode(key),
        value:value.tag === 'Some' ? {tag:'Some',value:rows[i].decode(value.value)} : value});
    /** @param {string} name */
    const position = name => /** @type {number} */ (positions.get(name));
    return {
        value: value.decode, slot, keyPrefixBytes,
        key: (name, key) => keys[position(name)].encode(key),
        encodeValue: value.encode,
        encodeRow(name, key, row) {
            const i = position(name);
            if (row.slot !== name || row.value.tag !== 'Some') throw new codec.Malformed('invalid projection row');
            const actual = keys[i].encode(row.key);
            if (actual.length !== key.length || actual.some((byte, j) => byte !== key[j])) {
                throw new codec.Malformed('projection row key mismatch');
            }
            const raw = rows[i].encode(row.value.value);
            return {raw, decoded:decodeRow(i,key,{tag:'Some',value:raw})};
        },
        row(row) {
            if (row.key.length < keyPrefixBytes) throw new codec.Malformed('truncated collection key');
            return decodeRow(row.slot,row.key.subarray(keyPrefixBytes),row.value);
        },
    };
}

/**
 * The key and row codecs a query's `LocalFeed` checks local edits with.
 * @param {string[]} names
 * @param {Codec<unknown>[]} keys
 * @param {Codec<unknown>[]} rows
 * @returns {LocalCodec}
 */
function localCodec(names, keys, rows) {
    /** @param {string} name */
    const position = name => {
        const i = names.indexOf(name);
        if (i < 0) throw new codec.Malformed('unknown row slot');
        return i;
    };
    return Object.freeze({
        key: (/** @type {string} */ name, /** @type {unknown} */ key) => keys[position(name)].encode(key),
        row(/** @type {string} */ name, /** @type {Uint8Array} */ _key, /** @type {unknown} */ row) {
            rows[position(name)].encode(row);
            return row;
        },
    });
}
