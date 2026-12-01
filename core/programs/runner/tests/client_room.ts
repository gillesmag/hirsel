// The native variant names come from the checked Runner interface. Keep both directions
// exhaustive: a new SDK handler or write, or a new native variant, needs a counterpart.
import type {LiveRoom, RoomHandlers} from './client/room.js';
import type {Subscription} from './client/image.js';
import type {Publication} from './client/publication.js';
import type {RoomIn, RoomOut} from './room-kinds.js';

type Handlers = keyof RoomHandlers<unknown, unknown> | Extract<Publication, {tag: 'Ended'}>['tag'];
const received = {
  onSeat: ['Part'], onPeers: ['PartEnd', 'Joined', 'State', 'Left'], onPeerState: ['State'], onMessage: ['Message'],
  onGap: ['Gap'], onLost: ['Dropped'], onFull: ['Full'], Ended: ['Lost'],
} as const satisfies Record<Handlers, readonly RoomIn[]>;

type Writes = Exclude<keyof LiveRoom<unknown, unknown>, keyof Subscription
  | 'self' | 'full' | 'incarnation' | 'revision' | 'peers' | 'leave' | 'playout' | 'sample' | 'roundTrip'>;
const sent = {
  set: ['Set'], send: ['ToPeer', 'ToRoom'],
} as const satisfies Record<Writes, readonly RoomOut[]>;

type Covered<T extends never> = T;
type In = Covered<Exclude<RoomIn, (typeof received)[Handlers][number]>>;
type Out = Covered<Exclude<RoomOut, (typeof sent)[Writes][number]>>;
