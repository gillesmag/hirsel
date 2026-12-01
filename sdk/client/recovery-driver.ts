import {
  CorruptState, fresh, intact, sameCaller,
  type Installation, type InstallationScope, type Lease, type QueueEdits, type Storage, type StreamEdits,
} from './persistence.js';
import type {Caller} from './protocol/frame.js';
import {intentBytes} from './publication-driver.js';
import type {Lane} from './lanes.js';
import type {Completion, DriverRequest, StepEffect, StreamState} from './protocol/step.js';

export class RecoveryDriver {
  constructor(private readonly storage: Storage, private readonly scope: InstallationScope) {}

  acquire(wait: boolean): Promise<Lease | null> {
    return this.storage.lock('install', wait);
  }

  async current(streams: Iterable<string>, caller: Caller | null): Promise<Installation | undefined> {
    let state: Installation | null;
    try { state = await this.storage.read(); }
    catch (error) {
      if (!(error instanceof CorruptState)) throw error;
      state = null;
    }
    if (!state || !intact(state)) {
      await this.storage.write(fresh(state?.installation));
      return;
    }
    if (state.installation !== this.scope.installation || state.generation !== this.scope.generation) return;
    for (const name of streams) {
      const record = state.streams[name];
      if (!record || !sameCaller(record.caller, caller)) return;
    }
    return state;
  }

  streams(lanes: Iterable<Lane>, records: StreamEdits, caller: Caller | null): StreamState[] {
    const streams: StreamState[] = [];
    for (const lane of lanes) {
      const record = records[lane.stream];
      if (!record?.id || !sameCaller(record.caller, caller)) continue;
      const pending = record.pending;
      streams.push({stream: record.id, next: record.next, retired: record.retired,
        pending: pending ? {tag: 'Some', value: {intent: intentBytes(pending.intent), queue: new Uint8Array(), order: pending.order,
          entry: pending.want, arguments: pending.args, phase: {tag: pending.inflight ? 'Sent' : 'Persisted', value: pending.p}}}
          : {tag: 'None'}});
    }
    return streams;
  }

  async commit(input: {state: Installation; lease: bigint; streams: StreamState[];
    issue(request: DriverRequest): StepEffect; complete(operation: bigint, completion: Completion): Promise<void>}): Promise<void> {
    const {state, lease, streams} = input;
    const effect = input.issue({tag: 'Storage', value: {tag: 'Persist', value: {lease, streams}}});
    try {
      await this.storage.write(state);
      await input.complete(effect.operation, {tag: 'Done'});
    } catch (error) {
      await input.complete(effect.operation, {tag: 'Failed', value: String(error)});
      throw error;
    }
  }
  async patch(streams: StreamEdits, queue: QueueEdits = {}): Promise<boolean> {
    try { return await this.storage.patch(this.scope, streams, queue); }
    catch (error) {
      if (!(error instanceof CorruptState)) throw error;
      await this.storage.write(fresh(this.scope.installation));
      return false;
    }
  }
}
