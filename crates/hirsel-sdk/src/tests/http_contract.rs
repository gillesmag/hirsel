use super::{Describe, EntryKind, HttpMethod, HttpMode, Recovery, blob, exported, scalar};
use crate::http::{HttpBinding, HttpField, HttpSource};

pub(super) fn assert_form_with_host_entry(prefix: &[u8], entry: &[u8]) {
    let mut wire = prefix.to_vec();
    wire.extend(1u32.to_le_bytes()); // one binding
    blob(&mut wire, b"submit");
    wire.extend(1u32.to_le_bytes()); // POST
    blob(&mut wire, b"/submit");
    blob(&mut wire, entry);
    wire.extend(1u32.to_le_bytes()); // one field
    blob(&mut wire, b"value");
    let tag = wire.len();
    wire.extend(3u32.to_le_bytes());
    wire.extend(0u32.to_le_bytes()); // Read
    wire.extend(200u16.to_le_bytes());
    wire.extend(400u16.to_le_bytes());
    for bound in [1024u64, 4096, 1000, 1000] {
        wire.extend(bound.to_le_bytes());
    }
    wire.extend([0; 8]); // no defaults or session hooks
    let args = scalar(3);
    let result = scalar(5);
    let mut key = b"\x03app@1/m/ping(take u8)->u32".to_vec();
    key.extend(crate::codec_fingerprint(&args).to_le_bytes());
    key.extend(crate::codec_fingerprint(&result).to_le_bytes());
    key.push(0); // recovery: None
    wire.extend(1u32.to_le_bytes());
    for bytes in [b"ping".as_slice(), &key, &args, &result] {
        blob(&mut wire, bytes);
    }
    for bound in [16384u64, 900, 8192] {
        wire.extend(bound.to_le_bytes());
    }
    blob(&mut wire, &[42; 32]);
    wire.extend(0u32.to_le_bytes()); // sizing: None

    let found = Describe::read(&wire).unwrap();
    assert_eq!(found.bindings[0].fields[0].source, HttpSource::Form);
    assert_eq!(found.host_entries.len(), 1);
    assert_eq!(found.host_entries[0].entry.key, key);
    assert_eq!(found.host_entries[0].revision, [42; 32]);
    wire[tag] = 4;
    assert_eq!(
        Describe::read(&wire).err().unwrap().to_string(),
        "Malformed: HTTP binding source"
    );
}

pub(super) fn add_http_form(description: &mut Describe) {
    let fields = [
        ("count", &[6][..]),
        ("names", &[14, 13][..]),
        ("note", &[16, 13][..]),
    ];
    let mut args = vec![3, 1, 0, 0, 0];
    blob(&mut args, b"app@1/main/Form");
    args.extend([0, 0, 0, 0, 0]); // no type arguments, record
    args.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    for (name, ty) in fields {
        args.push(0); // present field
        blob(&mut args, name.as_bytes());
        args.extend(ty);
    }
    args.extend([19, 0, 0, 0, 0]);
    let mut form = exported("main", "form", EntryKind::Compute, &args, &scalar(6), None);
    form.identity = b"\x03app@1/main/form(take Form)->u64".to_vec();
    let mut key = form.identity.clone();
    key.extend(form.args_fp().to_le_bytes());
    key.extend(form.result_fp().to_le_bytes());
    key.push(0); // recovery: None
    description.bindings.push(HttpBinding {
        op: "form".into(),
        method: HttpMethod::Post,
        path: "/form".into(),
        entry: key,
        fields: fields
            .into_iter()
            .map(|(name, _)| HttpField {
                name: name.into(),
                source: HttpSource::Form,
            })
            .collect(),
        mode: HttpMode::Read,
        ok_status: 200,
        error_status: 400,
        body_max: 1024,
        arg_max: 1024,
        deadline_ms: 1000,
        steps: 1000,
        defaults: vec![],
    });
    description.exported.push(form);
}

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
        let mut tx = exported(
            "main",
            name,
            EntryKind::Transact,
            &scalar(0),
            &error_result,
            Some(Recovery::Recovered),
        );
        tx.identity =
            format!("\x03app@1/main/{name}(take ())->Result[u64,StatusError]").into_bytes();
        let mut key = tx.identity.clone();
        key.extend(tx.args_fp().to_le_bytes());
        key.extend(tx.result_fp().to_le_bytes());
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
