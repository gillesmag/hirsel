// The browser end of the SFU deployment (webrtc.md N1). The page joins the service's room
// through the shared client SDK, offers its initial sections and adds receive sections on demand,
// and answers the service's re-offers. Signals travel as `signal.Signal` room messages
// (RTC-8). `window.n1` is what the N1 harness drives; the buttons drive the same calls.
// Written by `hirsel sdk ts` (the client SDK and this place's bindings); run.py points esbuild there.
import {Client} from '../../../../sdk/client/live.js';
import {BrowserStorage} from '../../../../sdk/client/durable-browser.js';
import {bind, identity, kind, want} from 'generated/entries.js';

type Signal = any;
const enc = new TextEncoder();
const dec = new TextDecoder();

export interface Start {
  // Peers (the service and other browsers) to wait for before offering.
  peers: number;
  // 'udp' or 'tcp' for a relay-only session over TURN on that transport; absent for direct.
  relay?: 'udp' | 'tcp';
  turn?: string;
  audio?: boolean;
  video?: boolean;
  // Receive sections to include in the initial offer.
  receiveAudio?: number;
  receiveVideo?: number;
  // The audio level of the published tone, 0 to 1 (0 is silence).
  level?: number;
}

const log: string[] = [];
const signals: {from: number; direct: boolean; tag: string; values: unknown[]}[] = [];
const published: {peer: number; id: bigint; kind: number; encodings: number}[] = [];
const fenced: {peer: number; epoch: bigint}[] = [];
let room: any;
let pc: RTCPeerConnection | undefined;
let service: number | undefined;
let held: MediaStream | undefined;
let servers: {username: string; credential: string} | undefined;
let clientVersion = 0n;
let serverAnswered = 0n;
type Proposal = {version: bigint; accepted?: boolean; glare?: bigint; error?: string};
let proposal: Proposal | undefined;
let descriptions = Promise.resolve();
let subscriptions = Promise.resolve();

function serializeDescription(work: () => Promise<void>) {
  const next = descriptions.then(work);
  descriptions = next.catch(error => note(String(error)));
  return next;
}
let gain: GainNode | undefined;
let voice: MediaStreamTrack | undefined;
const subs: {id: bigint; kind: 'audio' | 'video'; mid: string; section: number; generation: string; primary: number; rtx?: number; version: string}[] = [];
const pending = new Map<bigint, {kind: 'audio' | 'video'; error?: string}>();
const waiters: (() => void)[] = [];

function note(line: string) {
  log.push(`${(performance.now() / 1000).toFixed(3)} ${line}`);
  console.log(`n1: ${line}`);
  const status = document.querySelector('#log');
  if (status) status.textContent = log.slice(-30).join('\n');
}

function wake() {
  for (const w of waiters.splice(0)) w();
}

async function until(test: () => boolean, ms: number, what: string) {
  const end = performance.now() + ms;
  while (!test()) {
    if (performance.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise<void>(resolve => { waiters.push(resolve); setTimeout(resolve, 50); });
  }
}

// The generated codec's shape for a sum value: `{tag}`, `{tag, value}` or `{tag, values}`.
function parts(s: Signal): unknown[] {
  if ('values' in s) return s.values;
  if ('value' in s) return [s.value];
  return [];
}

function say(s: Signal, to?: number) {
  room.send(s, to);
}

async function onSignal(from: number, s: Signal, direct: boolean) {
  const values = parts(s);
  signals.push({from, direct, tag: s.tag, values});
  note(`<- ${from}${direct ? '' : ' (room)'} ${s.tag}`);
  switch (s.tag) {
    case 'Servers': {
      service = from;
      servers = {username: dec.decode(values[0] as Uint8Array), credential: dec.decode(values[1] as Uint8Array)};
      break;
    }
    case 'Answer': {
      if (from !== service || !direct) break;
      await serializeDescription(async () => {
        const request = proposal;
        if (!pc || !request || request.version !== values[0] || request.glare || request.accepted) return;
        try {
          await pc.setRemoteDescription({type: 'answer', sdp: dec.decode(values[1] as Uint8Array)});
          request.accepted = true;
        } catch (error) {
          request.error = String(error);
        }
      });
      break;
    }
    case 'Glare': {
      const version = values[0] as bigint;
      if (direct && from === service && proposal && version > serverAnswered) proposal.glare = version;
      break;
    }
    case 'Offer': {
      if (!direct || from !== service) break;
      await serializeDescription(async () => {
        if (!pc) return;
        const version = values[0] as bigint;
        if (pc.signalingState === 'have-local-offer') {
          if (proposal) proposal.glare = version;
          await pc.setLocalDescription({type: 'rollback'});
        }
        await pc.setRemoteDescription({type: 'offer', sdp: dec.decode(values[1] as Uint8Array)});
        await pc.setLocalDescription(await pc.createAnswer());
        say({tag: 'Answer', values: [version, enc.encode(pc.localDescription!.sdp)]}, from);
        serverAnswered = version;
      });
      break;
    }
    case 'Published': {
      // A joining peer is told the room's publications as well as hearing new ones, so
      // one id can arrive twice (RTC-8 Joining).
      const id = values[1] as bigint;
      if (!published.some(p => p.id === id)) published.push({peer: Number(values[0]), id, kind: Number(values[2]), encodings: Number(values[3])});
      break;
    }
    case 'Subscribed': {
      if (!direct || from !== service) break;
      const id = values[0] as bigint;
      const request = pending.get(id);
      if (request && !request.error && !subs.some(s => s.id === id)) {
        const source = values[4] as {primary: number; rtx: {tag: 'None'} | {tag: 'Some'; value: number}; version: bigint};
        subs.push({id, primary: source.primary, rtx: source.rtx.tag === 'Some' ? source.rtx.value : undefined,
          version: String(source.version), kind: request.kind, section: Number(values[1]), mid: dec.decode(values[2] as Uint8Array), generation: String(values[3])});
      }
      break;
    }
    case 'Unsubscribed': {
      if (!direct || from !== service) break;
      const id = values[0] as bigint;
      const index = subs.findIndex(sub => sub.id === id);
      if (index >= 0) subs.splice(index, 1);
      pending.delete(id);
      break;
    }
    case 'Refused': {
      if (!direct || from !== service) break;
      const request = values[1] as Signal;
      const id = parts(request)[0] as bigint;
      const reason = `refused ${request.tag} ${id ?? ''} (code ${values[0]})`;
      if (request.tag === 'ForSubscribe' && pending.has(id)) pending.get(id)!.error = reason;
      if (request.tag === 'ForOffer' && proposal?.version === id) proposal.error = reason;
      note(reason);
      break;
    }
    case 'Unpublished': {
      // The owner departed: its publication and our subscription to it are gone, and
      // the section is free for the next subscription (RTC-8 Departures).
      const id = values[0] as bigint;
      if (pending.has(id)) pending.get(id)!.error = `publication ${id} was withdrawn`;
      const p = published.findIndex(x => x.id === id);
      if (p >= 0) published.splice(p, 1);
      const s = subs.findIndex(x => x.id === id);
      if (s >= 0) subs.splice(s, 1);
      break;
    }
    case 'Fenced': {
      fenced.push({peer: Number(values[0]), epoch: values[1] as bigint});
      break;
    }
  }
  wake();
}

// A steady 440 Hz tone at `level`, from WebAudio where the browser runs it; headless
// Firefox's AudioContext never leaves "suspended", so there the fake microphone's
// steady tone (media.navigator.streams.fake) stands in. Silence is `enabled = false`,
// which sends digital silence on either source.
async function tone(level: number): Promise<MediaStreamTrack> {
  const context = new AudioContext();
  const running = await Promise.race([context.resume().then(() => true), new Promise<boolean>(r => setTimeout(() => r(false), 1500))]);
  if (running && context.state === 'running') {
    const oscillator = context.createOscillator();
    oscillator.frequency.value = 440;
    gain = context.createGain();
    gain.gain.value = level;
    const sink = context.createMediaStreamDestination();
    oscillator.connect(gain).connect(sink);
    oscillator.start();
    voice = sink.stream.getAudioTracks()[0];
  } else {
    void context.close();
    note('tone from the fake microphone');
    voice = (await navigator.mediaDevices.getUserMedia({audio: true})).getAudioTracks()[0];
  }
  voice.enabled = level > 0;
  return voice;
}

function preferVp8(t: RTCRtpTransceiver) {
  const caps = RTCRtpReceiver.getCapabilities('video');
  if (!caps || !t.setCodecPreferences) return;
  // RTP-14: flexfec-03 stays, so a receiving section offers it and the service protects it.
  const vp8 = caps.codecs.filter(c => /VP8|rtx|flexfec-03/i.test(c.mimeType));
  t.setCodecPreferences(vp8);
}

async function start(o: Start) {
  const url = new URL('/hirsel', location.href);
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  const client = await Client.open({
    url: url.href, crashDurable: true, wants: want, kinds: kind, identity, storage: new BrowserStorage(`n1-${crypto.randomUUID()}`),
    onDiagnostic: (message: string) => note(`diagnostic ${message}`),
  });
  await client.whenReady();
  const api: any = bind(client);
  const roomNumber = Number(new URLSearchParams(location.search).get('room') ?? '0');
  if (!Number.isInteger(roomNumber) || roomNumber < 0 || roomNumber > 0xffffffff) throw new Error('invalid room number');
  room = api.room.main.admit(roomNumber, {
    onMessage: (from: number, message: Signal, direct: boolean) => { void onSignal(from, message, direct); },
    onPeers: () => wake(),
  });
  client.observe(unit => {
    if (unit.tag === 'Ended' && unit.handle === room.id) {
      note(`room ended ${JSON.stringify(unit.reason, (_, v) => typeof v === 'bigint' ? String(v) : v)}`);
    }
  });
  await until(() => room.self !== undefined && room.peers().size >= o.peers + 1 && servers !== undefined, 20000, 'the room and Servers');
  note(`self ${room.self}, service ${service}, ${room.peers().size} peers`);
  const config: RTCConfiguration = {bundlePolicy: 'max-bundle', rtcpMuxPolicy: 'require'};
  if (o.relay) {
    config.iceServers = [{urls: `turn:${o.turn}?transport=${o.relay}`, ...servers!}];
    config.iceTransportPolicy = 'relay';
  }
  // Firefox offers loopback and private host candidates only to a page that is capturing
  // (with media.navigator.permission.fake), so a page that publishes nothing still opens
  // the fake microphone and holds it while the call lasts.
  if (!o.audio && !o.video) held = await navigator.mediaDevices.getUserMedia({audio: true}).catch(() => undefined);
  pc = new RTCPeerConnection(config);
  pc.oniceconnectionstatechange = async () => {
    note(`ice ${pc!.iceConnectionState}`);
    if (pc!.iceConnectionState === 'failed') for (const c of (await stats()).candidates) note(c);
  };
  pc.onconnectionstatechange = async () => {
    note(`connection ${pc!.connectionState}`);
    if (pc!.connectionState !== 'failed') return;
    const report = await pc!.getStats();
    report.forEach((r: any) => {
      if (r.type === 'transport' || r.type === 'candidate-pair' || r.type.endsWith('candidate') || r.type === 'certificate') note(`${r.type} ${JSON.stringify(r)}`);
    });
  };
  if (o.audio) {
    note('tone');
    pc.addTransceiver(await tone(o.level ?? 0.5), {direction: 'sendonly'});
  }
  if (o.video) {
    note('camera');
    const media = await navigator.mediaDevices.getUserMedia({video: {width: 1280, height: 720, frameRate: 30}});
    const t = pc.addTransceiver(media.getVideoTracks()[0], {direction: 'sendonly', sendEncodings: [
      {rid: 'q', scaleResolutionDownBy: 4, maxBitrate: 150000},
      {rid: 'h', scaleResolutionDownBy: 2, maxBitrate: 500000},
      {rid: 'f', maxBitrate: 1500000},
    ]});
    preferVp8(t);
  }
  for (let i = 0; i < (o.receiveAudio ?? 0); i++) pc.addTransceiver('audio', {direction: 'recvonly'});
  for (let i = 0; i < (o.receiveVideo ?? 0); i++) preferVp8(pc.addTransceiver('video', {direction: 'recvonly'}));
  await offerSections();
  await until(() => pc!.connectionState === 'connected', 20000, 'DTLS');
  return {self: room.self, service};
}

// signal.OFFER_MAX: the longest offer SDP the service builds a session from.
const OFFER_MAX = 32000;

async function offerSections() {
  for (;;) {
    const request: Proposal = {version: ++clientVersion};
    proposal = request;
    let retry: ReturnType<typeof setInterval> | undefined;
    try {
      await serializeDescription(async () => {
        await pc!.setLocalDescription(await pc!.createOffer());
        const text = enc.encode(pc!.localDescription!.sdp);
        if (text.length > OFFER_MAX) throw new Error(`offer exceeds ${OFFER_MAX} bytes`);
        const send = () => say({tag: 'Offer', values: [request.version, text]}, service);
        send();
        retry = setInterval(() => { if (!request.glare && !request.accepted && !request.error) send(); }, 2000);
      });
      await until(() => Boolean(request.accepted || request.glare || request.error), 20000, 'the answer');
      if (request.error) throw new Error(request.error);
      if (request.accepted) return;
      await until(() => serverAnswered >= request.glare!, 20000, 'the server offer');
    } finally {
      clearInterval(retry);
      await serializeDescription(async () => {
        if (pc?.signalingState === 'have-local-offer') await pc.setLocalDescription({type: 'rollback'});
      });
      proposal = undefined;
    }
  }
}

function layer(encoding: number) {
  return {tag: 'Layer', values: [encoding, 0, 255]};
}

function bindingInstalled(id: bigint) {
  const sub = subs.find(s => s.id === id);
  const origin = /^o=\S+ \d+ (\d+) /m.exec(pc?.currentRemoteDescription?.sdp ?? '');
  return sub !== undefined && origin !== null && BigInt(origin[1]) >= BigInt(sub.version);
}

function subscribe(publication: bigint | number, kind: 'audio' | 'video', encoding = 2) {
  const next = subscriptions.then(() => subscribeOne(publication, kind, encoding));
  subscriptions = next.catch(() => {});
  return next;
}

async function subscribeOne(publication: bigint | number, kind: 'audio' | 'video', encoding = 2) {
  const id = BigInt(publication);
  if (subs.some(s => s.id === id)) return;
  const existing = pending.get(id);
  const request = existing ?? {kind, error: undefined};
  if (!existing) pending.set(id, request);
  try {
    const free = pc!.getTransceivers().some(t => t.receiver.track.kind === kind &&
      (t.currentDirection === 'recvonly' || t.currentDirection === 'sendrecv') &&
      !subs.some(s => s.mid === t.mid));
    if (!free) {
      const t = pc!.addTransceiver(kind, {direction: 'recvonly'});
      if (kind === 'video') preferVp8(t);
      await offerSections();
    }
    if (!existing) say({tag: 'Subscribe', values: [id, kind === 'video' ? layer(encoding) : layer(0)]}, service);
    await until(() => request.error !== undefined || bindingInstalled(id), 20000, `subscription to ${id}`);
    if (request.error) throw new Error(request.error);
  } finally {
    if (!existing) pending.delete(id);
  }
}

function retarget(id: bigint | number, encoding: number) {
  say({tag: 'Target', values: [BigInt(id), layer(encoding)]}, service);
}

function level(value: number) {
  if (gain) gain.gain.value = value;
  if (voice) voice.enabled = value > 0;
}

function leave() {
  room.leave();
}

async function stats() {
  const report = await pc!.getStats();
  const inbound: Record<string, unknown>[] = [];
  const outbound: Record<string, unknown>[] = [];
  let pair: Record<string, unknown> | undefined;
  const byId = new Map<string, any>();
  report.forEach((s: any) => byId.set(s.id, s));
  report.forEach((s: any) => {
    if (s.type === 'inbound-rtp') {
      inbound.push({mid: s.mid ?? null, kind: s.kind, ssrc: s.ssrc, bytes: s.bytesReceived, packets: s.packetsReceived,
        frames: s.framesDecoded ?? null, width: s.frameWidth ?? null, height: s.frameHeight ?? null,
        lost: s.packetsLost ?? null, nacks: s.nackCount ?? null, plis: s.pliCount ?? null, firs: s.firCount ?? null, dropped: s.framesDropped ?? null, keyframes: s.keyFramesDecoded ?? null,
        fec: s.fecPacketsReceived ?? null, fecDiscarded: s.fecPacketsDiscarded ?? null});
    } else if (s.type === 'outbound-rtp') {
      outbound.push({mid: s.mid ?? null, kind: s.kind, rid: s.rid ?? null, bytes: s.bytesSent, frames: s.framesEncoded ?? null,
        width: s.frameWidth ?? null, height: s.frameHeight ?? null, limit: s.qualityLimitationReason ?? null,
        plis: s.pliCount ?? null, firs: s.firCount ?? null, nacks: s.nackCount ?? null, keyframes: s.keyFramesEncoded ?? null, target: s.targetBitrate ?? null});
    } else if (s.type === 'candidate-pair' && (s.selected || s.nominated) && s.state === 'succeeded') {
      const local = byId.get(s.localCandidateId);
      const remote = byId.get(s.remoteCandidateId);
      pair = {local: local?.candidateType, relayProtocol: local?.relayProtocol ?? null, protocol: local?.protocol,
        remote: remote?.candidateType, remoteAddress: `${remote?.address}:${remote?.port}`};
    }
  });
  // Transport-level selected pair (Chromium reports it on the transport).
  report.forEach((s: any) => {
    if (s.type === 'transport' && s.selectedCandidatePairId) {
      const p = byId.get(s.selectedCandidatePairId);
      const local = p && byId.get(p.localCandidateId);
      const remote = p && byId.get(p.remoteCandidateId);
      if (local) pair = {local: local.candidateType, relayProtocol: local.relayProtocol ?? null, protocol: local.protocol,
        remote: remote?.candidateType, remoteAddress: `${remote?.address}:${remote?.port}`};
    }
  });
  const candidates: string[] = [];
  report.forEach((s: any) => {
    if (s.type === 'local-candidate' || s.type === 'remote-candidate') {
      candidates.push(`${s.type} ${s.candidateType} ${s.protocol} ${s.address}:${s.port}${s.relayProtocol ? ' via ' + s.relayProtocol : ''}`);
    } else if (s.type === 'candidate-pair') {
      const l = byId.get(s.localCandidateId), r = byId.get(s.remoteCandidateId);
      candidates.push(`pair ${s.state} ${l?.address}:${l?.port} -> ${r?.address}:${r?.port} sent ${s.requestsSent ?? '?'} got ${s.responsesReceived ?? '?'}`);
    }
  });
  return {inbound, outbound, pair, candidates, subs: subs.map(s => ({...s, id: String(s.id)}))};
}

function state() {
  return {
    self: room?.self, service, peers: room ? [...room.peers().keys()].map(Number) : [], log: log.slice(),
    signals: signals.map(s => ({...s, values: s.values.map(v => v instanceof Uint8Array ? `${v.length} bytes` : typeof v === 'bigint' ? String(v) : v)})),
    published: published.map(p => ({...p, id: String(p.id)})),
    fenced: fenced.map(f => ({...f, epoch: String(f.epoch)})),
    remote: pc?.remoteDescription?.sdp,
    local: pc?.localDescription?.sdp,
  };
}

(window as any).n1 = {start, subscribe, retarget, level, leave, stats, state, until};

// By hand: Join publishes a tone and the camera and subscribes to every publication.
document.querySelector('#join')?.addEventListener('click', async () => {
  const relay = (document.querySelector('#relay') as HTMLSelectElement).value as '' | 'udp' | 'tcp';
  await start({peers: 1, audio: true, video: true, relay: relay || undefined,
    turn: `${location.hostname}:${(document.querySelector('#turn') as HTMLInputElement).value}`});
  setInterval(() => {
    for (const p of published) {
      if (p.peer !== room.self && !pending.has(p.id) && !subs.some(s => s.id === p.id)) {
        void subscribe(p.id, p.kind === 0 ? 'audio' : 'video').catch(error => note(String(error)));
      }
    }
  }, 500);
});
