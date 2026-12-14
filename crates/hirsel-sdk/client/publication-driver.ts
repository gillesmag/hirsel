import type {Item} from './queues.js';
import type {QueueReply} from './protocol/frame.js';
import {eventCallback} from './event.js';
import {empty} from './fifo.js';
import type {BatchFrame, Proof, Sub} from './image.js';
import {frameFitCost, frameFits, publishBatchDirect, releaseBatchDirect, type KernelEvent, type KernelState, type Transition} from './kernel.js';
import type {Completion, Lane, Waiter} from './lanes.js';
import type {Outcome} from './outcome.js';
import type {Option} from './protocol/codec.js';
import type {CallCredit, Done, Frame, LocalDone, Round} from './protocol/frame.js';
import type {EndReason, Fate as CodecFate, Publication as CodecPublication, RecoveryIdentity} from './protocol/step.js';
import {fatePositions, type Fate, type Publication} from './publication.js';
import {current, type Event, type Phase} from './state.js';
import type {Subscriptions} from './subscriptions.js';

const maxU64 = 0xffffffffffffffffn;
type Update = Extract<Frame, {tag: 'Batch' | 'Reset' | 'Live' | 'Ended' | 'SendCredit' | 'LatestPosition'}>;

export function intentBytes(intent: bigint): Uint8Array {
  const bytes = new Uint8Array(16), view = new DataView(bytes.buffer);
  view.setBigUint64(0, intent >> 64n);
  view.setBigUint64(8, intent & maxU64);
  return bytes;
}

function codecFate({intent, deliveryVersion, outcome, localRefusal}: Fate, state: KernelState): CodecFate {
  const stored = state.pending.get(intent)?.intent;
  return {intent: stored && stored.byteLength === 16 ? stored : intentBytes(intent), outcome: outcome.tag === 'LocallyUnknown' ? {tag: 'LocallyUnknown'}
    : deliveryVersion !== undefined ? {tag: 'Runner', values: [outcome, deliveryVersion]}
    : {tag: 'LocalRefusal', value: localRefusal ?? outcome.tag}};
}

interface Delivery {
  readonly fate: Fate;
  readonly call?: Waiter;
}
interface Session {
  readonly plainReduce: boolean;
  phase(): Phase;
  state(): KernelState;
  owed(): RecoveryIdentity[];
  run(event: Event): Promise<void>;
  reduce(event: KernelEvent): Transition;
  publishVersion(epoch: number, version: bigint): void;
  inspectOutcomes(done: readonly Done[], local: readonly LocalDone[]): ReadonlyMap<bigint, number> | undefined;
  collectAnswers(rows: readonly Done[], version: bigint, seen: Set<Lane>, out: Completion[]): void;
  complete(done: readonly Completion[]): Promise<void>;
  outcomes(rows: readonly Done[], version: bigint): Promise<void>;
  adjacent(frames: readonly BatchFrame[], publish: (frame: BatchFrame) => boolean | Promise<boolean>): boolean | undefined | Promise<boolean | undefined>;
  handoff(publish: () => boolean): boolean | Promise<boolean>;
  ordered(rows: readonly QueueReply[], version: bigint): Promise<boolean>;
  finishLocal(id: bigint, outcome: Outcome<Uint8Array>, version?: bigint): Promise<void>;
  incompatible(code: number, epoch: number): Promise<void>;
  resubscribe(): Promise<void>;
  applyCredit(grant: CallCredit): void;
  pump(): void;
  // The token of the claimed queue the Runner named `handle` in this connection.
  queueOf(handle: bigint): bigint | undefined;
  // The handles whose images a publication changed, once it is published.
  published(subs: readonly Sub[]): void;
  // Suspends the Caller's kept images, durably, before a Reset is published.
  suspend(): Promise<void>;
}

export class PublicationDriver {
  private readonly observers = new Set<(unit: Publication) => void>();
  private deliveries?: Delivery[];
  private readonly scratchDeliveries: Delivery[] = [];
  private readonly deliveryPool: Array<{fate: {intent: bigint; outcome: Outcome<Uint8Array>; deliveryVersion: bigint}; call: Waiter}> = [];
  private deliveryPoolUsed = 0;
  private readonly completions: Completion[] = [];
  private readonly batchEnds: number[] = [];
  private readonly scratchFrameCosts: number[] = [];
  private readonly seen = new Set<Lane>();
  private adjacentEpoch = 0;
  private adjacentIndex = 0;
  private pendingVersion?: bigint;
  private pendingFrame?: BatchFrame;
  private pendingBytes?: number;
  private version?: bigint;
  // The queue progress the Rounds have reported since the last Reset or transport loss, by queue token.
  private progress: Proof = new Map();
  private terminal = false;
  // Counts invalidations, so a frame staged before one publishes none of its content after it.
  private cleared = 0;

  constructor(private readonly subscriptions: Subscriptions, private readonly session: Session) {}

  observe(listener: (unit: Publication) => void): () => void {
    this.observers.add(listener);
    return () => this.observers.delete(listener);
  }

  emit(unit: Publication, frame?: Frame, groups: Extract<CodecPublication, {tag: 'Batch'}>['value']['groups'] = [],
    owed?: RecoveryIdentity[]): boolean {
    const fates = unit.tag === 'Room' || unit.tag === 'Latest' ? [] : unit.fates.map(fate => codecFate(fate, this.session.state()));
    const version = (at?: bigint): Option<bigint> => at === undefined ? {tag: 'None'} : {tag: 'Some', value: at};
    let encoded: CodecPublication;
    switch (unit.tag) {
      case 'Batch': encoded = {tag: 'Batch', value: {version: version(unit.version), groups, fates}}; break;
      case 'Gap': encoded = {tag: 'Gap', value: {after: version(unit.after), handles: [...unit.handles], fates}}; break;
      case 'Room': encoded = {tag: 'Room', value: [...unit.parts]}; break;
      case 'Latest':
        encoded = {tag: 'Latest', values: [unit.stream, unit.latest
          ? {tag: 'Some', value: [unit.latest.position, unit.latest.digest]} : {tag: 'None'}]};
        break;
      case 'Ended': {
        const reason: EndReason = unit.handle !== undefined && typeof unit.reason !== 'string'
          ? {tag: 'Subscription', values: [unit.handle, unit.reason]}
          : unit.reason === 'Fenced' || unit.reason === 'StorageUnavailable'
            ? {tag: unit.reason} : {tag: 'Closed'};
        encoded = {tag: 'Ended', value: {reason, fates}}; break;
      }
    }
    this.session.reduce({tag: 'Offer', unit: encoded, fates: 'fates' in unit ? unit.fates : undefined, frame, owed});
    return this.publishPage(unit);
  }

  private publishPage(unit: Publication): boolean {
    const budget = this.session.state().open!.hard;
    const pulled = this.session.reduce({tag: 'Host', value: {tag: 'Pull', value: budget}}).pull;
    if (pulled.tag !== 'Some' || pulled.value.tag !== 'Page') return false;
    const {id, unit: page} = pulled.value.value;
    try {
      const visible: Publication = page.tag === 'Ended' && page.value.reason.tag === 'Capacity'
        ? {tag: 'Ended', reason: 'Capacity', fates: [], capacity: page.value.reason.value} : unit;
      for (const listen of [...this.observers]) eventCallback(() => listen(visible));
      return visible === unit;
    } finally {
      this.session.reduce({tag: 'Host', value: {tag: 'Release', value: id}});
    }
  }

  end(phase: Phase): void {
    if (!this.terminal && (phase.tag === 'Closed' || phase.tag === 'Fenced' || phase.tag === 'StorageUnavailable')) {
      this.terminal = true;
      this.emit({tag: 'Ended', reason: phase.tag, fates: []});
    }
  }

  invalidate(): void {
    this.cleared++;
    const after = this.version;
    const {handles, events} = this.subscriptions.clear();
    this.subscriptions.credit.reset();
    this.version = undefined;
    this.progress = new Map();
    if (handles.length) this.emit({tag: 'Gap', after, handles, events, fates: []});
  }

  private async capacity(frame: Update, epoch: number): Promise<void> {
    this.terminal = true;
    this.invalidate();
    this.emit({tag: 'Ended', reason: 'Capacity', fates: []}, frame, [], this.session.owed());
    await this.session.incompatible(1009, epoch);
  }

  async rawCapacity(bytes: bigint, epoch: number): Promise<void> {
    if (!current(this.session.phase(), {epoch})) return;
    this.terminal = true;
    this.invalidate();
    this.session.reduce({tag: 'Overflow', required: {bytes, work: 0n}, owed: this.session.owed()});
    this.publishPage({tag: 'Ended', reason: 'Capacity', fates: []});
    await this.session.incompatible(1009, epoch);
  }

  private clearScratchDeliveries(): void {
    const used = this.deliveryPoolUsed;
    if (used !== 0) {
      for (let i = 0; i < used; i++) {
        const slot = this.deliveryPool[i];
        slot.call = undefined as unknown as Waiter;
        slot.fate.outcome = undefined as unknown as Outcome<Uint8Array>;
      }
      this.deliveryPoolUsed = 0;
    }
    if (this.scratchDeliveries.length !== 0) empty(this.scratchDeliveries);
  }

  private readonly commitAdjacentBatch = (): boolean => {
    return this.publishBatch(this.pendingVersion, emptyContent, emptyEvents, this.scratchDeliveries, this.pendingFrame, undefined, this.pendingBytes);
  };

  private readonly publishAdjacentUnit = (frame: BatchFrame): boolean | Promise<boolean> => {
    const epoch = this.adjacentEpoch;
    const version = frame.values[0];
    if (this.session.phase().epoch !== epoch) {
      this.clearScratchDeliveries();
      return false;
    }
    const credit = frame.values[7];
    if (credit.tag === 'Some') this.session.applyCredit(credit.value);
    this.session.publishVersion(epoch, version);
    this.version = version;
    this.pendingVersion = version;
    this.pendingFrame = frame;
    this.pendingBytes = this.scratchFrameCosts[this.adjacentIndex++];
    const done = this.session.handoff(this.commitAdjacentBatch);
    if (done !== true && done !== false && done instanceof Promise) {
      return done.finally(() => {
        this.clearScratchDeliveries();
        this.pendingFrame = undefined;
        this.pendingBytes = undefined;
      });
    }
    this.clearScratchDeliveries();
    this.pendingFrame = undefined;
    this.pendingBytes = undefined;
    return done;
  };

  private finishAdjacent(frames: readonly BatchFrame[], count: number, prior: bigint, epoch: number,
    ok: boolean | undefined): void | Promise<void> {
    this.deliveries = undefined;
    this.clearScratchDeliveries();
    this.pendingFrame = undefined;
    this.pendingBytes = undefined;
    if (ok === undefined) return this.receiveAdjacentFallback(frames, count, prior, epoch);
    if (!ok) return this.session.incompatible(1008, epoch);
    if (count < frames.length) {
      if (frames[count].values[0] < prior) return this.session.incompatible(1008, epoch);
      return this.capacity(frames[count], epoch);
    }
    this.subscriptions.flushRooms();
    this.session.pump();
  }

  receiveAdjacent(frames: readonly BatchFrame[], epoch: number): void | Promise<void> {
    const phase = this.session.phase();
    if (phase.epoch !== epoch || frames.length === 0) return;
    if (phase.tag !== 'Ready') return this.receiveAdjacentNotReady(frames, epoch);
    if (frames[0].values[6].length) {
      let count = 0, prior = phase.version;
      const state = this.session.state();
      const costs = this.scratchFrameCosts;
      for (let i = 0; i < frames.length; i++) {
        const frame = frames[i];
        if (frame.values[0] < prior) break;
        const bytes = frameFitCost(state, frame);
        if (bytes < 0) break;
        costs[count] = bytes;
        prior = frame.values[0];
        count++;
      }
      if (count) {
        this.adjacentEpoch = epoch;
        this.adjacentIndex = 0;
        this.clearScratchDeliveries();
        this.deliveries = this.scratchDeliveries;
        let ok: boolean | undefined | Promise<boolean | undefined>;
        try {
          ok = this.session.adjacent(count === frames.length ? frames : frames.slice(0, count), this.publishAdjacentUnit);
        } catch (error) {
          this.deliveries = undefined;
          this.clearScratchDeliveries();
          this.pendingFrame = undefined;
          this.pendingBytes = undefined;
          throw error;
        }
        if (ok !== true && ok !== false && ok !== undefined && ok instanceof Promise) {
          return ok.then(res => this.finishAdjacent(frames, count, prior, epoch, res), error => {
            this.deliveries = undefined;
            this.clearScratchDeliveries();
            this.pendingFrame = undefined;
            this.pendingBytes = undefined;
            throw error;
          });
        }
        return this.finishAdjacent(frames, count, prior, epoch, ok);
      }
      return this.finishAdjacent(frames, count, prior, epoch, true);
    }
    return this.receiveAdjacentLegacy(frames, phase, epoch);
  }

  private async receiveAdjacentNotReady(frames: readonly BatchFrame[], epoch: number): Promise<void> {
    for (const frame of frames) await this.session.run({tag: 'Frame', frame, epoch});
  }

  private async receiveAdjacentFallback(frames: readonly BatchFrame[], count: number, prior: bigint, epoch: number): Promise<void> {
    for (const frame of frames.slice(0, count)) {
      if (!current(this.session.phase(), {epoch})) return;
      await this.receive(frame, epoch);
    }
    if (count < frames.length) {
      if (frames[count].values[0] < prior) await this.session.incompatible(1008, epoch);
      else await this.capacity(frames[count], epoch);
    }
    this.subscriptions.flushRooms();
    this.session.pump();
  }

  private async receiveAdjacentLegacy(frames: readonly BatchFrame[], phase: Extract<Phase, {tag: 'Ready'}>, epoch: number): Promise<void> {
    // One driver write can settle several units. Each owns its frame's version
    // before the write and is published in receive order after it completes.
    const complete = this.completions, ends = this.batchEnds, seen = this.seen;
    try {
      let prior = phase.version;
      let overflow: BatchFrame | undefined;
      for (const frame of frames) {
        const [version, , , , rows] = frame.values;
        if (!frameFits(this.session.state(), frame)) { overflow = frame; break; }
        try {
          if (version < prior) break;
          this.session.collectAnswers(rows, version, seen, complete);
        } catch {
          // A malformed frame can follow valid frames and contain valid leading rows.
          complete.length = ends.at(-1) ?? 0;
          break;
        }
        prior = version;
        ends.push(complete.length);
      }
      if (ends.length) await this.publishAdjacent(frames, ends, complete, epoch);
      if (overflow) await this.capacity(overflow, epoch);
      else if (ends.length < frames.length) await this.session.incompatible(1008, epoch);
    } finally {
      empty(complete); empty(ends);
      seen.clear();
    }
  }

  private async publishAdjacent(frames: readonly BatchFrame[], ends: readonly number[], complete: Completion[],
    epoch: number): Promise<void> {
    this.deliveries = [];
    await this.session.complete(complete);
    const deliveries = this.takeDeliveries();
    if (!current(this.session.phase(), {epoch})) return;
    let cursor = 0;
    for (let index = 0; index < ends.length; ++index) {
      const frame = frames[index];
      const version = frame.values[0];
      const credit = frame.values[7];
      if (credit.tag === 'Some') this.session.applyCredit(credit.value);
      await this.session.run({tag: 'PublishedVersion', epoch, version});
      this.version = version;
      const own = frames.length === 1 ? deliveries : deliveries.slice(cursor, ends[index]);
      cursor = ends[index];
      this.publishBatch(version, [], [], own, frame);
    }
    this.subscriptions.flushRooms();
    this.session.pump();
  }

  async receive(frame: Update, epoch: number): Promise<void> {
    if (!frameFits(this.session.state(), frame)) { await this.capacity(frame, epoch); return; }
    if (frame.tag === 'Batch') {
      const [version, , , , outcomes, local, ordered, credit, round] = frame.values;
      let staged: ReturnType<Subscriptions['stage']>;
      try { staged = this.subscriptions.stage(frame); }
      catch { await this.session.incompatible(1007, epoch); return; }
      const order = this.session.inspectOutcomes(outcomes, local);
      if (!staged || !order) { await this.session.incompatible(1008, epoch); return; }
      const {cleared} = this;
      this.deliveries = [];
      if (ordered.length && !await this.session.ordered(ordered, version)) {
        this.deliveries = undefined; await this.session.incompatible(1008, epoch); return;
      }
      if (outcomes.length !== 0) await this.session.outcomes(outcomes, version);
      if (local.length !== 0) await this.localOutcomes(local, version);
      const delivered = this.takeDeliveries(order);
      if (!current(this.session.phase(), {epoch}) || cleared !== this.cleared) {
        if (!ordered.length) this.publishBatch(version, [], [], delivered);
        return;
      }
      if (credit.tag === 'Some') this.session.applyCredit(credit.value);
      await this.session.run({tag: 'PublishedVersion', epoch, version});
      this.version = version;
      const publish = () => {
        const {content, seatLosses, subs} = this.subscriptions.commit(staged);
        if (round.tag === 'Some') this.advance(round.value);
        this.subscriptions.prove(staged.completes, round.tag === 'Some' ? round.value : undefined, this.progress);
        for (const notify of seatLosses) eventCallback(notify);
        const visible = this.publishBatch(version, content, staged.events, delivered, frame, staged.groups);
        this.session.published(subs);
        return visible;
      };
      if (!ordered.length) publish();
      else if (!await this.session.handoff(publish)) await this.session.incompatible(1008, epoch);
    } else if (frame.tag === 'Reset') {
      const [version, , , outcomes, local] = frame.values;
      const order = this.session.inspectOutcomes(outcomes, local);
      if (!order) { await this.session.incompatible(1008, epoch); return; }
      this.deliveries = [];
      const ordered = frame.values.at(-1) as QueueReply[];
      if (ordered.length && !await this.session.ordered(ordered, version)) {
        this.deliveries = undefined; await this.session.incompatible(1008, epoch); return;
      }
      if (outcomes.length !== 0) await this.session.outcomes(outcomes, version);
      if (local.length !== 0) await this.localOutcomes(local, version);
      const delivered = this.takeDeliveries(order);
      const after = this.version;
      this.session.reduce({tag: 'RetireInstances'});
      const {handles, events} = this.subscriptions.clear();
      this.version = undefined;
      this.progress = new Map();
      if (current(this.session.phase(), {epoch})) {
        await this.session.run({tag: 'PublishedVersion', epoch, version});
      }
      // A Reset ends every saved prefix: no kept image may reopen offline before a new Complete.
      await this.session.suspend();
      const publish = () => {
        const visible = this.emit({tag: 'Gap', after, handles, events, fates: delivered.map(row => row.fate)}, frame);
        if (visible) this.deliver(delivered);
        return visible;
      };
      if (!ordered.length) publish();
      else if (!await this.session.handoff(publish)) { await this.session.incompatible(1008, epoch); return; }
      if (current(this.session.phase(), {epoch})) {
        await this.session.resubscribe();
      }
    } else if (frame.tag === 'Live') {
      const incoming = this.subscriptions.receiveLive(frame.value);
      if ('code' in incoming) await this.session.incompatible(incoming.code, epoch);
      else this.emit({tag: 'Room', parts: incoming.parts}, frame);
    } else if (frame.tag === 'SendCredit') {
      this.subscriptions.credit.raise(frame.value);
    } else if (frame.tag === 'LatestPosition') {
      // The answer names the stream of the one outstanding ask; its digest is a SHA-256.
      const [stream, answer] = frame.values, asked = this.session.state().latest;
      const latest = answer.tag === 'Some' ? {position: answer.value[0], digest: answer.value[1]} : undefined;
      if (!asked || asked.t !== stream.t || asked.n !== stream.n || (latest && latest.digest.byteLength !== 32)) {
        await this.session.incompatible(1008, epoch);
        return;
      }
      this.emit({tag: 'Latest', stream, ...(latest && {latest})}, frame);
    } else if (frame.tag === 'Ended') {
      const [id, reason] = frame.values;
      const sub = this.subscriptions.find(id);
      if (sub) {
        // Every handle on the interest ends with its instance; the frame is charged once.
        const handles = this.subscriptions.ids(sub);
        this.subscriptions.remove(sub);
        handles.forEach((handle, i) => this.emit({tag: 'Ended', handle, reason, fates: []}, i === 0 ? frame : undefined));
      }
    }
  }
  // A queue with no issued position has no decision, so every image that proves progress already
  // proves it through no decision. Runner's seed Round later states the same.
  undecided(queue: bigint): void {
    if (this.progress.has(queue)) return;
    this.progress = new Map(this.progress).set(queue, null);
    this.subscriptions.undecided(queue);
  }
  // Only a handle the client claimed in this connection names a queue; an advance of any other,
  // retired or never assigned, proves nothing the client holds.
  private advance({advances}: Round): void {
    let next: Map<bigint, bigint | null> | undefined;
    for (const [handle, terminal] of advances) {
      const queue = this.session.queueOf(handle);
      if (queue !== undefined) (next ??= new Map(this.progress)).set(queue, terminal.tag === 'Some' ? terminal.value : null);
    }
    if (next) this.progress = next;
  }

  recovered(items: readonly Item[]): boolean {
    const deliveries = items.map(({call, record}) => ({
      call, fate: {intent: record.intent, outcome: record.delivery!.outcome, deliveryVersion: record.delivery!.version},
    }));
    const {handles, events} = this.subscriptions.clear();
    this.session.reduce({tag: 'RetireInstances'});
    const visible = this.emit({tag: 'Gap', after: this.version, handles, events, fates: deliveries.map(row => row.fate)});
    if (visible) this.deliver(deliveries);
    return visible;
  }

  record(delivery: Delivery): void {
    if (this.deliveries) this.deliveries.push(delivery);
    else this.publishBatch(undefined, [], [], [delivery]);
  }
  recordOrdered(call: Waiter, intent: bigint, outcome: Outcome<Uint8Array>, deliveryVersion: bigint, position?: bigint): void {
    // Only pool Delivery/Fate wrappers when strictly inside the non-tapped, zero-observer adjacent turn.
    if (this.deliveries === this.scratchDeliveries && this.session.plainReduce && this.observers.size === 0) {
      let slot: {fate: {intent: bigint; outcome: Outcome<Uint8Array>; deliveryVersion: bigint}; call: Waiter};
      if (this.deliveryPoolUsed < this.deliveryPool.length) {
        slot = this.deliveryPool[this.deliveryPoolUsed++];
        slot.call = call;
        slot.fate.intent = intent;
        slot.fate.outcome = outcome;
        slot.fate.deliveryVersion = deliveryVersion;
      } else {
        slot = {call, fate: {intent, outcome, deliveryVersion}};
        this.deliveryPool.push(slot);
        this.deliveryPoolUsed++;
      }
      this.scratchDeliveries.push(slot);
      return;
    }
    const fate = {intent, outcome, deliveryVersion};
    if (position !== undefined) fatePositions.set(fate, position);
    this.record({call, fate});
  }
  reject(call: Waiter, error: unknown): void {
    this.record({fate: {intent: call.intent, outcome: {tag: 'LocallyUnknown'}}});
    call.reject(error);
  }
  private async localOutcomes(rows: readonly LocalDone[], version: bigint): Promise<void> {
    for (const {id, outcome} of rows) {
      if (outcome.tag === 'Abandoned') await this.session.finishLocal(id, {tag: 'LocallyUnknown'});
      else await this.session.finishLocal(id, outcome, version);
    }
  }

  private takeDeliveries(order?: ReadonlyMap<bigint, number>): Delivery[] {
    const rows = this.deliveries ?? [];
    this.deliveries = undefined;
    if (order && rows.length > 1) rows.sort(({fate: a}, {fate: b}) =>
      (order.get(a.intent) ?? Number.MAX_SAFE_INTEGER) - (order.get(b.intent) ?? Number.MAX_SAFE_INTEGER));
    return rows;
  }
  private publishBatch(version: bigint | undefined, content: Extract<Publication, {tag: 'Batch'}>['content'],
    events: Extract<Publication, {tag: 'Batch'}>['events'], deliveries: readonly Delivery[],
    frame?: Frame, groups?: Extract<CodecPublication, {tag: 'Batch'}>['value']['groups'],
    precomputedBytes?: number): boolean {
    if (this.session.plainReduce && content.length === 0 && events.length === 0) {
      const hasObservers = this.observers.size > 0;
      const direct = publishBatchDirect(this.session.state(), frame, deliveries, hasObservers, precomputedBytes);
      if (direct === true) {
        this.deliver(deliveries);
        return true;
      }
      if (direct !== undefined) {
        const fates = new Array<Fate>(deliveries.length);
        for (let i = 0; i < deliveries.length; i++) fates[i] = deliveries[i].fate;
        const unit: Publication = version !== undefined
          ? {tag: 'Batch', version, content, events, fates}
          : {tag: 'Batch', content, events, fates};
        try {
          for (const listen of [...this.observers]) eventCallback(() => listen(unit));
        } finally {
          releaseBatchDirect(this.session.state(), direct);
        }
        this.deliver(deliveries);
        return true;
      }
    }
    const fates = deliveries === this.scratchDeliveries && this.deliveryPoolUsed > 0
      ? deliveries.map(({fate}) => ({intent: fate.intent, outcome: fate.outcome, deliveryVersion: fate.deliveryVersion}))
      : deliveries.map(row => row.fate);
    const visible = this.emit({tag: 'Batch', ...(version !== undefined && {version}), content, events, fates}, frame, groups);
    if (visible) this.deliver(deliveries);
    return visible;
  }
  private deliver(deliveries: readonly Delivery[]): void {
    for (let i = 0; i < deliveries.length; i++) {
      const {fate, call} = deliveries[i];
      call?.resolve(fate.outcome);
    }
  }
}

const emptyContent: Extract<Publication, {tag: 'Batch'}>['content'] = [];
const emptyEvents: Extract<Publication, {tag: 'Batch'}>['events'] = [];
