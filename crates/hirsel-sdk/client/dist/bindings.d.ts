import type { Want } from './protocol/frame.js';
export declare function equal(a: Uint8Array, b: Uint8Array): boolean;
export declare const copyWant: (w: Want) => Want;
export declare function indexWants(wants: readonly Want[]): (want: Want) => number | undefined;
export type FindWant = ReturnType<typeof indexWants>;
export declare function aliasWants(originals: readonly Want[], find: FindWant): FindWant;
