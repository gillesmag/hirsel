import { type Clock } from './browser.js';
import type { Options } from './client-api.js';
type SocketFactory = NonNullable<Options['socket']>;
type Delay<T> = number | ((data: T) => number);
type Timers = Pick<Clock, 'set' | 'clear'>;
export interface DelayingSocketOptions {
    sendMs?: Delay<Uint8Array>;
    receiveMs?: Delay<unknown>;
    createSocket?: SocketFactory;
    clock?: Timers;
}
/** Makes a test socket factory for Client.open or openPlace. */
export declare function delayingSocketForTest(options?: DelayingSocketOptions): SocketFactory;
export {};
