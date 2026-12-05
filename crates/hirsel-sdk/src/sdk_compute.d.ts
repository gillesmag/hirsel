export type Option<T> = {tag:'None'} | {tag:'Some'; value:T};
export type Result<T,E> = {tag:'Ok'; value:T} | {tag:'Error'; value:E};
export interface Limits {bytes:bigint; steps:bigint}
export type Cause = {site:number} & (
  {kind:'Overflow'|'Bounds'|'Division'|'Cancelled'|'Stack'} |
  {kind:'Unwrap'; message:string} | {kind:'Fail'; message:string} |
  {kind:'Capacity'; requested:bigint; available:bigint} |
  {kind:'OutOfTime'; steps:bigint});
export type BoundaryError = {kind:'WireLimit'} |
  {kind:'Truncated'|'Invalid'|'Utf8'|'Duplicate'|'Trailing'|'Schema'|'Value'|'CountOverflow'; offset:bigint};
export type Unreturned = {tag:'Failed'; causes:Cause[]} | {tag:'Refused'; error:BoundaryError} |
  {tag:'Stopped'; reason:'HostMemory'};
export type Outcome<T> = {tag:'Returned'; value:T} | Unreturned;
/** The result length written into the destination, or why nothing was written. */
export type IntoOutcome = number | Unreturned | {tag:'Refused'; error:{kind:'Destination'; required:number}};
/** A step or view whose byte budget is below the bytes its machine holds. Nothing ran. */
export type HeldRefusal = {tag:'Refused'; error:{kind:'Held'; required:bigint}};
/** A trap or an invalid ABI projection. The instance that raised it is retired. */
export class EngineFault extends Error {
  readonly name:'EngineFault';
  readonly code:'EngineFault';
  /** The trap or nested fault that caused this one. */
  readonly cause?:unknown;
}
export interface LoadOptions {crypto?:Pick<Crypto,'subtle'|'getRandomValues'>}
export function load(source:Uint8Array|ArrayBuffer|Response, options?:LoadOptions):Promise<Binding>;
