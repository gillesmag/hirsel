export interface Codec<T> { encode(value: T): Uint8Array; decode(bytes: Uint8Array): T }
export type Option<T> = {tag: 'None'} | {tag: 'Some'; value: T};
export type Result<T, E> = {tag: 'Ok'; value: T} | {tag: 'Error'; value: E};
export class Malformed extends Error {}
export function makeCodec<T>(root: unknown[], definitions?: unknown[], key?: boolean): Codec<T>;
export function planValue(root: unknown[], definitions: unknown[], value: unknown, limits: CodecLimits): WirePlan;
/** @internal */
export interface CodecDescriptor {root: unknown[]; definitions: unknown[]}
/** @internal */
export interface CodecLimits {maxBytes: number; maxNodes: number; maxDepth: number}
/** @internal */
export interface WirePlan {readonly size: number; writeInto(bytes: Uint8Array): void}
/** @internal */
export function boundedDecoder(descriptor: CodecDescriptor, limits: Pick<CodecLimits, 'maxNodes' | 'maxDepth'>,
  borrow?: boolean): (bytes: Uint8Array) => unknown;
/** @internal */
export function planArguments(parameters: CodecDescriptor[], values: unknown[], limits: CodecLimits): WirePlan;
/** @internal */
export function stableSpan(bytes: Uint8Array): Uint8Array<ArrayBuffer>;
type Scalars = {unit: undefined; bool: boolean; char: string; u8: number; u16: number; u32: number; u64: bigint; i8: number; i16: number; i32: number; i64: bigint; f32: number; f64: number; string: string; bytes: Uint8Array};
export const values: {readonly [K in keyof Scalars]: Codec<Scalars[K]>};
export const keys: {readonly [K in 'bool' | 'u8' | 'u16' | 'u32' | 'u64' | 'i8' | 'i16' | 'i32' | 'i64' | 'string' | 'bytes']: Codec<Scalars[K]>};
/** @internal Descriptor nodes produced by the checked codec witness. */
export type CodecShape = [0|1|2|3|4|5|6|7|8|9|10|11|12|13|20] | [14|16, CodecShape]
  | [15|17, CodecShape, CodecShape] | [18, CodecShape[]] | [19, number] | [21, number|CodecShape];
/** @internal Nominal definition rows produced by the checked codec witness. */
export type CodecDefinition =
  | {kind: 0; body: {name: string; type: CodecShape; removed?: boolean}[]}
  | {kind: 1; body: {name: string; fields: CodecShape[]; removed?: boolean}[]}
  | {kind: 2; body: CodecShape};
