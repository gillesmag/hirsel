import type {Want} from './protocol/frame.js';
export function equal(a: Uint8Array, b: Uint8Array): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

export const sameWant = (a: Want, b: Want) => a.args_fp === b.args_fp && a.result_fp === b.result_fp
  && equal(a.identity, b.identity) && (a.recovery.tag === 'None'
    ? b.recovery.tag === 'None' : b.recovery.tag === 'Some' && a.recovery.value.tag === b.recovery.value.tag);
export const copyWant = (w: Want): Want => ({identity: new Uint8Array(w.identity), args_fp: w.args_fp, result_fp: w.result_fp,
  recovery: w.recovery.tag === 'Some' ? {tag: 'Some', value: {tag: w.recovery.value.tag}} : {tag: 'None'}});
