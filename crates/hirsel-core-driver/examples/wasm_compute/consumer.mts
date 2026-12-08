import {EngineFault, load, type IntoOutcome, type Outcome} from './sdk/index.js';

export async function echo(source: ArrayBuffer, payload: Uint8Array) {
    const binding = await load(source);
    const limits = {bytes: 1_000_000n, steps: 1_000_000n};
    const number: Outcome<bigint> = binding.call.modules.compute.entries.abi6_echo(0xffffffffffffffffn, limits);
    const bytes: Outcome<Uint8Array> = binding.call.modules.compute.entries.abi8_bytes(payload, limits);
    const nested = binding.call.modules.compute.entries.abi7_nested({
        label: 'é', value: {tag: 'Present', value: payload}, number: -0
    }, limits);
    const wire: IntoOutcome = binding.rawInto.modules.compute.entries.abi7_nested(new Uint8Array(64), payload, limits);
    const scoped: number = binding.call.modules.compute.entries.abi8_bytes.scoped(payload, limits,
        outcome => outcome.tag === 'Returned' ? outcome.value[0] : -1);
    return {number, bytes, nested, wire, scoped};
}

// A trap narrows to the exported class with its fields typed.
export function faultCode(error: unknown): 'EngineFault' | undefined {
    return error instanceof EngineFault ? error.code : undefined;
}
