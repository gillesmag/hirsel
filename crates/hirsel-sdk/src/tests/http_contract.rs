use super::{Describe, EntryKind, HttpMethod, HttpMode, Recovery, blob, entry, scalar};
use crate::http::HttpBinding;

pub(super) fn add_http_transactions(description: &mut Describe) {
    let mut error_result = vec![3, 1, 0, 0, 0];
    blob(&mut error_result, b"app@1/main/StatusError");
    error_result.extend_from_slice(&0u32.to_le_bytes()); // type arguments
    error_result.push(0); // record
    error_result.extend_from_slice(&2u32.to_le_bytes());
    for (name, ty) in [(b"fault".as_slice(), 13), (b"kind".as_slice(), 5)] {
        error_result.push(0); // present field
        blob(&mut error_result, name);
        error_result.push(ty);
    }
    error_result.extend([17, 6, 19, 0, 0, 0, 0]); // Result[u64, StatusError]
    for (name, status, ops) in [
        ("fail500", 500, ["stream500", "keyed500"]),
        ("fail503", 503, ["stream503", "keyed503"]),
    ] {
        let mut tx = entry("main", name);
        tx.kind = EntryKind::Transact;
        tx.recovery = Some(Recovery::Recovered);
        tx.args = scalar(0);
        tx.result = error_result.clone();
        tx.identity =
            format!("\x02app@1/main/{name}(take ())->Result[u64,StatusError]").into_bytes();
        let mut key = tx.identity.clone();
        key.extend(tx.args_fp.to_le_bytes());
        key.extend(tx.result_fp.to_le_bytes());
        key.push(1); // Recovered
        for (op, mode) in ops.into_iter().zip([HttpMode::Stream, HttpMode::Keyed]) {
            description.bindings.push(HttpBinding {
                op: op.into(),
                method: HttpMethod::Post,
                path: format!("/{op}"),
                entry: key.clone(),
                fields: vec![],
                mode,
                ok_status: 202,
                error_status: status,
                body_max: 0,
                arg_max: 1024,
                deadline_ms: 1000,
                steps: 1000,
                defaults: vec![],
            });
        }
        description.exported.push(tx);
    }
}
