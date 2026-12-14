// Empties a reused scratch array in place. Unlike `length = 0`, which drops the
// backing store, popping keeps it, so refilling the array does not reallocate it.
export function empty(list: unknown[]): void { while (list.length !== 0) list.pop(); }

type TableKey = bigint | string;
const hashKey = (key: TableKey): number => {
  if (typeof key === 'bigint') return Math.imul(Number(BigInt.asUintN(32, key)), 0x9e3779b1) >>> 2;
  let h = 0x811c9dc5;
  for (let i = 0; i < key.length; i++) h = Math.imul(h ^ key.charCodeAt(i), 0x01000193);
  return Math.imul(h, 0x9e3779b1) >>> 2;
};

// An insertion-ordered Map for churning keys. A long-lived Map's superseded tables stay linked
// to its new ones and keep their copied values alive through minor GCs; this table reuses its arrays.
export class KeyTable<V> {
  private readonly keys: (TableKey | undefined)[] = [];
  private readonly items: (V | undefined)[] = [];
  private readonly hashes: number[] = [];
  private count = 0;
  private index = new Int32Array(16);
  private shift = 26;

  get size(): number { return this.count; }
  has(key: TableKey): boolean { return this.count !== 0 && this.find(key, hashKey(key)) >= 0; }
  get(key: TableKey): V | undefined {
    if (this.count === 0) return undefined;
    const at = this.find(key, hashKey(key));
    return at < 0 ? undefined : this.items[this.index[at] - 1];
  }
  set(key: TableKey, value: V): void {
    const hash = hashKey(key), at = this.count === 0 ? -1 : this.find(key, hash);
    if (at >= 0) { this.items[this.index[at] - 1] = value; return; }
    if (this.keys.length >= 2 * this.count + 8) this.compact();
    this.keys.push(key); this.items.push(value); this.hashes.push(hash);
    if (2 * ++this.count > this.index.length) this.resize(2 * this.index.length);
    else this.place(this.keys.length - 1);
  }
  delete(key: TableKey): boolean {
    if (this.count === 0) return false;
    const at = this.find(key, hashKey(key));
    if (at < 0) return false;
    const entry = this.index[at] - 1;
    this.keys[entry] = this.items[entry] = undefined;
    this.count--;
    const index = this.index, mask = index.length - 1;
    let hole = at;
    for (let next = (at + 1) & mask; index[next] !== 0; next = (next + 1) & mask) {
      const home = this.hashes[index[next] - 1] >>> this.shift;
      if (((next - home) & mask) >= ((next - hole) & mask)) { index[hole] = index[next]; hole = next; }
    }
    index[hole] = 0;
    if (index.length > 16 && 8 * this.count < index.length) this.resize(index.length / 2);
    return true;
  }
  clear(): void {
    this.keys.length = this.items.length = this.hashes.length = this.count = 0;
    this.index = new Int32Array(16);
    this.shift = 26;
  }
  *values(): Generator<V> {
    for (let i = 0; i < this.keys.length; i++) if (this.keys[i] !== undefined) yield this.items[i]!;
  }

  private find(key: TableKey, hash: number): number {
    const index = this.index, mask = index.length - 1;
    for (let at = hash >>> this.shift; ; at = (at + 1) & mask) {
      const entry = index[at];
      if (entry === 0) return -1;
      if (this.hashes[entry - 1] === hash && this.keys[entry - 1] === key) return at;
    }
  }
  private place(entry: number): void {
    const index = this.index, mask = index.length - 1;
    let at = this.hashes[entry] >>> this.shift;
    while (index[at] !== 0) at = (at + 1) & mask;
    index[at] = entry + 1;
  }
  private resize(capacity: number): void {
    this.index = new Int32Array(capacity);
    this.shift = 30 - Math.log2(capacity);
    for (let entry = 0; entry < this.keys.length; entry++) if (this.keys[entry] !== undefined) this.place(entry);
  }
  private compact(): void {
    const {keys, items, hashes} = this;
    let live = 0;
    for (let i = 0; i < keys.length; i++) {
      if (keys[i] === undefined) continue;
      keys[live] = keys[i]; items[live] = items[i]; hashes[live] = hashes[i]; live++;
    }
    keys.length = items.length = hashes.length = live;
    this.resize(this.index.length);
  }
}

// Items carry their slot so abort and settlement can remove any item in O(1).
export interface Slotted { slotIndex?: number }

export class Fifo<T extends Slotted> {
  private slots: (T | undefined)[] = new Array(8);
  private head = 0;
  private span = 0;
  private count = 0;

  get first(): T | undefined { return this.slots[this.head]; }
  get size(): number { return this.count; }

  add(item: T): void {
    if (this.span === this.slots.length) {
      const capacity = this.count * 2 > this.slots.length ? this.slots.length * 2 : this.slots.length;
      const slots = new Array<T | undefined>(capacity);
      let index = 0;
      for (const row of this) { row.slotIndex = index; slots[index++] = row; }
      this.slots = slots;
      this.head = 0;
      this.span = index;
    }
    const index = (this.head + this.span++) % this.slots.length;
    this.slots[index] = item;
    item.slotIndex = index;
    this.count++;
  }
  delete(item: T): boolean {
    const index = item.slotIndex;
    if (index === undefined || this.slots[index] !== item) return false;
    this.slots[index] = undefined;
    item.slotIndex = undefined;
    this.count--;
    while (this.span && !this.first) {
      this.head = (this.head + 1) % this.slots.length;
      this.span--;
    }
    return true;
  }
  clear(): void {
    for (const row of this) row.slotIndex = undefined;
    this.slots.fill(undefined);
    this.count = this.head = this.span = 0;
  }
  appendTo(out: T[]): void {
    for (let offset = 0; offset < this.span; offset++) {
      const row = this.slots[(this.head + offset) % this.slots.length];
      if (row) out.push(row);
    }
  }
  *[Symbol.iterator](): IterableIterator<T> {
    for (let offset = 0; offset < this.span; offset++) {
      const row = this.slots[(this.head + offset) % this.slots.length];
      if (row) yield row;
    }
  }

  next(previous?: T): T | undefined {
    const index = previous?.slotIndex;
    if (index === undefined || this.slots[index] !== previous) return this.first;
    const start = (index - this.head + this.slots.length) % this.slots.length + 1;
    for (let offset = start; offset < this.span; offset++) {
      const row = this.slots[(this.head + offset) % this.slots.length];
      if (row) return row;
    }
  }
}
