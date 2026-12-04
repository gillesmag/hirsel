import type {Want} from './protocol/frame.js';
export function equal(a: Uint8Array, b: Uint8Array): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

export const copyWant = (w: Want): Want => ({identity: new Uint8Array(w.identity), args_fp: w.args_fp, result_fp: w.result_fp,
  recovery: w.recovery.tag === 'Some' ? {tag: 'Some', value: {tag: w.recovery.value.tag}} : {tag: 'None'}});

export function indexWants(wants: readonly Want[]) {
  const argumentsByFingerprint = new Map<bigint, Map<bigint, number[]>>();
  for (const [slot, want] of wants.entries()) {
    let results = argumentsByFingerprint.get(want.args_fp);
    if (!results) argumentsByFingerprint.set(want.args_fp, results = new Map());
    let slots = results.get(want.result_fp);
    if (!slots) results.set(want.result_fp, slots = []);
    slots.push(slot);
  }
  // Different entries can have the same argument and result types.
  return (want: Want) => argumentsByFingerprint.get(want.args_fp)?.get(want.result_fp)?.find(slot => {
    const entry = wants[slot];
    return equal(entry.identity, want.identity) && (entry.recovery.tag === 'None'
      ? want.recovery.tag === 'None'
      : want.recovery.tag === 'Some' && entry.recovery.value.tag === want.recovery.value.tag);
  });
}

export type FindWant = ReturnType<typeof indexWants>;
