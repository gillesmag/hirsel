import type {Clock} from './browser.js';
import type {Codec} from './protocol/codec.js';
import type {Frame} from './protocol/frame.js';

// The link's round trip in microseconds, from the session's own Ping and Pong frames. `srttUs`
// and `rttvarUs` are RFC 6298's smoothed round trip and its variation (section 2, alpha 1/8 and
// beta 1/4); `minUs` is the least sample of the session and `samples` how many it has seen.
export interface RoundTrip {
  readonly srttUs: number; readonly rttvarUs: number; readonly minUs: number; readonly samples: number;
}

// Integer arithmetic, the same in runner.wire_client: the variation moves first, against the
// smoothed value before this sample (RFC 6298 section 2.3).
export function observeRoundTrip(previous: RoundTrip | undefined, sampleUs: number): RoundTrip {
  if (!previous) return {srttUs: sampleUs, rttvarUs: Math.floor(sampleUs / 2), minUs: sampleUs, samples: 1};
  return {
    rttvarUs: Math.floor((3 * previous.rttvarUs + Math.abs(previous.srttUs - sampleUs)) / 4),
    srttUs: Math.floor((7 * previous.srttUs + sampleUs) / 8),
    minUs: Math.min(previous.minUs, sampleUs),
    samples: previous.samples + 1,
  };
}

// The first probes come quickly so a new session has an estimate within a second.
const settleSamples = 8, settleMs = 100, steadyMs = 1000;

// One socket's probe: one Ping outstanding at a time, each answered by a Pong with its nonce.
export class LinkProbe {
  estimate?: RoundTrip;
  private nonce = 0n;
  private sentUs?: number;
  private timer?: unknown;

  constructor(private readonly clock: Clock, private readonly codec: Codec<Frame>,
    private readonly write: (bytes: Uint8Array) => void) {}

  private nowUs(): number { return this.clock.monotonicUs?.() ?? Math.floor(performance.now() * 1000); }

  start(): void {
    this.stop();
    this.estimate = undefined;
    this.send();
  }
  stop(): void {
    if (this.timer !== undefined) this.clock.clear(this.timer);
    this.timer = undefined;
    this.sentUs = undefined;
  }
  private send(): void {
    this.timer = undefined;
    this.nonce++;
    this.sentUs = this.nowUs();
    try { this.write(this.codec.encode({tag: 'Ping', value: this.nonce})); } catch { this.sentUs = undefined; }
  }
  // True when `data` is this probe's business: a Pong, which no other reader sees. The
  // arrival is read here, on the socket's own event, ahead of the client's queued work.
  receive(data: unknown): boolean {
    const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : data;
    if (!(bytes instanceof Uint8Array) || bytes.byteLength !== 12) return false;
    const nowUs = this.nowUs();
    let frame: Frame;
    try { frame = this.codec.decode(bytes); } catch { return false; }
    if (frame.tag !== 'Pong') return false;
    if (this.sentUs === undefined || frame.value !== this.nonce) return true;
    this.estimate = observeRoundTrip(this.estimate, Math.max(0, nowUs - this.sentUs));
    this.sentUs = undefined;
    this.timer = this.clock.set(() => this.send(), this.estimate.samples < settleSamples ? settleMs : steadyMs);
    return true;
  }
}
