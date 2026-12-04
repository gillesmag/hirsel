import type {Frame, StorePosition} from './protocol/frame.js';

type Welcome = Extract<Frame, {tag: 'Welcome'}>;
type Update = Extract<Frame, {tag: 'Batch' | 'Reset' | 'Live' | 'Ended' | 'SendCredit' | 'LatestPosition'}>;
type Credential = {bytes: Uint8Array; refused?: Uint8Array};

interface Epoch { readonly epoch: number }
interface Dormant extends Epoch { backoff: number; credential?: Credential }
type Attempt = {tag: 'Idle' | 'Preparing' | 'WebSocket' | 'Retry'} | {tag: 'Http'; p: bigint};
// One lane per leased stream. A successor waits for settlement of its predecessor (STORE §1.8 S7).
interface Lane { readonly attempt: Attempt; readonly backoff: number }
type Stopped = 'Fenced' | 'StorageUnavailable' | 'Closed';
type OpenRefusal = {tag: 'Behind'; applied: StorePosition} | {tag: 'BookmarkReset'};
type Reconnectable = (Dormant & ({tag: 'Backoff' | 'Incompatible' | 'ConnectDenied'} | OpenRefusal)) |
  (Epoch & {tag: 'Unbound' | 'BindingRevoked'; backoff: number});
type LostCall = 'LocallyUnknown';
type Connection =
  | (Dormant & {tag: 'Opening' | 'AwaitWelcome' | 'Binding'})
  | (Dormant & {tag: 'Placing'; remaining: number; welcomedAt: number})
  | (Dormant & {tag: 'Ready'; welcomedAt: number; version: bigint; attempts: Map<number, Lane>});
type Loss = ({tag: 'ConnectDenied'} | {tag: 'BindingRevoked'} | {tag: 'Transient'} | {tag: 'Incompatible'; code: number} |
  {tag: 'CredentialLost'}) & {closeCode?: number};

export type Phase =
  | Connection
  | Reconnectable
  | (Dormant & {tag: 'Starting'})
  | (Epoch & {tag: 'Initial'; backoff: number})
  | (Dormant & {tag: 'Acquiring'; backoff: number; request: {tag: 'Initial'} | {tag: 'Refresh'; refused?: Uint8Array}})
  | (Dormant & {tag: 'Losing'; loss: Loss})
  | (Epoch & {tag: 'SubjectTooLong'; limit: bigint; actual: bigint})
  | (Epoch & {tag: Stopped});

export type Event =
  | {tag: 'Start' | 'Reconnect'}
  | (Epoch & {tag: 'Begin' | 'SocketOpen' | 'LossRecorded' | 'BackoffElapsed'})
  | (Epoch & {tag: 'RetryElapsed' | 'CallFinished' | 'RetryCall'; lane: number})
  | (Epoch & {tag: 'StableElapsed'; at: number})
  | (Epoch & {tag: 'CredentialResult'; bytes?: Uint8Array})
  | (Epoch & {tag: 'SocketLost'; code?: number})
  | (Epoch & {tag: 'Frame'; frame: Frame})
  | (Epoch & {tag: 'WelcomeBound'; at: number})
  | (Epoch & {tag: 'PublishedVersion'; version: bigint})
  | (Epoch & {tag: 'PrepareCall'; lane: number})
  | (Epoch & {tag: 'SendCall'; lane: number; delivery: {tag: 'WebSocket'} | {tag: 'Http'; p: bigint}})
  | (Epoch & {tag: 'Transient'})
  | (Epoch & {tag: 'Incompatible'; code: number})
  | {tag: 'CredentialLost'; cause: string}
  | {tag: 'Unbound'; cause: string}
  | {tag: 'Stop'; state: Stopped; outcome?: LostCall; cause?: unknown};

export type Action =
  | {tag: 'CancelTimers' | 'ClearSubscriptions' | 'CloseSocket' | 'OpenSocket' | 'SendHello' | 'ResetReady' | 'ContinueFrame'}
  | {tag: 'RecordLoss'; closeCode?: number}
  | {tag: 'Begin' | 'SendPending'}
  | {tag: 'State'; state: 'Connecting' | 'Ready' | 'Backoff' | 'ConnectDenied' | 'BindingRevoked' | 'CredentialNeeded' | 'Incompatible' | 'Unbound' | 'SubjectTooLong' | OpenRefusal['tag'] | Stopped}
  | {tag: 'RefreshCredential'}
  | {tag: 'BindWelcome'; frame: Welcome}
  | {tag: 'Credit'; frame: Extract<Frame, {tag: 'Credit'}>}
  | {tag: 'WindowRefused'; frame: Extract<Frame, {tag: 'WindowRefused'}>}
  | {tag: 'Placed'; index: number; entry: Extract<Frame, {tag: 'Placed'}>['value']}
  | {tag: 'Update'; frame: Update}
  | {tag: 'ArmBackoff'; maxMs: number}
  | {tag: 'ArmRetry'; lane: number; maxMs: number}
  | {tag: 'BecomeReady'; welcomedAt: number}
  | {tag: 'Finish'; outcome: LostCall}
  | {tag: 'RejectReady'; code: string}
  | {tag: 'RejectCalls'; code: string};

const initialBackoff = 100;
export const initialPhase: Phase = {tag: 'Initial', epoch: 0, backoff: initialBackoff};
export const stableMs = 30000;

export interface StepContext {
  readonly wants: number;
  readonly hasCredentialSource: boolean;
}

interface Transition { readonly phase: Phase; readonly actions: readonly Action[] }

const change = (phase: Phase, ...actions: Action[]): Transition => ({phase, actions});
export const current = (phase: Phase, {epoch}: Epoch): boolean => phase.epoch === epoch;
export const canReconnect = (phase: Phase): phase is Reconnectable =>
  phase.tag === 'Backoff' || phase.tag === 'Incompatible' || phase.tag === 'ConnectDenied' ||
  phase.tag === 'Unbound' || phase.tag === 'BindingRevoked' || phase.tag === 'Behind' || phase.tag === 'BookmarkReset';
export const credential = (phase: Phase): Uint8Array | undefined =>
  'credential' in phase ? phase.credential?.bytes : undefined;
const nextBackoff = (maxMs: number) => Math.min(10000, maxMs * 2);
const teardown: readonly Action[] = [{tag: 'CancelTimers'}, {tag: 'CloseSocket'}, {tag: 'ClearSubscriptions'}];

function begin(phase: Dormant, {hasCredentialSource}: StepContext): Transition {
  const epoch = phase.epoch + 1;
  if (hasCredentialSource) {
    const refused = phase.credential?.refused;
    return change({tag: 'Acquiring', epoch, backoff: phase.backoff, credential: phase.credential,
      request: refused ? {tag: 'Refresh', refused} : {tag: 'Initial'}},
      {tag: 'State', state: 'Connecting'}, {tag: 'RefreshCredential'});
  }
  return change({tag: 'Opening', epoch, backoff: phase.backoff, credential: phase.credential},
    {tag: 'State', state: 'Connecting'}, {tag: 'ClearSubscriptions'}, {tag: 'OpenSocket'});
}

function unbound(phase: Dormant | Extract<Phase, {tag: 'Acquiring'}>): Transition {
  return change({tag: 'Unbound', epoch: phase.epoch + 1, backoff: phase.backoff},
    ...teardown, {tag: 'State', state: 'Unbound'}, {tag: 'RejectReady', code: 'Unbound'});
}

function lose(phase: Dormant, loss: Loss, ctx: StepContext): Transition {
  const {backoff, credential} = phase;
  const epoch = phase.epoch + 1;
  switch (loss.tag) {
    case 'ConnectDenied':
      return change({tag: 'ConnectDenied', epoch, backoff, credential}, ...teardown,
        {tag: 'State', state: 'ConnectDenied'}, {tag: 'RejectCalls', code: 'ConnectDenied'},
        {tag: 'RejectReady', code: 'ConnectDenied'});

    // The place said this binding is no longer allowed (Close 4402). The revoked bytes are
    // dropped and the credential source is not asked: only an explicit reconnect binds again.
    case 'BindingRevoked':
      return change({tag: 'BindingRevoked', epoch, backoff}, ...teardown,
        {tag: 'State', state: 'BindingRevoked'}, {tag: 'RejectCalls', code: 'BindingRevoked'},
        {tag: 'RejectReady', code: 'BindingRevoked'});
    case 'Transient':
      return change({tag: 'Backoff', epoch, backoff: nextBackoff(backoff), credential}, ...teardown,
        {tag: 'ArmBackoff', maxMs: backoff}, {tag: 'State', state: 'Backoff'});
    case 'Incompatible': {
      const {code} = loss;
      return change({tag: 'Incompatible', epoch, backoff, credential}, ...teardown,
        {tag: 'State', state: 'Incompatible'},
        ...(code === 1009 ? [{tag: 'RejectCalls', code: 'ReplyTooLarge'} as const] : []),
        {tag: 'RejectReady', code: code === 1009 ? 'ReplyTooLarge' : 'Incompatible'});
    }
    case 'CredentialLost':
      if (!ctx.hasCredentialSource || credential?.refused) return unbound(phase);
      return change({tag: 'Acquiring', epoch, backoff, request: {tag: 'Refresh', refused: credential?.bytes}},
        ...teardown, {tag: 'State', state: 'CredentialNeeded'}, {tag: 'RefreshCredential'});
  }
}

function socketLoss(phase: Connection, code?: number): Loss {
  if (code === 4403) return {tag: 'ConnectDenied', closeCode: code};
  if (code === 4401) return {tag: 'CredentialLost', closeCode: code};
  if (code === 4402) return {tag: 'BindingRevoked', closeCode: code};
  if (code === 1008 && phase.tag !== 'Ready' && phase.tag !== 'Placing')
    return {tag: 'CredentialLost', closeCode: code};
  // 4404: the place's binding returned the reserved anonymous issuer. Retrying the credential
  // cannot help, so it ends as Incompatible with its code, not CredentialLost.
  // 4405: the Place serves another wire revision. Only a reload with a newer client can connect.
  if (code === 1007 || code === 1008 || code === 1009 || code === 4404 || code === 4405)
    return {tag: 'Incompatible', code, closeCode: code};
  const closeCode = code === 0 || code === 1005 || code === 1006 || code === 1015 ? undefined : code;
  return {tag: 'Transient', closeCode};
}

const connected = (phase: Phase): phase is Connection =>
  phase.tag === 'Opening' || phase.tag === 'AwaitWelcome' || phase.tag === 'Binding' ||
  phase.tag === 'Placing' || phase.tag === 'Ready';

function ready(phase: Dormant, welcomedAt: number): Transition {
  const {epoch, backoff, credential} = phase;
  return change({tag: 'Ready', epoch, backoff, credential, welcomedAt, version: 0n, attempts: new Map()},
    {tag: 'State', state: 'Ready'}, {tag: 'BecomeReady', welcomedAt}, {tag: 'ContinueFrame'});
}

const idleLane: Lane = {attempt: {tag: 'Idle'}, backoff: initialBackoff};
const lane = (phase: Extract<Phase, {tag: 'Ready'}>, id: number): Lane => phase.attempts.get(id) ?? idleLane;
const owes = (attempt: Attempt) => attempt.tag === 'Preparing' || attempt.tag === 'WebSocket' || attempt.tag === 'Http';
// Whether the place owes this lane's send an Outcome, so its answer comes by the deadline it was sent.
export const ownsHttp = (phase: Phase, id: number, p: bigint): boolean => {
  if (phase.tag !== 'Ready') return false;
  const {attempt} = lane(phase, id);
  return attempt.tag === 'Http' && attempt.p === p;
};
export const laneOwed = (phase: Phase, id: number): boolean => phase.tag === 'Ready' && owes(lane(phase, id).attempt);

function setAttempt(phase: Extract<Phase, {tag: 'Ready'}>, id: number, attempt: Attempt, backoff: number,
  ...actions: Action[]): Transition {
  const attempts = new Map(phase.attempts);
  attempts.set(id, {attempt, backoff});
  return change({...phase, attempts}, ...actions);
}

export function transition(phase: Phase, event: Event, ctx: StepContext): Transition {
  if ('epoch' in event && !current(phase, event)) return change(phase);
  switch (event.tag) {
    case 'Start':
      if (phase.tag === 'Initial') return begin(phase, ctx);
      break;
    case 'Reconnect':
      if (canReconnect(phase)) {
        return change({tag: 'Starting', epoch: phase.epoch + 1, backoff: phase.backoff,
          credential: 'credential' in phase ? phase.credential : undefined},
          {tag: 'CancelTimers'}, {tag: 'ResetReady'}, {tag: 'State', state: 'Connecting'}, {tag: 'Begin'});
      }
      break;
    case 'Begin':
      if (phase.tag === 'Starting') return begin(phase, ctx);
      break;
    case 'SocketOpen':
      if (phase.tag === 'Opening') return change({...phase, tag: 'AwaitWelcome'}, {tag: 'SendHello'});
      break;
    case 'CredentialResult':
      if (phase.tag === 'Acquiring') {
        const refused = phase.request.tag === 'Refresh' ? phase.request.refused : undefined;
        const {bytes} = event;
        if (!bytes?.length) return unbound(phase);
        if (refused && refused.length === bytes.length && refused.every((byte, i) => byte === bytes[i]))
          return unbound(phase);
        return change({tag: 'Opening', epoch: phase.epoch + 1, backoff: phase.backoff,
          credential: {bytes: bytes.slice(), refused}}, {tag: 'State', state: 'Connecting'},
          {tag: 'ClearSubscriptions'}, {tag: 'OpenSocket'});
      }
      break;
    case 'SocketLost':
      if (connected(phase)) {
        const {credential, backoff} = phase;
        const loss = socketLoss(phase, event.code);
        return change({tag: 'Losing', epoch: phase.epoch + 1, credential, backoff, loss},
          ...teardown, {tag: 'RecordLoss', closeCode: loss.closeCode});
      }
      break;
    case 'LossRecorded':
      if (phase.tag === 'Losing') return lose(phase, phase.loss, ctx);
      break;
    case 'BackoffElapsed':
      if (phase.tag === 'Backoff') {
        const next = begin(phase, ctx);
        return change(next.phase, {tag: 'CancelTimers'}, ...next.actions);
      }
      break;
    case 'StableElapsed':
      if (phase.tag === 'Ready' && event.at - phase.welcomedAt >= stableMs)
        return change({...phase, backoff: initialBackoff});
      break;
    case 'Transient':
    case 'Incompatible':
      if (connected(phase)) return lose(phase, event, ctx);
      break;
    case 'CredentialLost':
    case 'Unbound':
      if (phase.tag === 'Acquiring' && phase.credential) {
        if (event.tag === 'Unbound' || phase.credential.refused) return unbound(phase);
        return change({...phase, credential: undefined, request: {tag: 'Refresh', refused: phase.credential.bytes}},
          ...teardown, {tag: 'State', state: 'CredentialNeeded'});
      }
      if (connected(phase) || phase.tag === 'Backoff')
        return event.tag === 'Unbound' ? unbound(phase) : lose(phase, event, ctx);
      break;
    case 'Frame': {
      if (!connected(phase)) break;
      const {frame} = event;
      if (phase.tag === 'AwaitWelcome') {
        let refusal: OpenRefusal | undefined;
        if (frame.tag === 'RefusedOpen' && frame.value.tag === 'Behind')
          refusal = {tag: 'Behind', applied: frame.value.value};
        if (frame.tag === 'Reset' && frame.values[3].length === 0 && frame.values[4].length === 0)
          refusal = {tag: 'BookmarkReset'};
        if (refusal) return change({...phase, ...refusal, epoch: phase.epoch + 1}, ...teardown,
          {tag: 'State', state: refusal.tag}, {tag: 'RejectReady', code: refusal.tag});
      }
      if (phase.tag === 'AwaitWelcome' && frame.tag === 'SubjectTooLong') {
        const [limit, actual] = frame.values;
        return change({tag: 'SubjectTooLong', epoch: phase.epoch + 1, limit, actual}, ...teardown,
          {tag: 'State', state: 'SubjectTooLong'}, {tag: 'RejectReady', code: 'SubjectTooLong'},
          {tag: 'RejectCalls', code: 'SubjectTooLong'});
      }
      if (phase.tag === 'AwaitWelcome' && frame.tag === 'Welcome')
        return change({...phase, tag: 'Binding'}, {tag: 'BindWelcome', frame});
      if ((phase.tag === 'Placing' || phase.tag === 'Ready') && frame.tag === 'Credit')
        return change(phase, {tag: 'Credit', frame});
      if ((phase.tag === 'Placing' || phase.tag === 'Ready') && frame.tag === 'WindowRefused')
        return change(phase, {tag: 'WindowRefused', frame});
      if (phase.tag === 'Placing' && frame.tag === 'Placed') {
        const placed = {tag: 'Placed', index: ctx.wants - phase.remaining, entry: frame.value} as const;
        if (phase.remaining === 1) {
          const next = ready(phase, phase.welcomedAt);
          return change(next.phase, placed, ...next.actions);
        }
        return change({...phase, remaining: phase.remaining - 1}, placed);
      }
      if (phase.tag === 'Ready') {
        switch (frame.tag) {
          case 'Batch':
          case 'Reset':
            if (frame.values[0] < phase.version) break;
            return change(phase, {tag: 'Update', frame}, {tag: 'ContinueFrame'});
          case 'Live':
          case 'Ended':
          case 'SendCredit':
          case 'LatestPosition':
            return change(phase, {tag: 'Update', frame}, {tag: 'ContinueFrame'});
        }
      }
      return lose(phase, {tag: 'Incompatible', code: 1008}, ctx);
    }
    case 'WelcomeBound':
      if (phase.tag === 'Binding') {
        const accepted = {...phase, credential: phase.credential && {bytes: phase.credential.bytes}};
        return ctx.wants === 0 ? ready(accepted, event.at)
          : change({...accepted, tag: 'Placing', remaining: ctx.wants, welcomedAt: event.at});
      }
      break;
    case 'PublishedVersion':
      if (phase.tag === 'Ready') return change({...phase, version: event.version});
      break;
    case 'PrepareCall':
      if (phase.tag === 'Ready') {
        const {attempt, backoff} = lane(phase, event.lane);
        if (attempt.tag !== 'Idle') break;
        return setAttempt(phase, event.lane, {tag: 'Preparing'}, backoff);
      }
      break;
    case 'SendCall':
      if (phase.tag === 'Ready') {
        const {attempt, backoff} = lane(phase, event.lane);
        if (attempt.tag !== 'Preparing') break;
        return setAttempt(phase, event.lane, event.delivery, backoff);
      }
      break;
    case 'CallFinished':
      if (phase.tag === 'Ready') {
        const attempts = new Map(phase.attempts);
        attempts.delete(event.lane);
        return change({...phase, attempts}, {tag: 'SendPending'});
      }
      break;
    case 'RetryCall':
      if (phase.tag === 'Ready') {
        const {attempt, backoff} = lane(phase, event.lane);
        return setAttempt(phase, event.lane, {tag: 'Retry'}, nextBackoff(backoff),
          {tag: 'ArmRetry', lane: event.lane, maxMs: backoff}, {tag: 'SendPending'});
      }
      break;
    case 'RetryElapsed':
      if (phase.tag === 'Ready') {
        const {attempt, backoff} = lane(phase, event.lane);
        if (attempt.tag !== 'Retry') break;
        return setAttempt(phase, event.lane, {tag: 'Idle'}, backoff, {tag: 'SendPending'});
      }
      break;
    case 'Stop':
      if (phase.tag !== 'Closed' || event.state === 'Closed')
        return change({tag: event.state, epoch: phase.epoch + 1}, ...teardown,
          {tag: 'State', state: event.state},
          ...(event.outcome === undefined ? [] : [{tag: 'Finish', outcome: event.outcome} as const]),
          {tag: 'RejectReady', code: event.state});
      break;
  }
  return change(phase);
}
