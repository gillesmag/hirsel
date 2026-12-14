import {BrowserStorage} from '../client/durable-browser.js';
import {assertPlaceHttpDestination, placeHttpPrefix} from '../client/delivery.js';
import {Client, ClientError} from '../client/live.js';
import {bind, identity, kind, stub, want} from './entries.js';

/**
 * Decode auth.Challenge.challenge before passing it to navigator.credentials.
 * @param {string} text
 */
export function passkeyChallenge(text) {
  if (!/^[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$/.test(text)) {
    throw new ClientError('InvalidChallenge');
  }
  return Uint8Array.from(atob(text.replace(/-/g, '+').replace(/_/g, '/') + '='), ch => ch.charCodeAt(0));
}

// Every option openPlace takes. Any other name is refused rather than ignored, so a callback
// the client no longer has fails loudly (connection state comes from observeState).
const placeOptions = new Set(['profile', 'credential', 'url', 'http', 'crashDurable', 'storage', 'wants',
  'kinds', 'stubs', 'identity', 'settings', 'open', 'frame', 'socket', 'clock', 'onPublication', 'onQueueCapacity', 'onRelease', 'returnedError']);

/**
 * @param {string | URL} path
 * @param {Partial<import('./place.js').PlaceOptions>} [options]
 */
export async function openPlace(path, options = {}) {
  for (const name of Object.keys(options)) {
    if (!placeOptions.has(name)) {
      const error = new ClientError('UnknownOption');
      error.message = `UnknownOption: openPlace has no option ${name}`;
      throw error;
    }
  }
  const url = new URL(path, location.href);
  const {profile, credential: requestedCredential, ...clientOptions} = options;
  const dev = profile === 'dev';
  const anonymous = requestedCredential === 'anonymous';
  const credential = anonymous ? undefined : requestedCredential;
  const loopback = url.hostname === 'localhost' || url.hostname === '[::1]' ||
    /^127(?:\.[0-9]{1,3}){3}$/.test(url.hostname);
  /** @param {URL} endpoint @param {string} origin */
  const allowed = (endpoint, origin) => endpoint.origin === origin &&
    !endpoint.username && !endpoint.password && !endpoint.search && !endpoint.hash;
  if ((dev ? !loopback || !['http:', 'https:'].includes(url.protocol) : url.protocol !== 'https:') ||
      !allowed(url, location.origin)) throw new ClientError('InvalidPlaceOrigin');
  if (!dev && !anonymous && typeof credential !== 'function') throw new ClientError('CredentialNeeded');
  const socket = new URL(url);
  socket.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  const {
    url: socketUrl = socket.href, http: httpOptions = {url: url.href},
    crashDurable = true, storage,
    wants = want, kinds = kind, stubs = stub, identity: expected = identity, ...forwarded
  } = clientOptions;
  const socketEndpoint = new URL(socketUrl);
  const httpUrl = new URL(httpOptions.url);
  if (socketEndpoint.protocol !== socket.protocol || httpUrl.protocol !== url.protocol ||
      !allowed(socketEndpoint, socket.origin) || !allowed(httpUrl, url.origin) ||
      placeHttpPrefix(httpUrl) !== placeHttpPrefix(url))
    throw new ClientError('InvalidPlaceOrigin');
  const installation = socketEndpoint.href === socket.href && httpUrl.href === url.href
    ? url.href : JSON.stringify([socketEndpoint.href, httpUrl.href]);
  const installStorage = storage ?? new BrowserStorage('hirsel:' + installation + ':' + expected.n_place);
  const fetchPlace = httpOptions.fetch ?? fetch;
  /** @type {Client | undefined} */
  let client;
  /** @type {typeof fetch} */
  const send = async (input, init) => {
    const request = new Request(input, init);
    assertPlaceHttpDestination(url, new URL(request.url));
    const headers = new Headers(request.headers);
    if (credential) {
      if (!client) throw new ClientError('CredentialNeeded');
      const current = await client.httpSubscribeCredential(request.signal);
      if (!current.authorization ||
          (headers.has('Authorization') && headers.get('Authorization') !== current.authorization)) {
        throw new ClientError('CredentialNeeded');
      }
      headers.set('Authorization', current.authorization);
      return fetchPlace(request, {headers, signal: AbortSignal.any([request.signal, current.signal]),
        mode: 'same-origin', credentials: 'omit', redirect: 'error'});
    }
    if (anonymous && headers.has('Authorization')) throw new ClientError('CredentialNeeded');
    return fetchPlace(request, {mode: 'same-origin', credentials: anonymous ? 'omit' : 'same-origin',
      redirect: 'error'});
  };

  const httpOptionsForClient = {...httpOptions, url: httpUrl.href, fetch: send};
  const connection = await Client.open({
    ...forwarded, credential, crashDurable, url: socketUrl, storage: installStorage, wants, kinds, stubs, identity: expected,
    http: httpOptionsForClient,
  });
  client = connection;
  const entries = bind(connection);
  const http = bindHttp(connection, httpOptionsForClient);
  return {...entries, http, get lastCloseCode() { return connection.lastCloseCode; },
    observe: connection.observe.bind(connection), observeState: connection.observeState.bind(connection),
    whenOpen: () => connection.whenOpen(), whenReady: () => connection.whenReady(),
    pending: connection.pending.bind(connection), acknowledge: connection.acknowledge.bind(connection),
    close: () => connection.close()};
}
