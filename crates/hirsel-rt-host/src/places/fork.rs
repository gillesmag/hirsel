//! Fork and cut management wire shapes (`ENSURE_FROM` tag 8, `RESOLVE_CUT` tag 7),
//! selector-3 (`Cut(CutId)`) admission, and recording refusal checks.
use super::{ENSURE_FROM, FULL, OK, RESOLVE_CUT, take_field, valid_full};

/// Fixed 101-byte LE `CutId` wire representation.
pub(super) const CUT_ID_BYTES: usize = 101;
pub(super) const FORK_SELECTOR_CUT: u8 = 3;

pub(super) fn valid_fork_refusal(tag: u8, body: &[u8]) -> bool {
    match tag {
        FULL => valid_full(body),
        15 => matches!(body, [0..=5]),
        // 20 = CutMismatch, 21 = CutExpired, 22 = Full(CutBudget).
        2..=6 | 10 | 13 | 14 | 16..=24 => body.is_empty(),
        _ => false,
    }
}

pub(super) fn valid_fork_reply(tag: u8, mut body: &[u8]) -> bool {
    match tag {
        OK => {
            let [0 | 1, rest @ ..] = body else {
                return false;
            };
            body = rest;
            (0..2).all(|_| {
                take_field(&mut body).is_some_and(|value| std::str::from_utf8(value).is_ok())
            }) && body.len() == CUT_ID_BYTES
        }
        _ => valid_fork_refusal(tag, body),
    }
}

pub(super) fn valid_resolve_cut_reply(tag: u8, body: &[u8]) -> bool {
    match tag {
        OK => body.len() == CUT_ID_BYTES,
        _ => valid_fork_refusal(tag, body),
    }
}

fn take_fork_selector(body: &mut &[u8]) -> Option<u8> {
    let (&selector, rest) = body.split_first()?;
    let need = match selector {
        0 => 0,
        1 | 2 => 8,
        FORK_SELECTOR_CUT => CUT_ID_BYTES,
        _ => return None,
    };
    let (_, tail) = rest.split_at_checked(need)?;
    *body = tail;
    Some(selector)
}

pub(super) fn fork_keys(mut body: &[u8]) -> Option<(&[u8], &[u8])> {
    let destination = take_field(&mut body)?;
    let _seed = take_field(&mut body)?;
    let source = take_field(&mut body)?;
    let _selector = take_fork_selector(&mut body)?;
    body.is_empty().then_some((destination, source))
}

pub(super) fn resolve_cut_key(mut body: &[u8]) -> Option<&[u8]> {
    let source = take_field(&mut body)?;
    let _selector = take_fork_selector(&mut body)?;
    match body {
        [0] => Some(source),
        [1, rest @ ..] if rest.len() == 16 => Some(source),
        _ => None,
    }
}

#[cfg(any(feature = "record", feature = "unit-check"))]
pub(super) fn cut_surface_request(request: &[u8]) -> bool {
    match request {
        [RESOLVE_CUT, ..] => true,
        [ENSURE_FROM, body @ ..] => {
            let mut body = body;
            let Some(_) = take_field(&mut body) else {
                return false;
            };
            let Some(_) = take_field(&mut body) else {
                return false;
            };
            let Some(_) = take_field(&mut body) else {
                return false;
            };
            body.first() == Some(&FORK_SELECTOR_CUT)
        }
        _ => false,
    }
}

#[cfg(feature = "unit-check")]
pub fn check_management_reply_shapes() -> std::io::Result<()> {
    use super::{ENSURE, LIST, UPGRADE, exchange};
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    let full = |kind: u8, bound: u64| [&[FULL, kind][..], &bound.to_le_bytes()].concat();
    let ok_cut = [&[OK][..], &[0x42; CUT_ID_BYTES]].concat();
    let short_cut = [&[OK][..], &[0x42; CUT_ID_BYTES - 1]].concat();
    let long_cut = [&[OK][..], &[0x42; CUT_ID_BYTES + 1]].concat();
    let fork_ok = |trail: &[u8]| {
        let mut out = vec![OK, 1];
        for s in [&b"fork"[..], &b"/place/fork/hirsel"[..]] {
            out.extend_from_slice(&(s.len() as u64).to_le_bytes());
            out.extend_from_slice(s);
        }
        out.extend_from_slice(trail);
        out
    };
    for (request, payload, expected) in [
        (ENSURE, vec![0x18], true),
        (ENSURE, vec![0x18, 0], false),
        (LIST, vec![0x18], false),
        // `Full(Pools(n))` is limit 13 with a u32 bound. AssetBytes is a u64.
        (ENSURE, full(13, u64::from(u32::MAX)), true),
        (ENSURE, full(13, 1 << 32), false),
        (ENSURE, full(14, u64::MAX), true),
        (ENSURE, full(15, 0), false),
        (UPGRADE, full(12, 0), true),
        (UPGRADE, full(12, 0)[..9].to_vec(), false),
        // `ENSURE_FROM` OK appends 101 B CutId; `RESOLVE_CUT` (tag 7)
        // OK carries 101 B CutId. Fork refusals 20 through 24 have an empty body.
        (ENSURE_FROM, fork_ok(&[0x42; CUT_ID_BYTES]), true),
        (ENSURE_FROM, fork_ok(&[]), false),
        (ENSURE_FROM, fork_ok(&[0x42; CUT_ID_BYTES - 1]), false),
        (ENSURE_FROM, fork_ok(&[0x42; CUT_ID_BYTES + 1]), false),
        (RESOLVE_CUT, ok_cut, true),
        (RESOLVE_CUT, short_cut, false),
        (RESOLVE_CUT, long_cut, false),
        (RESOLVE_CUT, vec![20], true),
        (RESOLVE_CUT, vec![21], true),
        (RESOLVE_CUT, vec![22], true),
        (RESOLVE_CUT, vec![22, 0], false),
        (RESOLVE_CUT, vec![23], true),
        (RESOLVE_CUT, vec![24], true),
        (RESOLVE_CUT, vec![24, 0], false),
        (RESOLVE_CUT, vec![25], false),
        (ENSURE_FROM, vec![20], true),
        (ENSURE_FROM, vec![21], true),
        (ENSURE_FROM, vec![22], true),
        (ENSURE_FROM, vec![22, 0], false),
        (ENSURE_FROM, vec![23], true),
        (ENSURE_FROM, vec![24], true),
        (ENSURE_FROM, vec![24, 0], false),
        (ENSURE_FROM, vec![25], false),
    ] {
        let (mut client, mut registry) = UnixStream::pair()?;
        registry.write_all(&(payload.len() as u64).to_le_bytes())?;
        registry.write_all(&payload)?;
        let response = exchange(&mut client, &[request]);
        if expected {
            assert_eq!(response?, (payload[0], payload[1..].to_vec()));
        } else {
            assert!(matches!(response, Err(e) if e.kind() == std::io::ErrorKind::InvalidData));
        }
    }

    // Selector 3 (`Cut(CutId)`, 101 B) and `RESOLVE_CUT` request grammar.
    let put_field = |out: &mut Vec<u8>, value: &[u8]| {
        out.extend_from_slice(&(value.len() as u64).to_le_bytes());
        out.extend_from_slice(value);
    };
    let build_fork_body = |selector: &[u8]| {
        let mut body = Vec::new();
        put_field(&mut body, b"a/dst");
        put_field(&mut body, b"seed");
        put_field(&mut body, b"a/src");
        body.extend_from_slice(selector);
        body
    };
    let mut cut_sel = Vec::with_capacity(1 + CUT_ID_BYTES);
    cut_sel.push(FORK_SELECTOR_CUT);
    cut_sel.extend_from_slice(&[0x5a; CUT_ID_BYTES]);
    assert_eq!(
        fork_keys(&build_fork_body(&cut_sel)),
        Some((&b"a/dst"[..], &b"a/src"[..]))
    );
    assert_eq!(fork_keys(&build_fork_body(&cut_sel[..CUT_ID_BYTES])), None);
    let mut too_long_sel = cut_sel.clone();
    too_long_sel.push(0);
    assert_eq!(fork_keys(&build_fork_body(&too_long_sel)), None);
    assert_eq!(fork_keys(&build_fork_body(&[4])), None);

    let build_resolve_body = |selector: &[u8], mode: &[u8]| {
        let mut body = Vec::new();
        put_field(&mut body, b"a/src");
        body.extend_from_slice(selector);
        body.extend_from_slice(mode);
        body
    };
    assert_eq!(
        resolve_cut_key(&build_resolve_body(&[0], &[0])),
        Some(&b"a/src"[..])
    );
    assert_eq!(
        resolve_cut_key(&build_resolve_body(&cut_sel, &[0])),
        Some(&b"a/src"[..])
    );
    let mut promotable = vec![1u8];
    promotable.extend_from_slice(&1_700_000_000_000u64.to_le_bytes());
    promotable.extend_from_slice(&4_194_304u64.to_le_bytes());
    assert_eq!(
        resolve_cut_key(&build_resolve_body(&cut_sel, &promotable)),
        Some(&b"a/src"[..])
    );
    assert_eq!(
        resolve_cut_key(&build_resolve_body(&[0], &promotable[..16])),
        None
    );
    assert_eq!(resolve_cut_key(&build_resolve_body(&[0], &[2])), None);

    let mut vector = Vec::with_capacity(CUT_ID_BYTES);
    vector.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    vector.extend_from_slice(&0x1112_1314_1516_1718u64.to_le_bytes());
    vector.extend_from_slice(&0x2122_2324u32.to_le_bytes());
    vector.push(2u8);
    vector.extend_from_slice(&0x3132_3334_3536_3738u64.to_le_bytes());
    vector.extend_from_slice(&0x4142_4344_4546_4748u64.to_le_bytes());
    vector.extend_from_slice(&0x5152_5354_5556_5758u64.to_le_bytes());
    vector.extend_from_slice(&0x6162_6364_6566_6768u64.to_le_bytes());
    vector.extend_from_slice(&0x7172_7374_7576_7778u64.to_le_bytes());
    vector.extend_from_slice(&0x8182_8384_8586_8788u64.to_le_bytes());
    for i in 0u8..32 {
        vector.push(0xa0 + i);
    }
    assert_eq!(vector.len(), CUT_ID_BYTES);
    assert!(valid_resolve_cut_reply(OK, &vector));
    Ok(())
}

/// Under recording (`recording::owns(&provider)`), `RESOLVE_CUT` (tag 7) and
/// `ENSURE_FROM` with selector 3 (`Cut`) refuse with `Unavailable` before sending any frame.
#[cfg(all(feature = "unit-check", feature = "record"))]
pub fn check_cut_recording_refusal(
    taped: hirsel_rt_kernel::provider::Provider,
) -> std::io::Result<()> {
    use super::{Binding, Slot, UNAVAILABLE, hirsel_core_places_call};
    use hirsel_core_ids::launch::{GrantKind, exchange};
    use hirsel_rt_kernel::{
        entry::Grant,
        process::{Config, View},
        provider::{Buffer, IoError},
        tasks::SchedulerProvider,
    };
    use std::io::Read;
    use std::os::unix::net::UnixStream;

    assert!(hirsel_rt_kernel::recording::owns(&taped));
    let (mut peer, client) = UnixStream::pair()?;
    let binding = Binding::start(
        client,
        vec![(0, Slot::Manager)],
        false,
        exchange::SourceWindow::DEFAULT,
        None,
    )
    .map_err(std::io::Error::other)?;
    let handle = binding.places[0].handle();
    let grant = Grant {
        kind: GrantKind::Places as u8,
        provider: &raw const taped,
        handle,
        terminal: false,
    };
    unsafe extern "C" fn nop_diag(_: *mut u8, _: *const u8, _: usize) {}
    let config = Config {
        root_limit: 1 << 20,
        args: std::ptr::null(),
        args_len: 0,
        grants: std::ptr::null(),
        grants_len: 0,
        provider: &raw const taped,
        state: std::ptr::null_mut(),
        diagnostic: nop_diag,
        describe: None,
        scheduler: SchedulerProvider::default(),
        stop_fd: -1,
        capabilities: &raw const grant,
        capabilities_len: 1,
        close_grants: None,
        launch: std::ptr::null(),
        describe_output: None,
    };
    let mut context = hirsel_rt_kernel::context::new(1 << 20);
    context.run = &raw const config;

    let put_field = |out: &mut Vec<u8>, value: &[u8]| {
        out.extend_from_slice(&(value.len() as u64).to_le_bytes());
        out.extend_from_slice(value);
    };
    let mut resolve_latest = vec![RESOLVE_CUT];
    put_field(&mut resolve_latest, b"a/src");
    resolve_latest.push(0);
    resolve_latest.push(0);

    let mut ensure_cut = vec![ENSURE_FROM];
    put_field(&mut ensure_cut, b"a/dst");
    put_field(&mut ensure_cut, b"seed");
    put_field(&mut ensure_cut, b"a/src");
    ensure_cut.push(FORK_SELECTOR_CUT);
    ensure_cut.extend_from_slice(&[0x11; CUT_ID_BYTES]);

    let mut ensure_latest = vec![ENSURE_FROM];
    put_field(&mut ensure_latest, b"a/dst");
    put_field(&mut ensure_latest, b"seed");
    put_field(&mut ensure_latest, b"a/src");
    ensure_latest.push(0);

    assert!(cut_surface_request(&resolve_latest));
    assert!(cut_surface_request(&ensure_cut));
    assert!(!cut_surface_request(&ensure_latest));

    for request in [&resolve_latest, &ensure_cut] {
        let view = View {
            data: request.as_ptr(),
            len: request.len(),
        };
        let mut output = Buffer {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
        };
        let outcome = unsafe {
            hirsel_core_places_call(&raw mut context, 1, &raw const view, &raw mut output, 0)
        };
        assert_eq!(outcome.status, 0);
        assert_eq!(outcome.error, IoError::OK);
        assert_eq!(outcome.value, u64::from(UNAVAILABLE));
    }

    drop(binding);
    let mut leaked = [0u8; 1];
    assert_eq!(peer.read(&mut leaked)?, 0);
    Ok(())
}
