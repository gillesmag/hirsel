// Empties a reused scratch array in place. Unlike `length = 0`, which drops the
// backing store, popping keeps it, so refilling the array does not reallocate it.
/**
 * @param {unknown[]} list
 * @returns {void}
 */
export function empty(list) { while (list.length !== 0)
    list.pop(); }
/**
 * @typedef {{ slotIndex?: number }} Slotted
 */
/**
 * @template {Slotted} T
 */
export class Fifo {
    /**
     * @type {(T | undefined)[]}
     */
    slots = new Array(8);
    head = 0;
    span = 0;
    count = 0;
    /**
     * @returns {T | undefined}
     */
    get first() { return this.slots[this.head]; }
    /**
     * @returns {number}
     */
    get size() { return this.count; }
    /**
     * @param {T} item
     * @returns {void}
     */
    add(item) {
        if (this.span === this.slots.length) {
            const capacity = this.count * 2 > this.slots.length ? this.slots.length * 2 : this.slots.length;
            const slots = (/**
             * @type {(T | undefined)[]}
             */
            (new Array(capacity)));
            let index = 0;
            for (const row of this) {
                row.slotIndex = index;
                slots[index++] = row;
            }
            this.slots = slots;
            this.head = 0;
            this.span = index;
        }
        const index = (this.head + this.span++) % this.slots.length;
        this.slots[index] = item;
        item.slotIndex = index;
        this.count++;
    }
    /**
     * @param {T} item
     * @returns {boolean}
     */
    delete(item) {
        const index = item.slotIndex;
        if (index === undefined || this.slots[index] !== item)
            return false;
        this.slots[index] = undefined;
        item.slotIndex = undefined;
        this.count--;
        while (this.span && !this.first) {
            this.head = (this.head + 1) % this.slots.length;
            this.span--;
        }
        return true;
    }
    /**
     * @returns {void}
     */
    clear() {
        for (const row of this)
            row.slotIndex = undefined;
        this.slots.fill(undefined);
        this.count = this.head = this.span = 0;
    }
    /**
     * @param {T[]} out
     * @returns {void}
     */
    appendTo(out) {
        for (let offset = 0; offset < this.span; offset++) {
            const row = this.slots[(this.head + offset) % this.slots.length];
            if (row)
                out.push(row);
        }
    }
    /**
     * @returns {IterableIterator<T>}
     */
    *[Symbol.iterator]() {
        for (let offset = 0; offset < this.span; offset++) {
            const row = this.slots[(this.head + offset) % this.slots.length];
            if (row)
                yield row;
        }
    }
    /**
     * @param {T} [previous]
     * @returns {T | undefined}
     */
    next(previous) {
        const index = previous?.slotIndex;
        if (index === undefined || this.slots[index] !== previous)
            return this.first;
        const start = (index - this.head + this.slots.length) % this.slots.length + 1;
        for (let offset = start; offset < this.span; offset++) {
            const row = this.slots[(this.head + offset) % this.slots.length];
            if (row)
                return row;
        }
    }
}
