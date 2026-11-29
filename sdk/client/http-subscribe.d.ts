import type {Client} from './live.js';
import type {HttpOptions} from './delivery.js';
import type {HttpRequest} from './persistence.js';

export function subscribeHttp(client: Client, options: HttpOptions, binding: unknown,
  request: HttpRequest, codecs: unknown, subscription?: unknown): unknown;
