import type { Want } from './protocol/frame.js';
export declare function equal(a: Uint8Array, b: Uint8Array): boolean;
export declare const sameWant: (a: Want, b: Want) => boolean;
export declare const copyWant: (w: Want) => Want;
