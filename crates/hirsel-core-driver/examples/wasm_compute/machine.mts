import {load, type HeldRefusal, type IntoOutcome, type Machine, type Outcome} from './sdk/index.js';

// The declared machine surface of a stateful artifact, checked by the compiler only.
export async function drive(source: ArrayBuffer, payload: Uint8Array) {
    const binding = await load(source);
    const limits = {bytes: 1_000_000n, steps: 1_000_000n};
    const opened: Outcome<Machine> = binding.open.modules.compute.entries.m0_open(4n, limits);
    const restored = binding.open.modules.compute.entries.m1_restore([1n], limits);
    if (restored.tag !== 'Returned' || restored.value.tag !== 'Ok') return {opened};
    const machine: Machine = restored.value.value;
    const pushed: Outcome<bigint> | HeldRefusal = machine.step.modules.compute.entries.m2_push(1n, limits);
    const cells: Outcome<bigint[]> | HeldRefusal = machine.view.modules.compute.entries.m4_snapshot(limits);
    const into: IntoOutcome | HeldRefusal = machine.rawInto.view.modules.compute.entries.m4_snapshot(new Uint8Array(64), payload, limits);
    const held: bigint = machine.held;
    const retired: boolean = machine.retired;
    machine.close();
    return {opened, pushed, cells, into, held, retired};
}
