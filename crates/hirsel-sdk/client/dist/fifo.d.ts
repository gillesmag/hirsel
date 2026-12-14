export declare function empty(list: unknown[]): void;
type TableKey = bigint | string;
export declare class KeyTable<V> {
    private readonly keys;
    private readonly items;
    private readonly hashes;
    private count;
    private index;
    private shift;
    get size(): number;
    has(key: TableKey): boolean;
    get(key: TableKey): V | undefined;
    set(key: TableKey, value: V): void;
    delete(key: TableKey): boolean;
    clear(): void;
    values(): Generator<V>;
    private find;
    private place;
    private resize;
    private compact;
}
export interface Slotted {
    slotIndex?: number;
}
export declare class Fifo<T extends Slotted> {
    private slots;
    private head;
    private span;
    private count;
    get first(): T | undefined;
    get size(): number;
    add(item: T): void;
    delete(item: T): boolean;
    clear(): void;
    appendTo(out: T[]): void;
    [Symbol.iterator](): IterableIterator<T>;
    next(previous?: T): T | undefined;
}
export {};
