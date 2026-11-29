import {
  CorruptState, fresh, intact, replaceRecords, sameCaller,
  type Installation, type Lease, type Storage,
} from './persistence.js';
import type {Caller} from './protocol/frame.js';
import {codecFate, intentBytes} from './publication-driver.js';
import type {Lane, Completion as LaneCompletion} from './lanes.js';
import type {Completion, DriverRequest, StepEffect, StoreRequest, StreamState} from './protocol/step.js';

export class RecoveryDriver {
  constructor(private readonly storage: Storage, private readonly installation: bigint,
    private readonly generation: bigint) {}

  acquire(wait: boolean): Promise<Lease | null> {
    return this.storage.lock('install', wait);
  }

  async current(streams: Iterable<string>, caller: Caller | null): Promise<Installation | undefined> {
    let state: Installation | null;
    try { state = await this.storage.read(replaceRecords); }
    catch (error) {
      if (!(error instanceof CorruptState)) throw error;
      state = null;
    }
    if (!state || !intact(state)) {
      await this.storage.write(fresh(state?.installation), replaceRecords);
      return;
    }
    if (state.installation !== this.installation || state.generation !== this.generation) return;
    for (const name of streams) {
      const record = state.streams[name];
      if (!record || !sameCaller(record.caller, caller)) return;
    }
    return state;
  }

  async write(effect: StepEffect, transaction: Installation): Promise<Completion> {
    const request = effect.request;
    if (request.tag !== 'Storage' || (request.value.tag !== 'Persist' && request.value.tag !== 'Settle'))
      throw new TypeError('Expected a storage write request');
    await this.storage.write(transaction, replaceRecords);
    return {tag: 'Done'};
  }
  streams(lanes: Iterable<Lane>, records: Installation['streams'], caller: Caller | null): StreamState[] {
    const streams: StreamState[] = [];
    for (const lane of lanes) {
      const record = records[lane.stream];
      if (!record?.id || !sameCaller(record.caller, caller)) continue;
      const pending = record.pending;
      streams.push({stream: record.id, next: record.next, retired: record.retired,
        pending: pending ? {tag: 'Some', value: {intent: intentBytes(pending.intent), order: pending.order,
          entry: pending.want, arguments: pending.args, phase: {tag: pending.inflight ? 'Sent' : 'Persisted', value: pending.p}}}
          : {tag: 'None'}});
    }
    return streams;
  }

  async commit(input: {state: Installation; settlements?: readonly LaneCompletion[]; lease: bigint; streams: StreamState[];
    issue(request: DriverRequest): StepEffect; complete(operation: bigint, completion: Completion): Promise<void>}): Promise<void> {
    const {state, settlements, lease, streams} = input;
    const payload = {lease, streams};
    const request: StoreRequest = settlements ? {tag: 'Settle', values: [payload, settlements.flatMap(row => {
      const pending = row.lane.record.pending;
      return pending ? [codecFate({intent: pending.intent, outcome: row.outcome, deliveryVersion: row.deliveryVersion})] : [];
    })]} : {tag: 'Persist', value: payload};
    const effect = input.issue({tag: 'Storage', value: request});
    try { await input.complete(effect.operation, await this.write(effect, state)); }
    catch (error) {
      await input.complete(effect.operation, {tag: 'Failed', value: String(error)});
      throw error;
    }
  }
}
