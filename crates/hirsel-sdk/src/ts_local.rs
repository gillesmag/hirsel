//! The TypeScript entry descriptors each bound stub carries, and each query's local view shape.
use super::{Disclosure, Retention, binding::BindingEntry};
use serde_json::json;

/// Types every generated `entries.d.ts` declares over the local view seam in `client/local.js`.
pub(super) const LOCAL_DECLARATIONS: &str = "\
export type Retention = {readonly tag: 'Volatile'} | {readonly tag: 'Cached'} | {readonly tag: 'Pinnable'; readonly maxBytes: bigint};
export interface EntryDescriptor<P extends string, K extends EntryKind, A, R> extends LocalEntryDescriptor<A> {
  readonly key: P; readonly kind: K; readonly module: readonly string[]; readonly name: string; readonly index: number;
  readonly recovery: 'recovered' | 'unrecovered' | 'participating' | null;
  readonly args: codec.Codec<A>; readonly result: codec.Codec<R>;
}
export interface QueryDescriptor<P extends string, K extends EntryKind, A, V> extends EntryDescriptor<P, K, A, V>, LocalQueryDescriptor {
  readonly slots: readonly SlotDescriptor[]; readonly retention: Retention;
}
";

/// One entry's frozen runtime descriptor and its `Entry{i}` type, plus `Shape{i}` for a query.
pub(super) fn entry_descriptor(i: usize, entry: &BindingEntry<'_>) -> (String, String) {
    let key = json!(entry.key.to_string());
    let kind = json!(entry.kind());
    let recovery = json!(entry.recovery());
    let common = format!(
        "key:{key},module:Object.freeze({}),name:{},kind:{kind},index:{i},want:want[{i}],recovery:{recovery},args:codec.Args{i}",
        json!(entry.key.module),
        json!(entry.key.name)
    );
    let Some(retention) = entry.binding.retention() else {
        return (
            format!("Object.freeze({{{common},result:codec.Result{i}}}),\n"),
            format!(
                "export type Entry{i} = EntryDescriptor<{key}, {kind}, codec.Args{i}, codec.Result{i}>;\n"
            ),
        );
    };
    let disclosed = |disclosure| disclosure == Disclosure::Disclosed;
    let slots = entry
        .slots()
        .iter()
        .map(|slot| {
            format!(
                "Object.freeze({{name:{},kind:{},disclosed:{}}})",
                json!(slot.name),
                json!(slot.kind),
                disclosed(slot.disclosure)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let shape = entry
        .slots()
        .iter()
        .enumerate()
        .map(|(s, slot)| {
            format!(
                "readonly {}: {{readonly row: codec.RowValue{i}_{s}; readonly key: codec.Key{i}_{s}; readonly kind: {}; readonly disclosed: {}}}",
                json!(slot.name),
                json!(slot.kind),
                disclosed(slot.disclosure)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let retention = match retention {
        Retention::Volatile => "{tag:'Volatile'}".to_owned(),
        Retention::Cached => "{tag:'Cached'}".to_owned(),
        Retention::Pinnable { max_bytes } => format!("{{tag:'Pinnable',maxBytes:{max_bytes}n}}"),
    };
    (
        format!(
            "Object.freeze({{{common},result:codec.Value{i},slots:Object.freeze([{slots}]),retention:Object.freeze({retention})}}),\n"
        ),
        format!(
            "export type Shape{i} = {{readonly args: codec.Args{i}; readonly slots: {{{shape}}}}};\nexport type Entry{i} = QueryDescriptor<{key}, {kind}, codec.Args{i}, codec.Value{i}>;\n"
        ),
    )
}
