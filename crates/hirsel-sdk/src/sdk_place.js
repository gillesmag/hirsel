import {BrowserStorage} from '../client/durable-browser.js';
import {Client, ClientError} from '../client/live.js';
import {bind, identity, kind, want} from './entries.js';

/** Decode auth.Challenge.challenge before passing it to navigator.credentials. */
export function passkeyChallenge(text) {
  if (!/^[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$/.test(text)) {
    throw new ClientError('InvalidChallenge');
  }
  return Uint8Array.from(atob(text.replace(/-/g, '+').replace(/_/g, '/') + '='), ch => ch.charCodeAt(0));
}

export async function openPlace(path, options = {}) {
  const url = new URL(path, location.href);
  const dev = options.profile === 'dev';
  const loopback = url.hostname === 'localhost' || url.hostname === '[::1]' ||
    /^127(?:\.[0-9]{1,3}){3}$/.test(url.hostname);
  if ((dev ? !loopback || !['http:', 'https:'].includes(url.protocol) : url.protocol !== 'https:') ||
      url.origin !== location.origin || url.username ||
      url.password || url.search || url.hash) throw new ClientError('InvalidPlaceOrigin');
  const {credential} = options;
  if (!dev && typeof credential !== 'function') throw new ClientError('CredentialNeeded');
  const socket = new URL(url);
  socket.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  let client;
  const send = async (input, init) => {
    const request = new Request(input, init);
    if (new URL(request.url).origin !== url.origin) throw new ClientError('InvalidPlaceOrigin');
    const headers = new Headers(request.headers);
    if (credential) {
      if (!client) throw new ClientError('CredentialNeeded');
      const current = await client.httpSubscribeCredential(request.signal);
      if (!current.authorization ||
          (headers.has('Authorization') && headers.get('Authorization') !== current.authorization)) {
        throw new ClientError('CredentialNeeded');
      }
      headers.set('Authorization', current.authorization);
      return fetch(request, {headers, signal: AbortSignal.any([request.signal, current.signal]),
        mode: 'same-origin', credentials: 'omit', redirect: 'error'});
    }
    return fetch(request, {mode: 'same-origin', credentials: 'same-origin', redirect: 'error'});
  };

  const connection = await Client.open({
    settings: options.settings, crashDurable: true, url: socket.href, storage: new BrowserStorage('hirsel:' + url.href + ':' + identity.n_place),
    wants: want, kinds: kind, identity, credential,
    http: {url: url.href, fetch: send}, onState: options.onState, onRecovered: options.onRecovered,
    onCallTiming: options.onCallTiming, onPublication: options.onPublication,
  });
  client = connection;
  const entries = bind(connection);
  const http = bindHttp(connection, {url: url.href, fetch: send});
  return {...entries, http, observe: connection.observe.bind(connection), whenReady: () => connection.whenReady(),
    close: () => connection.close()};
}
