// Empties a reused scratch array in place. Unlike `length = 0`, which drops the
// backing store, popping keeps it, so refilling the array does not reallocate it.
export function empty(list: unknown[]): void { while (list.length !== 0) list.pop(); }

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
