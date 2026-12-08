export {Frame,Want,Recovery,WindowWant,StorePosition,StoreId,CallItem,StreamId,Context,LocalItem,Freshness,Caller,CallCredit,Entry,Server,Group,Row,GroupEvent,Done,Outcome,Fault,Room,ReplyOver,Refusal,Bad,LocalDone,Part,PartKind,RoomFullReason} from './codec.js';
export const subprotocol = 'hirsel.12';
export const Raised = Object.freeze({Overflow:1,Bounds:2,Division:3,Unwrap:4,Fail:5,Cancelled:6,Capacity:7,OutOfTime:8,Stack:10});
export const BadKind = Object.freeze({Truncated:0,Invalid:1,Utf8:2,Duplicate:3,Trailing:4,Schema:5,Value:6});
